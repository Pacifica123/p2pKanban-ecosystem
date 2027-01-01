// Recovery/1 is an index over this writer's own immutable operations.
// A current SQL value alone cannot supply its causal version.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Instant;

struct Published {
    generation: i64,
    digest: [u8; 32],
    at: Instant,
    seq: i64,
    head: String,
    ref_id: String,
}

type Sent = HashMap<Uuid, Published>;

// UUIDv7 prefixes encode time. Hash the entire identifier instead.
fn alias(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))[..16].to_owned()
}

async fn publish(
    pool: &PgPool,
    transport: &NostrTransport,
    id: Uuid,
    sent: &mut Sent,
) -> anyhow::Result<()> {
    let started = Instant::now();
    let board = alias(&id.to_string());
    let author = alias(&transport.author_public_key());
    // All reads share one MVCC snapshot. Only the original local producer
    // can package its events. Never promote remote data to local authority.
    let mut tx = pool.begin().await?;
    sqlx::query("select pg_advisory_xact_lock(hashtextextended('recovery:'||$1::uuid::text,0))")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(&format!(r#"
        with eligible as ({BASELINE_BOARDS_SQL}), frozen as (
          select event_json e from roaming_board_outbox where board_id=$1
          union all select event_json from roaming_board_settings_outbox where board_id=$1
        )
        select b.*, q.generation, roaming_board_snapshot(b.id) as goal,
          case when cap.source_kind='linked_node' then
            jsonb_build_object('version',1,'revision',q.structure_rev,'removed',q.removed)
          end as structure,
          coalesce((select jsonb_agg(f.e order by j.replica_seq)
            from frozen f join roaming_board_events j on j.event_id=(f.e->>'eventId')::uuid
            where j.author_public_key='local' and j.status='applied'
              and j.board_id=b.id and j.workspace_id=b.workspace_id and j.replica_id=b.replica_id
              and j.capability_epoch=b.access_epoch and (f.e->>'capabilityEpoch')::bigint=b.access_epoch
              and (j.operation='card.delete' or j.operation='board.appearance.put'
                or exists(select 1 from cards c where c.board_id=b.id and c.id=j.entity_id
                    and c.deleted_at is null and not exists(select 1 from tombstones t
                      where t.entity_type='card' and t.entity_id=c.id)))
              and (j.operation='card.delete' or exists (
                select 1 from roaming_field_versions v where v.workspace_id=b.workspace_id
                and v.event_id=j.event_id and v.replica_id=j.replica_id and v.logical_clock=j.logical_clock
              ))),'[]'::jsonb) as facts
        from eligible b join recovery_publications q on q.board_id=b.id
        join roaming_board_capabilities cap on cap.board_id=b.id where b.id=$1 and exists (
          select 1 from roaming_board_authorizations a
          where a.board_id=b.id and a.capability_epoch=b.access_epoch and a.revoked_at is null
          and a.author_public_key=$2 and a.role in ('owner','member')
          and exists(select 1 from workspaces w where w.id=b.workspace_id and
            (w.owner_user_id=a.user_id or exists(select 1 from workspace_members m
             where m.workspace_id=w.id and m.user_id=a.user_id and m.role='member'
               and m.deactivated_at is null and m.deleted_at is null))))
    "#)).bind(id).bind(transport.author_public_key()).fetch_optional(&mut *tx).await?;
    let Some(row) = row else {
        tx.rollback().await?;
        postpone(pool, id, "ineligible").await?;
        tracing::debug!(%board, %author, reason="ineligible", "board-recovery/1 skipped");
        return Ok(());
    };
    let epoch: i64 = row.try_get("access_epoch")?;
    let replica: Uuid = row.try_get("replica_id")?;
    let generation: i64 = row.try_get("generation")?;
    let mut payload =
        json!({"goal":row.try_get::<Value,_>("goal")?, "facts":row.try_get::<Value,_>("facts")?});
    if let Some(structure) = row.try_get::<Option<Value>, _>("structure")? {
        payload["structure"] = structure;
    }
    let key: String = row.try_get("board_key_base64")?;
    let digest: [u8; 32] = Sha256::new()
        .chain_update(transport.author_public_key())
        .chain_update(key.as_bytes())
        .chain_update(epoch.to_be_bytes())
        .chain_update(serde_json::to_vec(&payload)?)
        .finalize()
        .into();
    let columns = payload["goal"]["columns"].as_array().map_or(0, Vec::len);
    let cards = payload["goal"]["cards"].as_array().map_or(0, Vec::len);
    let facts = payload["facts"].as_array().map_or(0, Vec::len);
    if let Some(old) = sent.get(&id).filter(|old| {
        old.generation == generation
            && old.digest == digest
            && old.at.elapsed() < Duration::from_secs(6 * 3600)
    }) {
        tracing::debug!(%board, %author, epoch, seq=old.seq, head=%old.head,
            ref_id=%old.ref_id, columns, cards, reason="unchanged", "board-recovery/1 skipped");
        return Ok(());
    }
    let signature = format!("{:x}", Sha256::digest(digest));
    let packet = match wire::load(&mut tx, id, "recovery", &signature).await? {
        Some(p) => {
            sqlx::query(
                "update roaming_wire set generation=$2 where board_id=$1 and slot='recovery'",
            )
            .bind(id)
            .bind(generation)
            .execute(&mut *tx)
            .await?;
            p
        }
        None => {
            let seq: i64 = sqlx::query_scalar("select allocate_roaming_replica_seq($1)")
                .bind(replica)
                .fetch_one(&mut *tx)
                .await?;
            let envelope = RoamingBoardEvent {
                protocol_version: ROAMING_PROTOCOL_VERSION.into(),
                event_id: Uuid::now_v7().to_string(),
                workspace_id: row.try_get::<Uuid, _>("workspace_id")?.to_string(),
                board_id: id.to_string(),
                capability_epoch: epoch,
                replica_id: replica.to_string(),
                replica_seq: seq,
                logical_clock: 1,
                entity_type: "board".into(),
                entity_id: id.to_string(),
                operation: "board.recovery/1".into(),
                field_mask: vec![],
                payload,
                occurred_at: chrono_fallback_timestamp(),
            };

            wire::store(
                &mut tx, id, "recovery", signature, generation, &envelope, transport, &key,
            )
            .await?
        }
    };
    tx.commit().await?;
    let seq = packet.seq;
    let sending = Instant::now();
    let ref_id = alias(&packet.ref_id);
    let report = match wire::dispatch(pool, transport, id, "recovery", packet).await {
        Ok(report) => report,
        Err(error) => {
            let detail = error.downcast_ref::<p2p_kanban_nostr_transport::RecoveryFailure>();
            let accepted = detail.and_then(|d| d.accepted);
            let reason = match (detail, accepted) {
                (None, _) => "encode_or_budget",
                (_, Some(_)) => "quorum",
                _ => "send",
            };
            tracing::warn!(%board, %author, epoch, seq, %ref_id, columns, cards, facts, reason,
                relays=?detail.map(|d| &d.issues), phase=detail.map_or("prepare", |d| d.phase),
                pages=detail.map(|d| d.pages), accepted, required=detail.map(|d| d.required),
                head=?detail.and_then(|d| d.head.as_deref()).map(alias),
                ms=started.elapsed().as_millis() as u64, "board-recovery/1 publish failed");
            return Err(error);
        }
    };
    let head = alias(&report.nostr_event_id);
    // Never acknowledge edits committed while pages were in flight.
    sqlx::query(
        "update recovery_publications set confirmed=$2, head=$3, seq=$4,
        published_epoch=$5, published_at=case when seq=$4 and published_at is not null then published_at else clock_timestamp() end, attempts=0,
        last_error=null, due_at=clock_timestamp()+interval '1 second'
        where board_id=$1 and confirmed <= $2 and (seq is null or seq<=$4)",
    )
    .bind(id)
    .bind(generation)
    .bind(&head)
    .bind(seq)
    .bind(epoch)
    .execute(pool)
    .await?;
    tracing::info!(
        %board, %author, epoch, seq, generation, %ref_id, %head, columns, cards, facts,
        relays=?report.issues, pages=report.pages, accepted=report.accepted, required=report.required,
        ms = started.elapsed().as_millis() as u64,
        send_ms = sending.elapsed().as_millis() as u64,
        "board-recovery/1 published"
    );
    sent.insert(
        id,
        Published {
            generation,
            digest,
            at: Instant::now(),
            seq,
            head,
            ref_id,
        },
    );
    Ok(())
}

async fn postpone(pool: &PgPool, id: Uuid, reason: &str) -> anyhow::Result<()> {
    sqlx::query(
        "update recovery_publications set last_error=$2,
        due_at=clock_timestamp()+make_interval(secs=>least(60, 2 << least(attempts,5))),
        attempts=least(30,attempts+1) where board_id=$1",
    )
    .bind(id)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

// The fast loop reads only due dirty IDs. A periodic audit also picks up
// authority changes, migration edge cases and the six-hour refresh.
pub(super) async fn run(pool: PgPool, transport: NostrTransport) {
    let mut sent = Sent::new();
    let mut jobs = tokio::task::JoinSet::new();
    let mut running = HashSet::new();
    let mut waiting = std::collections::VecDeque::new();
    let mut queued = HashSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut audit = Instant::now();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let full = Instant::now() >= audit;
                let query = if full {
                    sent.retain(|_, entry| entry.at.elapsed() < Duration::from_secs(6 * 3600));
                    audit = Instant::now() + Duration::from_secs(15);
                    format!("select b.id from ({BASELINE_BOARDS_SQL}) b join recovery_publications q
                        on q.board_id=b.id where q.due_at<=now() order by (q.generation>q.confirmed) desc,q.due_at")
                } else {
                    "select q.board_id from recovery_publications q join boards b on b.id=q.board_id
                     where q.confirmed<q.generation and q.due_at<=now() and b.deleted_at is null
                     order by q.due_at,q.board_id".to_string()
                };
                match sqlx::query_scalar::<_, Uuid>(&query).fetch_all(&pool).await {
                    Ok(ids) => {
                        for id in ids {
                            if !running.contains(&id) && queued.insert(id) { waiting.push_back(id); }
                        }
                    }
                    Err(error) => tracing::warn!(%error,"cannot list recovery boards"),
                }
            }
            Some(result) = jobs.join_next(), if !jobs.is_empty() => {
                match result {
                    Ok((id, cache)) => { running.remove(&id); sent.extend(cache); }
                    Err(error) => {
                        tracing::warn!(%error,"restarting recovery scheduler");
                        jobs.shutdown().await;
                        running.clear();
                        audit=Instant::now();
                    }
                }
            }
        }
        while jobs.len() < 4 {
            let Some(id) = waiting.pop_front() else {
                break;
            };
            queued.remove(&id);
            running.insert(id);
            let mut cache = Sent::new();
            if let Some(old) = sent.remove(&id) {
                cache.insert(id, old);
            }
            let db = pool.clone();
            let client = transport.clone();
            jobs.spawn(async move {
                if let Err(error) = publish(&db, &client, id, &mut cache).await {
                    let reason = match error.downcast_ref::<p2p_kanban_nostr_transport::RecoveryFailure>() {
                        Some(detail) if detail.accepted.is_some() => "quorum",
                        Some(_) => "send",
                        None => "prepare_or_store",
                    };
                    cache.clear();
                    if postpone(&db,id,reason).await.is_err() {
                        tracing::warn!(board=%alias(&id.to_string()),"cannot postpone recovery");
                    }
                    tracing::warn!(board=%alias(&id.to_string()),reason,"recovery publication pending");
                }
                (id,cache)
            });
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "recovery_test.rs"]
mod test;
