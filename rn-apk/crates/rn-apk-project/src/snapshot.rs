use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::validate_relative;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct SnapshotPolicy {
    pub include_node_modules: bool,
    pub explicit_excludes: BTreeSet<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SnapshotEntryKind {
    File,
    Symlink,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotEntry {
    pub path: PathBuf,
    pub kind: SnapshotEntryKind,
    pub sha256: String,
    pub size: u64,
    pub mode: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_target: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotManifest {
    pub schema: String,
    pub source_root: PathBuf,
    pub project_relative_root: PathBuf,
    pub digest: String,
    pub entries: Vec<SnapshotEntry>,
}

#[derive(Debug, Clone)]
pub struct SourceSnapshot {
    pub root: PathBuf,
    pub project_root: PathBuf,
    pub manifest: SnapshotManifest,
}

impl SourceSnapshot {
    pub fn create(
        workspace_source_root: &Path,
        project_root: &Path,
        destination: &Path,
        policy: &SnapshotPolicy,
    ) -> Result<Self> {
        if !destination.is_absolute() {
            return Err(RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "snapshot destination must be absolute",
            ));
        }
        for excluded in &policy.explicit_excludes {
            validate_relative(excluded).map_err(|error| {
                RnApkError::new(
                    ErrorId::SnapshotFailed,
                    ErrorCategory::Project,
                    format!("invalid explicit snapshot exclusion {}", excluded.display()),
                )
                .caused_by(error)
            })?;
        }
        let source = workspace_source_root.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "cannot resolve snapshot source root",
            )
            .caused_by(error)
        })?;
        let project = project_root.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "cannot resolve project root for snapshot",
            )
            .caused_by(error)
        })?;
        let project_relative = project.strip_prefix(&source).map_err(|_| {
            RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "project root must be inside the declared workspace source root",
            )
        })?;
        if destination.exists() {
            return Err(RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                format!(
                    "snapshot destination already exists: {}",
                    destination.display()
                ),
            ));
        }
        let parent = destination.parent().ok_or_else(|| {
            RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "snapshot destination has no parent",
            )
        })?;
        fs::create_dir_all(parent)
            .map_err(|error| RnApkError::io("cannot create snapshot parent", error))?;
        let parent = parent
            .canonicalize()
            .map_err(|error| RnApkError::io("cannot resolve snapshot parent", error))?;
        if parent.starts_with(&source) {
            return Err(RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "snapshot destination cannot be inside its source workspace",
            ));
        }
        let temporary = tempfile::Builder::new()
            .prefix(".snapshot-")
            .tempdir_in(&parent)
            .map_err(|error| RnApkError::io("cannot create snapshot staging directory", error))?;
        let mut entries = Vec::new();
        let walker = walkdir::WalkDir::new(&source)
            .follow_links(false)
            .min_depth(1)
            .into_iter()
            .filter_entry(|entry| {
                entry.path().strip_prefix(&source).is_ok_and(|relative| {
                    !is_excluded(relative, entry.file_type().is_dir(), policy)
                })
            });
        for entry in walker {
            let entry = entry.map_err(|error| {
                RnApkError::new(
                    ErrorId::SnapshotFailed,
                    ErrorCategory::Project,
                    "cannot walk source tree for snapshot",
                )
                .caused_by(error)
            })?;
            let relative = entry.path().strip_prefix(&source).map_err(|_| {
                RnApkError::new(
                    ErrorId::InternalInvariant,
                    ErrorCategory::Internal,
                    "snapshot walker escaped source root",
                )
            })?;
            validate_relative(relative)?;
            let output = temporary.path().join(relative);
            let metadata = fs::symlink_metadata(entry.path())
                .map_err(|error| RnApkError::io("cannot inspect snapshot source entry", error))?;
            if metadata.file_type().is_dir() {
                fs::create_dir_all(&output)
                    .map_err(|error| RnApkError::io("cannot create snapshot directory", error))?;
                fs::set_permissions(&output, fs::Permissions::from_mode(0o755))
                    .map_err(|error| RnApkError::io("cannot set snapshot directory mode", error))?;
            } else if metadata.file_type().is_file() {
                let (sha256, size) = copy_stable_file(entry.path(), &output, &metadata)?;
                entries.push(SnapshotEntry {
                    path: relative.to_path_buf(),
                    kind: SnapshotEntryKind::File,
                    sha256,
                    size,
                    mode: metadata.permissions().mode() & 0o777,
                    link_target: None,
                });
            } else if metadata.file_type().is_symlink() {
                let target = fs::read_link(entry.path())
                    .map_err(|error| RnApkError::io("cannot read source symlink", error))?;
                validate_snapshot_link(relative, &target)?;
                if let Some(parent) = output.parent() {
                    fs::create_dir_all(parent).map_err(|error| {
                        RnApkError::io("cannot create snapshot symlink parent", error)
                    })?;
                }
                symlink(&target, &output)
                    .map_err(|error| RnApkError::io("cannot create snapshot symlink", error))?;
                let bytes = target.as_os_str().as_encoded_bytes();
                entries.push(SnapshotEntry {
                    path: relative.to_path_buf(),
                    kind: SnapshotEntryKind::Symlink,
                    sha256: hex::encode(Sha256::digest(bytes)),
                    size: bytes.len() as u64,
                    mode: 0,
                    link_target: Some(target),
                });
            } else {
                return Err(RnApkError::new(
                    ErrorId::SnapshotFailed,
                    ErrorCategory::Project,
                    format!("unsupported source entry type: {}", relative.display()),
                ));
            }
        }
        entries.sort_by(|left, right| left.path.cmp(&right.path));
        let digest = snapshot_digest(&entries);
        let manifest = SnapshotManifest {
            schema: "rn-apk.source-snapshot/v1".into(),
            source_root: source,
            project_relative_root: project_relative.to_path_buf(),
            digest,
            entries,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| {
            RnApkError::new(
                ErrorId::Serialization,
                ErrorCategory::Internal,
                "cannot serialize snapshot manifest",
            )
            .caused_by(error)
        })?;
        fs::write(
            temporary.path().join(".rn-apk-source-snapshot.json"),
            manifest_bytes,
        )
        .map_err(|error| RnApkError::io("cannot write snapshot manifest", error))?;
        let temporary_path = temporary.keep();
        if let Err(error) = fs::rename(&temporary_path, destination) {
            let _ = fs::remove_dir_all(&temporary_path);
            return Err(RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "cannot atomically publish source snapshot",
            )
            .caused_by(error));
        }
        Ok(Self {
            root: destination.to_path_buf(),
            project_root: destination.join(project_relative),
            manifest,
        })
    }

    /// Creates the explicit writable build overlay while preserving the
    /// immutable source manifest used by planning and provenance.
    pub fn writable_clone(&self, destination: &Path) -> Result<Self> {
        if !destination.is_absolute() || destination.exists() {
            return Err(RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "writable snapshot clone must be a new absolute path",
            ));
        }
        let parent = destination.parent().ok_or_else(|| {
            RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "writable snapshot clone has no parent",
            )
        })?;
        fs::create_dir_all(parent)
            .map_err(|error| RnApkError::io("cannot create writable clone parent", error))?;
        let temporary = tempfile::Builder::new()
            .prefix(".snapshot-overlay-")
            .tempdir_in(parent)
            .map_err(|error| RnApkError::io("cannot create writable clone staging", error))?;
        for entry in walkdir::WalkDir::new(&self.root)
            .follow_links(false)
            .min_depth(1)
        {
            let entry = entry.map_err(|error| {
                RnApkError::new(
                    ErrorId::SnapshotFailed,
                    ErrorCategory::Project,
                    "cannot walk immutable snapshot for writable clone",
                )
                .caused_by(error)
            })?;
            let relative = entry.path().strip_prefix(&self.root).map_err(|_| {
                RnApkError::new(
                    ErrorId::InternalInvariant,
                    ErrorCategory::Internal,
                    "writable clone walker escaped snapshot root",
                )
            })?;
            validate_relative(relative)?;
            let output = temporary.path().join(relative);
            let metadata = fs::symlink_metadata(entry.path())
                .map_err(|error| RnApkError::io("cannot inspect immutable snapshot", error))?;
            if metadata.file_type().is_dir() {
                fs::create_dir_all(&output).map_err(|error| {
                    RnApkError::io("cannot create writable clone directory", error)
                })?;
                fs::set_permissions(&output, fs::Permissions::from_mode(0o755)).map_err(
                    |error| RnApkError::io("cannot set writable clone directory mode", error),
                )?;
            } else if metadata.file_type().is_file() {
                copy_stable_file(entry.path(), &output, &metadata)?;
            } else if metadata.file_type().is_symlink() {
                let target = fs::read_link(entry.path())
                    .map_err(|error| RnApkError::io("cannot read snapshot clone symlink", error))?;
                validate_snapshot_link(relative, &target)?;
                if let Some(parent) = output.parent() {
                    fs::create_dir_all(parent).map_err(|error| {
                        RnApkError::io("cannot create writable clone symlink parent", error)
                    })?;
                }
                symlink(target, output).map_err(|error| {
                    RnApkError::io("cannot create writable clone symlink", error)
                })?;
            } else {
                return Err(RnApkError::new(
                    ErrorId::SnapshotFailed,
                    ErrorCategory::Project,
                    "immutable snapshot contains an unsupported entry type",
                ));
            }
        }
        verify_manifest_entries(temporary.path(), &self.manifest)?;
        let temporary_path = temporary.keep();
        fs::rename(&temporary_path, destination).map_err(|error| {
            let _ = fs::remove_dir_all(&temporary_path);
            RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "cannot atomically publish writable snapshot clone",
            )
            .caused_by(error)
        })?;
        Ok(Self {
            root: destination.to_path_buf(),
            project_root: destination.join(&self.manifest.project_relative_root),
            manifest: self.manifest.clone(),
        })
    }
}

fn verify_manifest_entries(root: &Path, manifest: &SnapshotManifest) -> Result<()> {
    for entry in &manifest.entries {
        let path = root.join(&entry.path);
        let metadata = fs::symlink_metadata(&path).map_err(|error| {
            RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                format!("writable clone lost {}", entry.path.display()),
            )
            .caused_by(error)
        })?;
        let digest = if metadata.file_type().is_file() {
            sha256_existing_file(&path)?
        } else if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path)
                .map_err(|error| RnApkError::io("cannot verify writable clone symlink", error))?;
            hex::encode(Sha256::digest(target.as_os_str().as_encoded_bytes()))
        } else {
            return Err(RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                "writable clone entry changed type",
            ));
        };
        if digest != entry.sha256 {
            return Err(RnApkError::new(
                ErrorId::SnapshotFailed,
                ErrorCategory::Project,
                format!("writable clone digest differs for {}", entry.path.display()),
            ));
        }
    }
    Ok(())
}

fn sha256_existing_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)
        .map_err(|error| RnApkError::io("cannot open writable clone entry", error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| RnApkError::io("cannot hash writable clone entry", error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn is_excluded(relative: &Path, is_directory: bool, policy: &SnapshotPolicy) -> bool {
    if policy
        .explicit_excludes
        .iter()
        .any(|excluded| relative == excluded || relative.starts_with(excluded))
    {
        return true;
    }
    let components: Vec<_> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .collect();
    if components.contains(&".git")
        || components
            .windows(2)
            .any(|parts| parts == ["dist", "rn-apk"])
    {
        return true;
    }
    if !policy.include_node_modules && components.contains(&"node_modules") {
        return true;
    }
    if is_directory
        && (components.contains(&".gradle")
            || components.as_slice().ends_with(&["android", "build"])
            || components.as_slice().ends_with(&["app", "build"]))
    {
        return true;
    }
    false
}

fn copy_stable_file(
    source: &Path,
    destination: &Path,
    before: &fs::Metadata,
) -> Result<(String, u64)> {
    if before.permissions().mode() & 0o7000 != 0 {
        return Err(RnApkError::new(
            ErrorId::SnapshotFailed,
            ErrorCategory::Project,
            format!(
                "source file has forbidden special mode bits: {}",
                source.display()
            ),
        ));
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| RnApkError::io("cannot create snapshot file parent", error))?;
    }
    let mut input = File::open(source)
        .map_err(|error| RnApkError::io("cannot open source file for snapshot", error))?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|error| RnApkError::io("cannot create snapshot file", error))?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|error| RnApkError::io("cannot read source file for snapshot", error))?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| RnApkError::io("cannot write snapshot file", error))?;
        hasher.update(&buffer[..read]);
        size = size.saturating_add(read as u64);
    }
    fs::set_permissions(
        destination,
        fs::Permissions::from_mode(before.permissions().mode() & 0o777),
    )
    .map_err(|error| RnApkError::io("cannot preserve snapshot file mode", error))?;
    let after = fs::metadata(source)
        .map_err(|error| RnApkError::io("cannot recheck source file after snapshot", error))?;
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || before.dev() != after.dev()
        || before.ino() != after.ino()
        || before.ctime() != after.ctime()
        || before.ctime_nsec() != after.ctime_nsec()
        || size != before.len()
    {
        return Err(RnApkError::new(
            ErrorId::SnapshotFailed,
            ErrorCategory::Project,
            format!("source changed while snapshotting: {}", source.display()),
        ));
    }
    Ok((hex::encode(hasher.finalize()), size))
}

fn validate_snapshot_link(link: &Path, target: &Path) -> Result<()> {
    if target.is_absolute() || target.as_os_str().is_empty() {
        return Err(RnApkError::new(
            ErrorId::SnapshotFailed,
            ErrorCategory::Project,
            format!(
                "source symlink is not workspace-relative: {} -> {}",
                link.display(),
                target.display()
            ),
        ));
    }
    let mut depth = link
        .parent()
        .map(|parent| parent.components().count())
        .unwrap_or(0);
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => {
                return Err(RnApkError::new(
                    ErrorId::SnapshotFailed,
                    ErrorCategory::Project,
                    format!(
                        "source symlink escapes workspace: {} -> {}",
                        link.display(),
                        target.display()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn snapshot_digest(entries: &[SnapshotEntry]) -> String {
    let mut hasher = Sha256::new();
    for entry in entries {
        let path = entry.path.as_os_str().as_encoded_bytes();
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path);
        hasher.update(entry.sha256.as_bytes());
        hasher.update(entry.mode.to_le_bytes());
    }
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_filters_build_state_but_keeps_project_inputs() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("apps/mobile/android/app/build")).unwrap();
        fs::create_dir_all(source.path().join("apps/mobile/node_modules/pkg")).unwrap();
        fs::create_dir_all(source.path().join("packages/ui")).unwrap();
        fs::write(source.path().join("apps/mobile/package.json"), "{}").unwrap();
        fs::write(
            source.path().join("apps/mobile/android/app/build/stale"),
            "x",
        )
        .unwrap();
        fs::write(
            source.path().join("apps/mobile/node_modules/pkg/index.js"),
            "x",
        )
        .unwrap();
        fs::write(source.path().join("packages/ui/index.js"), "ui").unwrap();
        let output_parent = tempfile::tempdir().unwrap();
        let output = output_parent.path().join("source");
        let snapshot = SourceSnapshot::create(
            source.path(),
            &source.path().join("apps/mobile"),
            &output,
            &SnapshotPolicy::default(),
        )
        .unwrap();
        assert!(snapshot.project_root.join("package.json").is_file());
        assert!(snapshot.root.join("packages/ui/index.js").is_file());
        assert!(!snapshot.project_root.join("node_modules").exists());
        assert!(!snapshot.project_root.join("android/app/build").exists());
    }

    #[test]
    fn symlink_cannot_escape_workspace() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir(source.path().join("app")).unwrap();
        symlink("../../secret", source.path().join("app/leak")).unwrap();
        let output_parent = tempfile::tempdir().unwrap();
        let error = SourceSnapshot::create(
            source.path(),
            &source.path().join("app"),
            &output_parent.path().join("source"),
            &SnapshotPolicy::default(),
        )
        .unwrap_err();
        assert_eq!(error.id, ErrorId::SnapshotFailed);
    }

    #[test]
    fn snapshot_destination_cannot_recurse_into_source() {
        let source = tempfile::tempdir().unwrap();
        fs::write(source.path().join("package.json"), "{}").unwrap();
        let error = SourceSnapshot::create(
            source.path(),
            source.path(),
            &source.path().join(".snapshot-output"),
            &SnapshotPolicy::default(),
        )
        .unwrap_err();
        assert_eq!(error.id, ErrorId::SnapshotFailed);
    }
}
