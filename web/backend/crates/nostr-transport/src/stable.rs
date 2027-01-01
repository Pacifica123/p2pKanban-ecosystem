use super::*;
use std::{collections::HashMap, time::Instant};
use tokio::sync::Mutex;
#[derive(Default)]
pub(super) struct Shared {
    gates: Mutex<HashMap<String, (Instant, u32)>>,
    pools: Mutex<HashMap<Vec<String>, Client>>,
}
impl NostrTransport {
    pub fn urls(&self) -> Vec<String> {
        let mut urls = Vec::new();
        for url in &self.config.relays {
            if let Ok(url) = RelayUrl::parse(url) {
                if !urls.contains(&url.to_string()) {
                    urls.push(url.to_string());
                }
            }
        }
        urls
    }
    pub fn required(&self) -> usize {
        self.config.min_relay_acks
    }
    pub async fn extended(&self, extras: &[String]) -> Result<Self> {
        let mut next = self.clone();
        let mut added = Vec::new();
        for url in extras {
            if !self.urls().contains(&RelayUrl::parse(url)?.to_string()) {
                added.push(url.clone());
            }
        }
        if added.is_empty() {
            return Ok(next);
        }
        added.sort();
        added.dedup();
        next.config.relays.extend(added.clone());
        let mut pools = self.shared.pools.lock().await;
        if !pools.contains_key(&added) {
            let client = Client::new(self.keys.clone());
            for url in &next.config.relays {
                client.add_relay(url).await?;
            }
            client.connect().await;
            pools.insert(added.clone(), client);
        }
        next.client = pools[&added].clone();
        Ok(next)
    }
    pub async fn probe(&self, url: &str) -> bool {
        let client = Client::default();
        if client.add_relay(url).await.is_err() {
            return false;
        }
        client.connect().await;
        client.wait_for_connection(Duration::from_secs(4)).await;
        let Ok(relay) = client.relay(url).await else {
            return false;
        };
        if !relay.is_connected() {
            return false;
        }
        // Never send board identifiers or a test EVENT during discovery.
        let filter = Filter::new()
            .kind(Kind::Custom(
                self.config
                    .event_kind
                    .saturating_add(ROAMING_EVENT_KIND_OFFSET),
            ))
            .limit(1);
        matches!(
            tokio::time::timeout(
                Duration::from_secs(5),
                relay.fetch_events(filter, Duration::from_secs(4), Default::default())
            )
            .await,
            Ok(Ok(_))
        )
    }
    pub fn freeze_frames(
        &self,
        e: &RoamingBoardEvent,
        key: &str,
        recovery: bool,
    ) -> Result<Vec<serde_json::Value>> {
        let tag = NostrCodec::roaming_capability_from_board_key(&e.board_id, key)?.board_tag;
        let sealed = NostrCodec::seal_roaming_with_board_key(e, key)?;
        let sign = |tag: String, content: String| -> Result<serde_json::Value> {
            let event = EventBuilder::new(
                Kind::Custom(
                    self.config
                        .event_kind
                        .saturating_add(ROAMING_EVENT_KIND_OFFSET),
                ),
                content,
            )
            .tags([Tag::identifier(tag), Tag::hashtag("p2pkanban-roaming")])
            .sign_with_keys(&self.keys)?;
            Ok(serde_json::to_value(event)?)
        };
        if !recovery {
            return Ok(vec![sign(tag, sealed)?]);
        }
        if !sealed.is_ascii() || sealed.len() > 32768 * 128 {
            bail!("recovery set exceeds page budget")
        }
        let mut frames = Vec::new();
        let mut ids = Vec::new();
        for part in sealed.as_bytes().chunks(32768) {
            let frame = sign(format!("{tag}.r1.p"), std::str::from_utf8(part)?.to_owned())?;
            ids.push(frame["id"].clone());
            frames.push(frame);
        }
        frames.push(sign(
            format!("{tag}.r1"),
            serde_json::json!({"v":1,"ids":ids}).to_string(),
        )?);
        Ok(frames)
    }
    pub async fn transmit(
        &self,
        urls: &[String],
        frame: &serde_json::Value,
    ) -> Result<(Vec<String>, RelayIssues)> {
        let event: Event = serde_json::from_value(frame.clone())?;
        let mut targets = Vec::new();
        let mut issues = Vec::new();
        // One in-flight write per public relay across all boards and queues.
        loop {
            let mut gates = self.shared.gates.lock().await;
            let now = Instant::now();
            let busy = urls
                .iter()
                .any(|u| gates.get(u).is_some_and(|(due, n)| *n == 0 && *due > now));
            if busy {
                drop(gates);
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            for (i, u) in urls.iter().enumerate() {
                if u.starts_with("wss://") {
                    let gate = gates.entry(u.clone()).or_insert((now, 0));
                    if gate.0 > now {
                        issues.push((i, "cooldown"));
                        continue;
                    }
                    gate.0 = now + Duration::from_secs(10);
                }
                targets.push(u.clone());
            }
            break;
        }
        let mut jobs = tokio::task::JoinSet::new();
        for url in targets {
            let client = self.client.clone();
            let signed = event.clone();
            jobs.spawn(async move {
                let result = match client.relay(&url).await {
                    Ok(r) => {
                        match tokio::time::timeout(Duration::from_secs(8), r.send_event(&signed))
                            .await
                        {
                            Ok(Ok(_)) => Ok(()),
                            Ok(Err(e)) => Err(issue(&e.to_string())),
                            Err(_) => Err("timeout"),
                        }
                    }
                    Err(_) => Err("not_connected"),
                };
                (url, result)
            });
        }
        let mut accepted = vec![];
        while let Some(joined) = jobs.join_next().await {
            let (u, result) = joined?;
            let ok = result.is_ok();
            let reason = result.err().unwrap_or("other");
            let mut gates = self.shared.gates.lock().await;
            if u.starts_with("wss://") {
                let gate = gates.get_mut(&u).unwrap();
                if ok {
                    *gate = (Instant::now() + Duration::from_millis(250), 0)
                } else {
                    gate.1 = (gate.1 + 1).min(7);
                    gate.0 = Instant::now()
                        + Duration::from_secs(match reason {
                            "blocked" | "restricted" | "auth-required" => 1800,
                            "rate-limited" => 300,
                            _ => 5 << gate.1,
                        });
                }
            }
            if ok {
                accepted.push(u)
            } else {
                issues.push((urls.iter().position(|v| v == &u).unwrap(), reason))
            }
        }
        Ok((accepted, issues))
    }
    pub fn open_direct(
        frame: serde_json::Value,
        kind: u16,
        board: &str,
        key: &str,
    ) -> Result<RecoveredRoamingEvent> {
        let signed: Event = serde_json::from_value(frame)?;
        signed.verify()?;
        let tag = NostrCodec::roaming_capability_from_board_key(board, key)?.board_tag;
        if signed.kind != Kind::Custom(kind.saturating_add(ROAMING_EVENT_KIND_OFFSET))
            || signed.tags.identifier() != Some(tag.as_str())
        {
            bail!("wrong board or kind")
        }
        let event = NostrCodec::open_roaming_with_board_key(board, &signed.content, key)?;
        if event.board_id != board {
            bail!("wrong board")
        }
        Ok(RecoveredRoamingEvent {
            event,
            nostr_event_id: signed.id.to_string(),
            signed_at: signed.created_at.as_secs(),
            author_public_key: signed.pubkey.to_string(),
        })
    }
}
impl NostrTransport {
    pub fn freeze_catalog(
        &self,
        recipient: &str,
        payload: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        let recipient_key = PublicKey::from_hex(recipient)?;
        let parts = device_link::encrypt(&self.config.secret_key, recipient, payload)?;
        let content = serde_json::to_string(&serde_json::json!({
            "protocol": DEVICE_CATALOG_PROTOCOL,
            "recipient": recipient,
            "parts": parts,
        }))?;
        let builder = EventBuilder::new(
            Kind::Custom(
                self.config
                    .event_kind
                    .saturating_add(DEVICE_CATALOG_KIND_OFFSET),
            ),
            content,
        )
        .tags([
            Tag::public_key(recipient_key),
            Tag::hashtag("p2pkanban-device-catalog"),
        ]);

        Ok(serde_json::to_value(builder.sign_with_keys(&self.keys)?)?)
    }
    pub fn freeze_shadow(&self, e: SyncEnvelope) -> Result<serde_json::Value> {
        let content = self.codec.seal(e)?;
        Ok(serde_json::to_value(
            EventBuilder::new(Kind::Custom(self.config.event_kind), content)
                .sign_with_keys(&self.keys)?,
        )?)
    }
}
impl NostrTransport {
    /// A reserve must return the actual signed set through its own connection.
    pub async fn read_back(&self, url: &str, frames: &[serde_json::Value]) -> Result<()> {
        let relay = self.client.relay(url).await?;
        for chunk in frames.chunks(32) {
            let mut ids = std::collections::HashSet::new();
            for frame in chunk {
                ids.insert(EventId::from_hex(frame["id"].as_str().unwrap_or_default())?);
            }
            let filter = Filter::new().ids(ids.iter().copied()).limit(ids.len());
            let found = relay
                .fetch_events(filter, Duration::from_secs(4), Default::default())
                .await?;
            for e in found.iter() {
                if e.verify().is_ok() {
                    ids.remove(&e.id);
                }
            }
            if !ids.is_empty() {
                bail!("incomplete read back")
            }
        }
        Ok(())
    }
}
