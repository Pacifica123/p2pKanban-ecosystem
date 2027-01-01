use std::{sync::Arc, time::Duration};

use sqlx::PgPool;

use crate::config::Settings;

#[cfg(feature = "nostr-shadow")]
pub fn spawn_nostr_worker(settings: Arc<Settings>, db: PgPool) {
    if !settings.transports.nostr.enabled {
        tracing::info!("Nostr shadow transport is disabled");
        return;
    }

    tokio::spawn(async move {
        if let Err(error) = run_nostr_worker(settings, db).await {
            tracing::error!(error = %error, "Nostr shadow worker stopped");
        }
    });
}

#[cfg(not(feature = "nostr-shadow"))]
pub fn spawn_nostr_worker(settings: Arc<Settings>, _db: PgPool) {
    if settings.transports.nostr.enabled {
        tracing::error!("Nostr shadow transport requested but backend feature is disabled");
    }
}

#[cfg(feature = "nostr-shadow")]
pub fn spawn_roaming_worker(settings: Arc<Settings>, db: PgPool) {
    if !settings.transports.nostr.enabled {
        return;
    }
    tokio::spawn(async move {
        // Startup DB/relay errors must not disable replication until process restart.
        loop {
            if let Err(error) = super::roaming::run(settings.clone(), db.clone()).await {
                tracing::warn!(error = %error, "roaming worker will retry in 5 seconds");
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

/// Device ring (R2): re-publish sealed copies and presence, take in the others'.
#[cfg(feature = "nostr-shadow")]
pub fn spawn_ring_worker(settings: Arc<Settings>, db: PgPool) {
    if !settings.transports.nostr.enabled {
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(crate::modules::ring::SYNC_INTERVAL).await;
            crate::modules::ring::sync_all(settings.clone(), db.clone()).await;
        }
    });
}

#[cfg(not(feature = "nostr-shadow"))]
pub fn spawn_ring_worker(_settings: Arc<Settings>, _db: PgPool) {}

#[cfg(not(feature = "nostr-shadow"))]
pub fn spawn_roaming_worker(_settings: Arc<Settings>, _db: PgPool) {}

#[cfg(feature = "nostr-shadow")]
async fn run_nostr_worker(settings: Arc<Settings>, db: PgPool) -> anyhow::Result<()> {
    use p2p_kanban_nostr_transport::{NostrTransport, NostrTransportConfig};

    let nostr = &settings.transports.nostr;
    let transport = NostrTransport::connect(NostrTransportConfig {
        relays: nostr.relays.clone(),
        secret_key: nostr.secret_key.clone().unwrap_or_default(),
        master_key: nostr.master_key()?,
        event_kind: nostr.event_kind,
        fetch_timeout: Duration::from_secs(nostr.fetch_timeout_secs),
        min_relay_acks: nostr.min_relay_acks,
    })
    .await?;

    if nostr.backfill_on_start {
        let queued = super::repo::enqueue_nostr_backfill(&db).await?;
        tracing::info!(
            queued,
            "queued existing sync events for Nostr shadow backfill"
        );
    }

    let poll = Duration::from_millis(settings.transports.worker_poll_interval_ms);
    loop {
        let batch = match super::repo::claim_nostr_batch(
            &db,
            settings.transports.batch_size.min(5),
            settings.transports.max_attempts,
        )
        .await
        {
            Ok(batch) => batch,
            Err(error) => {
                tracing::warn!(error = %error, "could not claim Nostr shadow outbox batch");
                tokio::time::sleep(poll).await;
                continue;
            }
        };

        if batch.is_empty() {
            tokio::time::sleep(poll).await;
            continue;
        }

        for item in batch {
            match publish_shadow(&db, &transport, &item).await {
                Ok(receipt) => {
                    if let Err(error) =
                        super::repo::mark_delivered(&db, item.outbox_id, &receipt).await
                    {
                        tracing::warn!(
                            outbox_id = %item.outbox_id,
                            error = %error,
                            "Nostr event was published but outbox receipt was not persisted"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        outbox_id = %item.outbox_id,
                        error = %error,
                        "Nostr shadow publish failed"
                    );
                    if let Err(mark_error) = super::repo::mark_failed(
                        &db,
                        item.outbox_id,
                        &format!("{error:#}"),
                        settings.transports.max_attempts,
                    )
                    .await
                    {
                        tracing::error!(
                            outbox_id = %item.outbox_id,
                            error = %mark_error,
                            "could not persist Nostr shadow failure"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(feature = "nostr-shadow")]
async fn publish_shadow(
    db: &PgPool,
    t: &p2p_kanban_nostr_transport::NostrTransport,
    item: &super::repo::ClaimedMirrorEvent,
) -> anyhow::Result<String> {
    use serde_json::Value;
    let id = item.outbox_id;
    let mut tx = db.begin().await?;
    let (frame, mut accepted) = sqlx::query_as::<_, (Option<Value>, Vec<String>)>(
        "select signed_frame,accepted_urls from sync_transport_outbox where id=$1 for update",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let signed = match frame {
        Some(f) if f["pubkey"] == t.author_public_key() => f,
        _ => {
            let f = t.freeze_shadow(item.envelope.clone())?;
            accepted.clear();
            sqlx::query(
                "update sync_transport_outbox set signed_frame=$2,accepted_urls='{}' where id=$1",
            )
            .bind(id)
            .bind(&f)
            .execute(&mut *tx)
            .await?;
            f
        }
    };
    tx.commit().await?;
    let urls = t.urls();
    accepted.retain(|url| urls.contains(url));
    let missing: Vec<_> = urls
        .into_iter()
        .filter(|url| !accepted.contains(url))
        .collect();
    if accepted.len() < t.required() {
        let (new, _) = t.transmit(&missing, &signed).await?;
        accepted.extend(new);
        sqlx::query("update sync_transport_outbox set accepted_urls=$2 where id=$1 and signed_frame->>'id'=$3").bind(id).bind(&accepted).bind(signed["id"].as_str()).execute(db).await?;
    }
    anyhow::ensure!(
        accepted.len() >= t.required(),
        "shadow confirmations {}/{}",
        accepted.len(),
        t.required()
    );
    Ok(signed["id"].as_str().unwrap_or_default().into())
}
