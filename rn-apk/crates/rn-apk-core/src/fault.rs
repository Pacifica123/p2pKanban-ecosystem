//! Deterministic failure points for recovery tests. Production uses [`NoFault`].

use crate::error::{ErrorCategory, ErrorId, Result, RnApkError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FaultPoint {
    DownloadBoundary,
    ExtractBeforeCommit,
    ObjectBeforeRename,
    SignBeforeCommit,
    PublishBeforeSync,
    PublishBeforeRename,
    IndexBeforeSync,
    IndexBeforeRename,
}

pub trait FaultInjector: Send + Sync {
    fn hit(&self, point: FaultPoint) -> Result<()>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoFault;

impl FaultInjector for NoFault {
    fn hit(&self, _point: FaultPoint) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScriptedFault {
    pending: Arc<Mutex<BTreeSet<FaultPoint>>>,
}

impl ScriptedFault {
    pub fn once(points: impl IntoIterator<Item = FaultPoint>) -> Self {
        Self {
            pending: Arc::new(Mutex::new(points.into_iter().collect())),
        }
    }
}

impl FaultInjector for ScriptedFault {
    fn hit(&self, point: FaultPoint) -> Result<()> {
        let mut pending = self.pending.lock().map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "failure injector lock is poisoned",
            )
        })?;
        if pending.remove(&point) {
            Err(RnApkError::new(
                ErrorId::FaultInjected,
                ErrorCategory::Internal,
                format!("injected failure at {point:?}"),
            )
            .at_stage(format!("{point:?}")))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_fault_fires_once_with_a_stable_id() {
        let faults = ScriptedFault::once([FaultPoint::PublishBeforeRename]);
        assert_eq!(
            faults.hit(FaultPoint::PublishBeforeRename).unwrap_err().id,
            ErrorId::FaultInjected
        );
        faults.hit(FaultPoint::PublishBeforeRename).unwrap();
    }
}
