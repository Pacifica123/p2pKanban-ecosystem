use super::*;
use p2p_kanban_nostr_transport::{RecoveryFailure, RecoveryReceipt};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub(super) struct Packet {
    pub seq: i64,
    pub ref_id: String,
    pub frames: Vec<Value>,
    pub digest: String,
    progress: BTreeMap<String, usize>,
}
pub(super) async fn load(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    slot: &str,
    digest: &str,
) -> anyhow::Result<Option<Packet>> {
    let row=sqlx::query("select *,created_at>now()-interval '6 hours' as recent from roaming_wire where board_id=$1 and slot=$2 and digest=$3 for update")
        .bind(id).bind(slot).bind(digest).fetch_optional(&mut **tx).await?;
    let Some(r) = row else { return Ok(None) };
    let recent: bool = r.try_get("recent")?;
    // Refresh a completed snapshot periodically. Never remint an incomplete retry.
    if slot == "recovery"
        && !recent
        && r.try_get::<i32, _>("copies")? >= r.try_get::<i32, _>("required")?
    {
        return Ok(None);
    }
    Ok(Some(Packet {
        seq: r.try_get("seq")?,
        ref_id: r.try_get("ref_id")?,
        frames: serde_json::from_value(r.try_get("frames")?)?,
        digest: digest.into(),
        progress: serde_json::from_value(r.try_get("progress")?)?,
    }))
}
pub(super) async fn store(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    slot: &str,
    digest: String,
    generation: i64,
    e: &RoamingBoardEvent,
    t: &NostrTransport,
    key: &str,
) -> anyhow::Result<Packet> {
    let frames = t.freeze_frames(e, key, slot == "recovery")?;
    sqlx::query("insert into roaming_wire(board_id,slot,digest,epoch,generation,seq,ref_id,frames,required) values($1,$2,$3,$4,$5,$6,$7,$8,$9)
     on conflict(board_id,slot) do update set digest=$3,epoch=$4,generation=$5,seq=$6,ref_id=$7,frames=$8,required=$9,progress='{}',copies=0,created_at=now()")
        .bind(id).bind(slot).bind(&digest).bind(e.capability_epoch).bind(generation).bind(e.replica_seq).bind(&e.event_id).bind(json!(frames)).bind(t.required() as i32).execute(&mut **tx).await?;
    Ok(Packet {
        seq: e.replica_seq,
        ref_id: e.event_id.clone(),
        frames,
        digest,
        progress: Default::default(),
    })
}
pub(super) async fn routes(
    pool: &PgPool,
    t: &NostrTransport,
    id: Uuid,
) -> anyhow::Result<(NostrTransport, bool)> {
    let (extras,early)=sqlx::query_as::<_,(Vec<String>,bool)>("select p.extras,p.early from boards b join workspaces w on b.workspace_id=w.id join roaming_policy p on p.user_id=w.owner_user_id where b.id=$1")
        .bind(id).fetch_optional(pool).await?.unwrap_or_default();
    Ok((t.extended(&extras).await?, early))
}
pub(super) async fn dispatch(
    pool: &PgPool,
    t: &NostrTransport,
    id: Uuid,
    slot: &str,
    mut packet: Packet,
) -> anyhow::Result<RecoveryReceipt> {
    let original = t.urls();
    let (t, early) = routes(pool, t, id).await?;
    let required = t.required();
    let urls = t.urls();
    let n = packet.frames.len();
    let pages = n - 1;
    let reserve = |u: &String| slot == "recovery" && !original.contains(u);
    let mut complete = 0;
    let mut issues = vec![];
    for (i, frame) in packet.frames.iter().enumerate() {
        let targets: Vec<_> = urls
            .iter()
            .filter(|u| packet.progress.get(*u).copied().unwrap_or(0) == i)
            .cloned()
            .collect();
        if !targets.is_empty() {
            let (ok, bad) = t.transmit(&targets, frame).await?;
            issues.extend(
                bad.into_iter()
                    .map(|(k, r)| (urls.iter().position(|u| u == &targets[k]).unwrap(), r)),
            );
            for url in ok {
                packet.progress.insert(url, i + 1);
            }
        }
        let head = i == pages;
        // n = OK on all frames. For new operators n+1 also requires read-back.
        let mut checked = false;
        if head {
            for (index, u) in urls.iter().enumerate() {
                if reserve(u) && packet.progress.get(u) == Some(&n) {
                    checked = true;
                    if matches!(
                        tokio::time::timeout(
                            Duration::from_secs(8),
                            t.read_back(u, &packet.frames)
                        )
                        .await,
                        Ok(Ok(()))
                    ) {
                        packet.progress.insert(u.clone(), n + 1);
                    } else {
                        issues.push((index, "read_back"))
                    }
                }
            }
        }
        let count = |min: usize| {
            urls.iter()
                .filter(|u| {
                    packet.progress.get(*u).copied().unwrap_or(0)
                        >= min + usize::from(min == n && reserve(u))
                })
                .count()
        };
        let accepted = count(i + 1);
        let copies = count(n);
        complete = copies;
        if checked || !targets.is_empty() || head {
            let changed=sqlx::query("update roaming_wire set progress=$4,copies=$5,required=$6 where board_id=$1 and slot=$2 and digest=$3 and ref_id=$7")
                .bind(id).bind(slot).bind(&packet.digest).bind(json!(packet.progress)).bind(copies as i32).bind(required as i32).bind(&packet.ref_id).execute(pool).await?;
            anyhow::ensure!(changed.rows_affected() == 1, "superseded packet");
        }

        if accepted < required && (head || !early || accepted == 0) {
            return Err(anyhow::anyhow!(RecoveryFailure {
                issues,
                phase: if head { "head" } else { "page" },
                pages: i,
                accepted: Some(accepted),
                required,
                head: head.then(|| frame["id"].as_str().unwrap_or_default().into())
            }));
        }
    }
    Ok(RecoveryReceipt {
        issues,
        nostr_event_id: packet.frames[pages]["id"]
            .as_str()
            .unwrap_or_default()
            .into(),
        pages,
        accepted: complete,
        required,
    })
}
pub(crate) async fn ordinary(
    pool: &PgPool,
    t: &NostrTransport,
    e: &RoamingBoardEvent,
    key: &str,
) -> anyhow::Result<RecoveryReceipt> {
    let id = Uuid::parse_str(&e.board_id)?;
    let slot = &e.event_id;
    let digest = format!(
        "{:x}",
        Sha256::new()
            .chain_update(t.author_public_key())
            .chain_update(key)
            .chain_update(serde_json::to_vec(e)?)
            .finalize()
    );
    let mut tx = pool.begin().await?;
    sqlx::query("select pg_advisory_xact_lock(hashtextextended($1,1))")
        .bind(slot)
        .execute(&mut *tx)
        .await?;
    let packet = match load(&mut tx, id, slot, &digest).await? {
        Some(p) => p,
        None => store(&mut tx, id, slot, digest, 0, e, t, key).await?,
    };
    tx.commit().await?;
    dispatch(pool, t, id, slot, packet).await
}

// No addresses from public directories or board contents enter the SDK pool.
const RESERVES: [&str; 2] = ["wss://relay.nostr.net", "wss://relay.nos.social"];
async fn discover(db: &PgPool, s: &Settings, t: &NostrTransport, user: Uuid) -> anyhow::Result<()> {
    use crate::modules::ring;
    let Some(account) = ring::account_of(db, user).await? else {
        return Ok(());
    };
    let (_, state) = ring::folded(db, &account).await?;
    let (_, keys) = ring::node_keys(s)?;
    let me = keys.public_key().to_hex();
    anyhow::ensure!(
        state["members"].as_array().is_some_and(|m| m
            .iter()
            .any(|a| a["publicKey"] == me && a["role"] == "admin")),
        "node is not a ring admin"
    );
    anyhow::ensure!(
        !state["readerOutdated"]
            .as_array()
            .is_some_and(|v| !v.is_empty()),
        "newer ring protocol"
    );
    let mut urls: Vec<String> = serde_json::from_value(state["relays"]["urls"].clone())?;
    let old = urls.len();
    let mut extra = Vec::new();
    for u in RESERVES {
        if urls.iter().any(|v| v.trim_end_matches('/') == u) {
            extra.push(u.to_string());
        } else if urls.len() < 16 && t.probe(u).await {
            urls.push(u.into());
            extra.push(u.to_string());
        }
    }
    if urls.len() != old {
        if !sqlx::query_scalar::<_, bool>("select discovery from roaming_policy where user_id=$1")
            .bind(user)
            .fetch_one(db)
            .await?
        {
            return Ok(());
        }
        let (_, fresh) = ring::folded(db, &account).await?;
        anyhow::ensure!(state["heads"] == fresh["heads"], "concurrent ring update");
        let body =
            json!({"type":"relays","relays":{"urls":urls,"minAcks":state["relays"]["minAcks"]}});
        ring::append(db, &keys, &account, body.as_object().unwrap().clone()).await?;
    }
    let mut tx = db.begin().await?;
    let changed=sqlx::query("update roaming_policy set extras=$2 where user_id=$1 and discovery and extras is distinct from $2")
     .bind(user).bind(extra).execute(&mut *tx).await?;
    if changed.rows_affected() > 0 {
        wake(&mut tx, user).await?;
    }
    tx.commit().await?;
    if urls.len() != old {
        ring::sync_account(s, db, user, &account).await?;
    }
    Ok(())
}
pub(crate) async fn wake(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("update recovery_publications q set generation=generation+1 from boards b join workspaces w on w.id=b.workspace_id where b.id=q.board_id and w.owner_user_id=$1")
        .bind(user).execute(&mut **tx).await?;
    Ok(())
}
pub(super) async fn maintain(db: PgPool, s: Arc<Settings>, t: NostrTransport) {
    let mut last = std::collections::HashMap::new();
    loop {
        if let Ok(users) =
            sqlx::query_scalar::<_, Uuid>("select user_id from roaming_policy where discovery")
                .fetch_all(&db)
                .await
        {
            last.retain(|id, _| users.contains(id));
            for user in users {
                let now = std::time::Instant::now();
                if last.get(&user).is_some_and(|due| *due > now) {
                    continue;
                }
                let delay = 900;
                last.insert(user, now + Duration::from_secs(delay));
                if let Err(error) = discover(&db, &s, &t, user).await {
                    tracing::warn!(%error,"relay discovery deferred");
                }
            }
        }
        let _=sqlx::query("delete from roaming_wire where slot<>'recovery' and copies>=required and created_at<now()-interval '1 day'").execute(&db).await;
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}
pub(crate) async fn direct(
    db: &PgPool,
    workspace: Uuid,
    board: Uuid,
    user: Uuid,
    kind: u16,
    frame: Value,
) -> anyhow::Result<()> {
    let key:String=sqlx::query_scalar("select c.board_key_base64 from roaming_board_capabilities c join boards b on b.id=c.board_id join workspaces w on w.id=b.workspace_id where b.id=$1 and b.workspace_id=$2 and c.capability_epoch=w.access_epoch")
        .bind(board).bind(workspace).fetch_one(db).await?;
    let r = NostrTransport::open_direct(frame, kind, &board.to_string(), &key)?;
    anyhow::ensure!(
        r.event.protocol_version == ROAMING_PROTOCOL_VERSION
            && r.event.workspace_id == workspace.to_string(),
        "scope mismatch"
    );
    let actor = roaming_event_actor(db, workspace, board, &r).await?;
    anyhow::ensure!(actor == user, "wrong actor");
    apply_remote_event(db, workspace, &r).await?;
    if r.event.operation != "board.activity" && r.event.payload.get("activity").is_some() {
        super::super::roaming_history::ingest(db, &r, actor).await?;
    }
    Ok(())
}

pub(super) async fn catalog(
    pool: &PgPool,
    t: &NostrTransport,
    id: Uuid,
    recipient: &str,
    payload: &Value,
) -> anyhow::Result<RecoveryReceipt> {
    let slot = format!("catalog:{recipient}");
    let digest = format!(
        "{:x}",
        Sha256::new()
            .chain_update(t.author_public_key())
            .chain_update(serde_json::to_vec(payload)?)
            .finalize()
    );
    let mut tx = pool.begin().await?;
    sqlx::query("select pg_advisory_xact_lock(hashtextextended($1,2))")
        .bind(format!("{id}:{slot}"))
        .execute(&mut *tx)
        .await?;
    let packet = match load(&mut tx, id, &slot, &digest).await? {
        Some(p) => p,
        None => {
            let frame = t.freeze_catalog(recipient, payload)?;
            let ref_id = frame["id"].as_str().unwrap_or_default().to_owned();
            let frames = vec![frame];
            sqlx::query("insert into roaming_wire(board_id,slot,digest,epoch,generation,seq,ref_id,frames,required) values($1,$2,$3,0,0,0,$4,$5,$6)
      on conflict(board_id,slot) do update set digest=$3,ref_id=$4,frames=$5,required=$6,progress='{}',copies=0,created_at=now()")
      .bind(id).bind(&slot).bind(&digest).bind(&ref_id).bind(json!(frames)).bind(t.required() as i32).execute(&mut *tx).await?;
            Packet {
                frames,
                ref_id,
                seq: 0,
                digest,
                progress: Default::default(),
            }
        }
    };
    tx.commit().await?;
    dispatch(pool, t, id, &slot, packet).await
}
