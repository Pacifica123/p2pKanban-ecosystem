use crate::error::{Result, RnApkError};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    Started,
    Progress,
    Artifact,
    Completed,
    Warning,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageEvent {
    pub schema: String,
    pub seq: u64,
    pub elapsed_ms: u128,
    pub stage: String,
    pub kind: EventKind,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_sha256: Option<String>,
}

pub struct JsonEventWriter<W: Write + Send> {
    writer: Mutex<W>,
    sequence: AtomicU64,
    started: Instant,
}

impl<W: Write + Send> JsonEventWriter<W> {
    pub fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
            sequence: AtomicU64::new(0),
            started: Instant::now(),
        }
    }

    pub fn emit(
        &self,
        stage: impl Into<String>,
        kind: EventKind,
        message: impl Into<String>,
    ) -> Result<()> {
        let mut writer = self.writer.lock().map_err(|_| {
            RnApkError::new(
                crate::error::ErrorId::InternalInvariant,
                crate::error::ErrorCategory::Internal,
                "event writer lock was poisoned",
            )
        })?;
        let event = StageEvent {
            schema: "rn-apk.event/v1".to_string(),
            seq: self.sequence.fetch_add(1, Ordering::Relaxed) + 1,
            elapsed_ms: self.started.elapsed().as_millis(),
            stage: stage.into(),
            kind,
            message: message.into(),
            tool_digest: None,
            artifact_sha256: None,
        };
        serde_json::to_writer(&mut *writer, &event).map_err(|error| {
            RnApkError::new(
                crate::error::ErrorId::Serialization,
                crate::error::ErrorCategory::Internal,
                "cannot serialize stage event",
            )
            .caused_by(error)
        })?;
        writer
            .write_all(b"\n")
            .map_err(|error| RnApkError::io("cannot write stage event", error))?;
        writer
            .flush()
            .map_err(|error| RnApkError::io("cannot flush stage event", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_ordered_json_lines() {
        let writer = JsonEventWriter::new(Vec::new());
        writer.emit("analyze", EventKind::Started, "start").unwrap();
        writer
            .emit("analyze", EventKind::Completed, "done")
            .unwrap();
        let bytes = writer.writer.into_inner().unwrap();
        let lines: Vec<_> = String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<StageEvent>(&lines[1]).unwrap().seq,
            2
        );
    }
}
