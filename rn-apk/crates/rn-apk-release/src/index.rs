use fs2::FileExt;
use rn_apk_core::config::Engine;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::fault::{FaultInjector, FaultPoint, NoFault};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const MAX_RECORD_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildRecord {
    pub schema: String,
    pub build_id: String,
    pub created_at_unix: u64,
    pub engine: Engine,
    pub plan_digest: String,
    pub output_directory: PathBuf,
    pub apk: PathBuf,
    pub apk_sha256: String,
    pub build_report: PathBuf,
    pub provenance: PathBuf,
}

#[derive(Debug, Clone)]
pub struct BuildIndex {
    root: PathBuf,
}

impl BuildIndex {
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self> {
        let root = data_root.as_ref().join("build-index");
        fs::create_dir_all(&root)
            .map_err(|error| RnApkError::io("cannot create build index", error))?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
            .map_err(|error| RnApkError::io("cannot protect build index", error))?;
        Ok(Self { root })
    }

    pub fn record(&self, record: &BuildRecord) -> Result<PathBuf> {
        self.record_with_faults(record, &NoFault)
    }

    pub fn record_with_faults(
        &self,
        record: &BuildRecord,
        faults: &dyn FaultInjector,
    ) -> Result<PathBuf> {
        validate_record(record, true)?;
        let lock_path = self.root.join("index.lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path)
            .map_err(|error| RnApkError::io("cannot open build index lock", error))?;
        lock.lock_exclusive()
            .map_err(|error| RnApkError::io("cannot lock build index", error))?;
        let destination = self.root.join(format!("{}.json", record.build_id));
        if destination.exists() {
            let existing = self.load(&record.build_id)?;
            if existing == *record {
                return Ok(destination);
            }
            return Err(RnApkError::new(
                ErrorId::OutputPublishFailed,
                ErrorCategory::Artifact,
                format!("build index already contains {}", record.build_id),
            ));
        }
        let mut temporary = tempfile::NamedTempFile::new_in(&self.root)
            .map_err(|error| RnApkError::io("cannot create build index staging file", error))?;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|error| RnApkError::io("cannot protect build index staging file", error))?;
        serde_json::to_writer_pretty(&mut temporary, record).map_err(|error| {
            RnApkError::new(
                ErrorId::Serialization,
                ErrorCategory::Internal,
                "cannot serialize build index record",
            )
            .caused_by(error)
        })?;
        temporary
            .write_all(b"\n")
            .map_err(|error| RnApkError::io("cannot finish build index record", error))?;
        faults.hit(FaultPoint::IndexBeforeSync)?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| RnApkError::io("cannot sync build index record", error))?;
        faults.hit(FaultPoint::IndexBeforeRename)?;
        temporary
            .persist(&destination)
            .map_err(|error| RnApkError::io("cannot publish build index record", error.error))?;
        File::open(&self.root)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| RnApkError::io("cannot sync build index", error))?;
        drop(lock);
        Ok(destination)
    }

    pub fn load(&self, build_id: &str) -> Result<BuildRecord> {
        validate_build_id(build_id)?;
        let path = self.root.join(format!("{build_id}.json"));
        let metadata = fs::metadata(&path).map_err(|error| {
            RnApkError::new(
                ErrorId::BuildRecordMissing,
                ErrorCategory::Artifact,
                format!("build record {build_id} does not exist"),
            )
            .caused_by(error)
        })?;
        if metadata.len() == 0 || metadata.len() > MAX_RECORD_BYTES || !metadata.is_file() {
            return Err(RnApkError::new(
                ErrorId::BuildRecordMissing,
                ErrorCategory::Artifact,
                format!("build record {build_id} has invalid bounds"),
            ));
        }
        let record: BuildRecord = serde_json::from_slice(
            &fs::read(path)
                .map_err(|error| RnApkError::io("cannot read build index record", error))?,
        )
        .map_err(|error| {
            RnApkError::new(
                ErrorId::BuildRecordMissing,
                ErrorCategory::Artifact,
                format!("build record {build_id} is invalid"),
            )
            .caused_by(error)
        })?;
        if record.build_id != build_id {
            return Err(RnApkError::new(
                ErrorId::BuildRecordMissing,
                ErrorCategory::Artifact,
                "build index filename and record ID differ",
            ));
        }
        validate_record(&record, false)?;
        Ok(record)
    }
}

fn validate_record(record: &BuildRecord, require_outputs: bool) -> Result<()> {
    validate_build_id(&record.build_id)?;
    if record.schema != "rn-apk.build-record/v1"
        || record.created_at_unix == 0
        || !valid_digest(&record.plan_digest)
        || !valid_digest(&record.apk_sha256)
        || !record.output_directory.is_absolute()
        || !record.apk.is_absolute()
        || !record.build_report.is_absolute()
        || !record.provenance.is_absolute()
        || !record.apk.starts_with(&record.output_directory)
        || !record.build_report.starts_with(&record.output_directory)
        || !record.provenance.starts_with(&record.output_directory)
    {
        return Err(RnApkError::new(
            ErrorId::BuildRecordMissing,
            ErrorCategory::Artifact,
            "build record is malformed",
        ));
    }
    if require_outputs
        && (!record.output_directory.is_dir()
            || !record.apk.is_file()
            || !record.build_report.is_file()
            || !record.provenance.is_file())
    {
        return Err(RnApkError::new(
            ErrorId::BuildRecordMissing,
            ErrorCategory::Artifact,
            "build record refers to incomplete published output",
        ));
    }
    Ok(())
}

fn validate_build_id(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 160
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Err(RnApkError::new(
            ErrorId::BuildRecordMissing,
            ErrorCategory::Artifact,
            "build ID is invalid",
        ))
    } else {
        Ok(())
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rn_apk_core::fault::ScriptedFault;

    fn fixture(root: &Path) -> BuildRecord {
        let output = root.join("published");
        fs::create_dir(&output).unwrap();
        let apk = output.join("app.apk");
        let report = output.join("build-report.json");
        let provenance = output.join("provenance.json");
        fs::write(&apk, b"apk").unwrap();
        fs::write(&report, b"{}").unwrap();
        fs::write(&provenance, b"{}").unwrap();
        BuildRecord {
            schema: "rn-apk.build-record/v1".into(),
            build_id: "b-test-1".into(),
            created_at_unix: 1,
            engine: Engine::Compat,
            plan_digest: "a".repeat(64),
            output_directory: output,
            apk,
            apk_sha256: "b".repeat(64),
            build_report: report,
            provenance,
        }
    }

    #[test]
    fn record_is_atomic_and_loadable() {
        let temp = tempfile::tempdir().unwrap();
        let index = BuildIndex::open(temp.path().join("data")).unwrap();
        let record = fixture(temp.path());
        let fault = ScriptedFault::once([FaultPoint::IndexBeforeRename]);
        assert_eq!(
            index.record_with_faults(&record, &fault).unwrap_err().id,
            ErrorId::FaultInjected
        );
        assert_eq!(
            index.load(&record.build_id).unwrap_err().id,
            ErrorId::BuildRecordMissing
        );
        index.record(&record).unwrap();
        assert_eq!(index.load(&record.build_id).unwrap(), record);
    }
}
