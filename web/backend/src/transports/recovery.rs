// Recovery/1 is an index over this writer's own immutable operations.
// A current SQL value alone cannot supply its causal version.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Instant;

struct Published {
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
        select b.*, roaming_board_snapshot(b.id) as goal,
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
        from eligible b where b.id=$1 and exists (
          select 1 from roaming_board_authorizations a
          where a.board_id=b.id and a.capability_epoch=b.access_epoch and a.revoked_at is null
          and a.author_public_key=$2 and a.role in ('owner','member')
          and exists(select 1 from workspaces w where w.id=b.workspace_id and
            (w.owner_user_id=a.user_id or exists(select 1 from workspace_members m
             where m.workspace_id=w.id and m.user_id=a.user_id and m.role='member'
               and m.deactivated_at is null and m.deleted_at is null))))
    "#)).bind(id).bind(transport.author_public_key()).fetch_optional(&mut *tx).await?;
    let Some(row) = row else {
        tracing::debug!(%board, %author, reason="ineligible", "board-recovery/1 skipped");
        return Ok(());
    };
    let epoch: i64 = row.try_get("access_epoch")?;
    let replica: Uuid = row.try_get("replica_id")?;
    let payload =
        json!({"goal":row.try_get::<Value,_>("goal")?, "facts":row.try_get::<Value,_>("facts")?});
    let key: String = row.try_get("board_key_base64")?;
    let digest: [u8; 32] = Sha256::new()
        .chain_update(key.as_bytes())
        .chain_update(epoch.to_be_bytes())
        .chain_update(serde_json::to_vec(&payload)?)
        .finalize()
        .into();
    let columns = payload["goal"]["columns"].as_array().map_or(0, Vec::len);
    let cards = payload["goal"]["cards"].as_array().map_or(0, Vec::len);
    let facts = payload["facts"].as_array().map_or(0, Vec::len);
    if let Some(old) = sent.get(&id).filter(|old|
        old.digest == digest && old.at.elapsed() < Duration::from_secs(6 * 3600))
    {
        tracing::debug!(%board, %author, epoch, seq=old.seq, head=%old.head,
            ref_id=%old.ref_id, columns, cards, reason="unchanged", "board-recovery/1 skipped");
        return Ok(());
    }
    let seq: i64 = sqlx::query_scalar("select allocate_roaming_replica_seq($1)")
        .bind(replica)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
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
    let sending = Instant::now();
    let ref_id = alias(&envelope.event_id);
    let report = match transport.publish_recovery_report(&envelope, &key).await {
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
    tracing::info!(
        %board, %author, epoch, seq, %ref_id, %head, columns, cards, facts,
        relays=?report.issues, pages=report.pages, accepted=report.accepted, required=report.required,
        ms = started.elapsed().as_millis() as u64,
        send_ms = sending.elapsed().as_millis() as u64,
        "board-recovery/1 published"
    );
    sent.insert(id, Published {digest, at: Instant::now(), seq, head, ref_id});
    Ok(())
}

pub(super) async fn run(pool: PgPool, transport: NostrTransport) {
    let mut sent = Sent::new();
    loop {
        match sqlx::query_scalar::<_, Uuid>(&format!("select id from ({BASELINE_BOARDS_SQL}) b"))
            .fetch_all(&pool)
            .await
        {
            Ok(ids) => {
                sent.retain(|id, _| ids.contains(id));
                for id in ids {
                    if publish(&pool, &transport, id, &mut sent).await.is_err() {
                        tracing::warn!(board=%alias(&id.to_string()), "recovery publication pending");
                    }
                }
            }
            Err(error) => tracing::warn!(%error,"cannot list recovery boards"),
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "recovery_test.rs"]
mod test;
