use crate::archive::{ExtractionLimits, extract_verified_shape, sha256_file, verify_inventory};
use crate::catalog::LayerManifest;
use fs2::FileExt;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::fault::{FaultInjector, FaultPoint, NoFault};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const STORE_MARKER: &str = "rn-apk.content-store/v1\n";

#[derive(Debug, Clone)]
pub struct ContentStore {
    root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledObject {
    pub digest: String,
    pub layer_id: String,
    pub root: PathBuf,
    pub payload: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GcReport {
    pub reachable: usize,
    pub removed: Vec<String>,
    pub would_remove: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ObjectReference {
    schema: String,
    objects: Vec<String>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    created_at_unix: Option<u64>,
}

pub struct StoreLease {
    path: PathBuf,
}

impl Drop for StoreLease {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl ContentStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        if !root.is_absolute() || root.parent().is_none() {
            return Err(RnApkError::new(
                ErrorId::StoreInvalid,
                ErrorCategory::Host,
                format!(
                    "content store root must be a specific absolute path: {}",
                    root.display()
                ),
            ));
        }
        if root.file_name().and_then(|value| value.to_str()) != Some("v1")
            || root
                .parent()
                .and_then(Path::file_name)
                .and_then(|value| value.to_str())
                != Some("rn-apk")
        {
            return Err(RnApkError::new(
                ErrorId::StoreInvalid,
                ErrorCategory::Host,
                "content store root must end in rn-apk/v1",
            ));
        }
        fs::create_dir_all(root)
            .map_err(|error| RnApkError::io("cannot create content store", error))?;
        let root = root
            .canonicalize()
            .map_err(|error| RnApkError::io("cannot resolve content store root", error))?;
        let marker = root.join("store.marker");
        if marker.exists() {
            let content = fs::read_to_string(&marker)
                .map_err(|error| RnApkError::io("cannot read content store marker", error))?;
            if content != STORE_MARKER {
                return Err(RnApkError::new(
                    ErrorId::StoreInvalid,
                    ErrorCategory::Host,
                    "content store marker is invalid",
                ));
            }
        } else {
            write_new(&marker, STORE_MARKER.as_bytes(), 0o600)?;
        }
        for relative in [
            "objects/sha256",
            "downloads",
            "locks",
            "leases",
            "refs/toolchains",
            "views",
            "work",
        ] {
            fs::create_dir_all(root.join(relative))
                .map_err(|error| RnApkError::io("cannot initialize content store", error))?;
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.root.join("downloads")
    }

    pub fn views_dir(&self) -> PathBuf {
        self.root.join("views")
    }

    pub fn object_dir(&self, digest: &str) -> Result<PathBuf> {
        validate_digest(digest)?;
        Ok(self
            .root
            .join("objects/sha256")
            .join(&digest[..2])
            .join(digest))
    }

    pub fn install_archive(
        &self,
        layer: &LayerManifest,
        archive_path: &Path,
        limits: &ExtractionLimits,
    ) -> Result<InstalledObject> {
        self.install_archive_with_faults(layer, archive_path, limits, &NoFault)
    }

    pub fn install_archive_with_faults(
        &self,
        layer: &LayerManifest,
        archive_path: &Path,
        limits: &ExtractionLimits,
        faults: &dyn FaultInjector,
    ) -> Result<InstalledObject> {
        let expected = layer.archive.sha256.to_ascii_lowercase();
        validate_digest(&expected)?;
        let metadata = fs::metadata(archive_path)
            .map_err(|error| RnApkError::io("cannot inspect downloaded archive", error))?;
        if metadata.len() != layer.archive.size {
            return Err(RnApkError::new(
                ErrorId::DigestMismatch,
                ErrorCategory::Toolchain,
                format!(
                    "archive size mismatch for {}: expected {}, got {}",
                    layer.id,
                    layer.archive.size,
                    metadata.len()
                ),
            ));
        }
        let actual = sha256_file(archive_path)?;
        if actual != expected {
            return Err(RnApkError::new(
                ErrorId::DigestMismatch,
                ErrorCategory::Toolchain,
                format!("archive digest mismatch for {}", layer.id),
            ));
        }

        let lock = self.lock_digest(&expected)?;
        let destination = self.object_dir(&expected)?;
        if destination.exists() {
            match self.verify_object(&expected) {
                Ok(mut object) => {
                    verify_inventory(&object.payload, &layer.files)?;
                    object.layer_id = layer.id.clone();
                    drop(lock);
                    return Ok(object);
                }
                Err(_) => {
                    let quarantine = destination.with_file_name(format!(
                        ".corrupt-{}-{}",
                        &expected[..12],
                        std::process::id()
                    ));
                    fs::rename(&destination, &quarantine).map_err(|error| {
                        RnApkError::new(
                            ErrorId::ObjectInstallFailed,
                            ErrorCategory::Toolchain,
                            format!("cannot quarantine corrupt object {expected}"),
                        )
                        .caused_by(error)
                    })?;
                    fs::remove_dir_all(quarantine).map_err(|error| {
                        RnApkError::io("cannot remove quarantined cache object", error)
                    })?;
                }
            }
        }
        let parent = destination.parent().ok_or_else(|| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "object path has no parent",
            )
        })?;
        fs::create_dir_all(parent)
            .map_err(|error| RnApkError::io("cannot create object shard", error))?;
        let staging = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(parent)
            .map_err(|error| RnApkError::io("cannot create object staging directory", error))?;
        let payload = staging.path().join("payload");
        fs::create_dir(&payload)
            .map_err(|error| RnApkError::io("cannot create object payload directory", error))?;
        extract_verified_shape(archive_path, layer.archive.format, &payload, limits)?;
        verify_inventory(&payload, &layer.files)?;
        faults.hit(FaultPoint::ExtractBeforeCommit)?;
        let manifest = serde_json::to_vec_pretty(layer).map_err(|error| {
            RnApkError::new(
                ErrorId::Serialization,
                ErrorCategory::Internal,
                "cannot serialize installed layer manifest",
            )
            .caused_by(error)
        })?;
        write_new(&staging.path().join("manifest.json"), &manifest, 0o600)?;
        write_new(
            &staging.path().join(".complete"),
            expected.as_bytes(),
            0o600,
        )?;
        sync_tree(staging.path())?;
        faults.hit(FaultPoint::ObjectBeforeRename)?;
        let staging_path = staging.keep();
        fs::rename(&staging_path, &destination).map_err(|error| {
            RnApkError::new(
                ErrorId::ObjectInstallFailed,
                ErrorCategory::Toolchain,
                format!("cannot publish object for {}", layer.id),
            )
            .caused_by(error)
        })?;
        sync_directory(parent)?;
        let object = self.verify_object(&expected)?;
        drop(lock);
        Ok(object)
    }

    pub fn verify_object(&self, digest: &str) -> Result<InstalledObject> {
        let root = self.object_dir(digest)?;
        let root_metadata = fs::symlink_metadata(&root).map_err(|error| {
            RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} is missing"),
            )
            .caused_by(error)
        })?;
        if !root_metadata.file_type().is_dir() {
            return Err(RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} root is not a real directory"),
            ));
        }
        for name in [".complete", "manifest.json"] {
            let metadata = fs::symlink_metadata(root.join(name)).map_err(|error| {
                RnApkError::new(
                    ErrorId::ObjectCorrupt,
                    ErrorCategory::Toolchain,
                    format!("object {digest} has no regular {name}"),
                )
                .caused_by(error)
            })?;
            if !metadata.file_type().is_file() {
                return Err(RnApkError::new(
                    ErrorId::ObjectCorrupt,
                    ErrorCategory::Toolchain,
                    format!("object {digest} metadata {name} is not a regular file"),
                ));
            }
        }
        let complete = fs::read_to_string(root.join(".complete")).map_err(|error| {
            RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} has no completion marker"),
            )
            .caused_by(error)
        })?;
        if complete != digest {
            return Err(RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} completion marker does not match"),
            ));
        }
        let manifest: LayerManifest = serde_json::from_slice(
            &fs::read(root.join("manifest.json"))
                .map_err(|error| RnApkError::io("cannot read object manifest", error))?,
        )
        .map_err(|error| {
            RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} manifest is invalid"),
            )
            .caused_by(error)
        })?;
        if manifest.archive.sha256.to_ascii_lowercase() != digest {
            return Err(RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} manifest addresses another archive"),
            ));
        }
        let payload = root.join("payload");
        let payload_metadata = fs::symlink_metadata(&payload).map_err(|error| {
            RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} payload is missing"),
            )
            .caused_by(error)
        })?;
        if !payload_metadata.file_type().is_dir() {
            return Err(RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("object {digest} payload is not a real directory"),
            ));
        }
        verify_inventory(&payload, &manifest.files)?;
        Ok(InstalledObject {
            digest: digest.into(),
            layer_id: manifest.id,
            root,
            payload,
        })
    }

    pub fn installed_for_layer(&self, layer: &LayerManifest) -> Result<Option<InstalledObject>> {
        let digest = layer.archive.sha256.to_ascii_lowercase();
        let root = self.object_dir(&digest)?;
        match fs::symlink_metadata(root) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(RnApkError::io("cannot inspect content store object", error)),
        }
        let mut object = self.verify_object(&digest)?;
        verify_inventory(&object.payload, &layer.files)?;
        object.layer_id = layer.id.clone();
        Ok(Some(object))
    }

    pub fn list_objects(&self) -> Result<Vec<InstalledObject>> {
        let mut objects = Vec::new();
        let base = self.root.join("objects/sha256");
        for shard in read_directories(&base)? {
            for entry in read_directories(&shard)? {
                if let Some(digest) = entry.file_name().and_then(|name| name.to_str())
                    && validate_digest(digest).is_ok()
                {
                    objects.push(self.verify_object(digest)?);
                }
            }
        }
        objects.sort_by(|left, right| left.digest.cmp(&right.digest));
        Ok(objects)
    }

    pub fn write_ref(&self, name: &str, objects: &[String]) -> Result<PathBuf> {
        validate_ref_name(name)?;
        for digest in objects {
            validate_digest(digest)?;
            self.verify_object(digest)?;
        }
        let path = self
            .root
            .join("refs/toolchains")
            .join(format!("{name}.json"));
        let reference = ObjectReference {
            schema: "rn-apk.ref/v1".into(),
            objects: objects.to_vec(),
            pid: None,
            created_at_unix: None,
        };
        atomic_json(&path, &reference)?;
        Ok(path)
    }

    pub fn lease(&self, build_id: &str, objects: &[String]) -> Result<StoreLease> {
        validate_ref_name(build_id)?;
        for digest in objects {
            validate_digest(digest)?;
        }
        let path = self.root.join("leases").join(format!("{build_id}.json"));
        atomic_json(
            &path,
            &ObjectReference {
                schema: "rn-apk.lease/v1".into(),
                objects: objects.to_vec(),
                pid: Some(std::process::id()),
                created_at_unix: Some(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs(),
                ),
            },
        )?;
        Ok(StoreLease { path })
    }

    pub fn gc(&self, dry_run: bool) -> Result<GcReport> {
        let _gc_lock = self.lock_name("gc")?;
        let reachable = self.collect_reachable()?;
        let mut removed = Vec::new();
        let mut would_remove = Vec::new();
        for digest in self.object_digests()? {
            if !reachable.contains(&digest) {
                if dry_run {
                    would_remove.push(digest);
                } else {
                    fs::remove_dir_all(self.object_dir(&digest)?).map_err(|error| {
                        RnApkError::io("cannot remove unreachable object", error)
                    })?;
                    removed.push(digest);
                }
            }
        }
        Ok(GcReport {
            reachable: reachable.len(),
            removed,
            would_remove,
        })
    }

    pub fn purge_all(&self) -> Result<()> {
        let marker = fs::read_to_string(self.root.join("store.marker")).map_err(|error| {
            RnApkError::io("cannot verify content store marker before purge", error)
        })?;
        if marker != STORE_MARKER {
            return Err(RnApkError::new(
                ErrorId::StoreInvalid,
                ErrorCategory::Host,
                "refusing to purge a directory without the rn-apk store marker",
            ));
        }
        if self.has_active_leases()? {
            return Err(RnApkError::new(
                ErrorId::StoreInvalid,
                ErrorCategory::Toolchain,
                "refusing to purge while toolchain/build leases are active",
            ));
        }
        for entry in fs::read_dir(&self.root)
            .map_err(|error| RnApkError::io("cannot enumerate content store", error))?
        {
            let path = entry
                .map_err(|error| RnApkError::io("cannot enumerate content store", error))?
                .path();
            if path.file_name().and_then(|name| name.to_str()) == Some("store.marker") {
                continue;
            }
            if path.is_dir() {
                fs::remove_dir_all(&path).map_err(|error| {
                    RnApkError::io("cannot purge content store directory", error)
                })?;
            } else {
                fs::remove_file(&path)
                    .map_err(|error| RnApkError::io("cannot purge content store file", error))?;
            }
        }
        for relative in [
            "objects/sha256",
            "downloads",
            "locks",
            "leases",
            "refs/toolchains",
            "views",
            "work",
            "project-caches",
        ] {
            fs::create_dir_all(self.root.join(relative))
                .map_err(|error| RnApkError::io("cannot reinitialize content store", error))?;
        }
        Ok(())
    }

    pub fn purge_views(&self) -> Result<usize> {
        let _lock = self.lock_name("views-purge")?;
        let root = self.views_dir();
        fs::create_dir_all(&root)
            .map_err(|error| RnApkError::io("cannot create synthetic view root", error))?;
        let mut removed = 0_usize;
        for entry in fs::read_dir(&root)
            .map_err(|error| RnApkError::io("cannot read synthetic view root", error))?
        {
            let entry =
                entry.map_err(|error| RnApkError::io("cannot inspect synthetic view", error))?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| RnApkError::io("cannot inspect synthetic view", error))?;
            if metadata.file_type().is_dir() {
                fs::remove_dir_all(&path)
                    .map_err(|error| RnApkError::io("cannot remove synthetic view", error))?;
            } else {
                fs::remove_file(&path)
                    .map_err(|error| RnApkError::io("cannot remove synthetic view entry", error))?;
            }
            removed += 1;
        }
        sync_directory(&root)?;
        Ok(removed)
    }

    pub fn purge_project_cache(&self, project_digest: &str) -> Result<bool> {
        validate_digest(project_digest)?;
        let cache_root = self.root.join("project-caches");
        fs::create_dir_all(&cache_root)
            .map_err(|error| RnApkError::io("cannot create project cache root", error))?;
        let target = cache_root.join(project_digest);
        if !target.exists() {
            return Ok(false);
        }
        let metadata = fs::symlink_metadata(&target)
            .map_err(|error| RnApkError::io("cannot inspect project cache", error))?;
        if !metadata.file_type().is_dir() {
            return Err(RnApkError::new(
                ErrorId::StoreInvalid,
                ErrorCategory::Toolchain,
                "project cache target is not a directory",
            ));
        }
        fs::remove_dir_all(&target)
            .map_err(|error| RnApkError::io("cannot remove project cache", error))?;
        sync_directory(&cache_root)?;
        Ok(true)
    }

    fn lock_digest(&self, digest: &str) -> Result<File> {
        self.lock_name(digest)
    }

    pub(crate) fn lock_view(&self, view_id: &str) -> Result<File> {
        validate_ref_name(view_id)?;
        self.lock_name(&format!("view-{view_id}"))
    }

    fn lock_name(&self, name: &str) -> Result<File> {
        let path = self.root.join("locks").join(format!("{name}.lock"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|error| RnApkError::io("cannot open content store lock", error))?;
        file.lock_exclusive()
            .map_err(|error| RnApkError::io("cannot lock content store object", error))?;
        Ok(file)
    }

    fn collect_reachable(&self) -> Result<BTreeSet<String>> {
        let mut reachable = BTreeSet::new();
        for base in [self.root.join("refs"), self.root.join("leases")] {
            for entry in walkdir::WalkDir::new(base).follow_links(false) {
                let entry = entry.map_err(|error| {
                    RnApkError::new(
                        ErrorId::StoreInvalid,
                        ErrorCategory::Toolchain,
                        "cannot walk content store references",
                    )
                    .caused_by(error)
                })?;
                if !entry.file_type().is_file()
                    || entry.path().extension().and_then(|value| value.to_str()) != Some("json")
                {
                    continue;
                }
                let reference: ObjectReference =
                    serde_json::from_slice(&fs::read(entry.path()).map_err(|error| {
                        RnApkError::io("cannot read content store reference", error)
                    })?)
                    .map_err(|error| {
                        RnApkError::new(
                            ErrorId::StoreInvalid,
                            ErrorCategory::Toolchain,
                            format!("invalid store reference {}", entry.path().display()),
                        )
                        .caused_by(error)
                    })?;
                if reference.schema == "rn-apk.lease/v1"
                    && reference.pid.is_some_and(|pid| !process_is_alive(pid))
                {
                    let _ = fs::remove_file(entry.path());
                    continue;
                }
                for digest in reference.objects {
                    validate_digest(&digest)?;
                    reachable.insert(digest);
                }
            }
        }
        Ok(reachable)
    }

    fn has_active_leases(&self) -> Result<bool> {
        for entry in fs::read_dir(self.root.join("leases"))
            .map_err(|error| RnApkError::io("cannot inspect active leases", error))?
        {
            let path = entry
                .map_err(|error| RnApkError::io("cannot inspect active lease", error))?
                .path();
            let lease: ObjectReference = match fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            {
                Some(lease) => lease,
                None => return Ok(true),
            };
            if lease.pid.is_some_and(process_is_alive) {
                return Ok(true);
            }
            fs::remove_file(path)
                .map_err(|error| RnApkError::io("cannot remove stale lease", error))?;
        }
        Ok(false)
    }

    fn object_digests(&self) -> Result<Vec<String>> {
        let mut digests = Vec::new();
        let base = self.root.join("objects/sha256");
        for shard in read_directories(&base)? {
            for entry in read_directories(&shard)? {
                if let Some(digest) = entry.file_name().and_then(|name| name.to_str())
                    && validate_digest(digest).is_ok()
                {
                    digests.push(digest.to_string());
                }
            }
        }
        digests.sort();
        Ok(digests)
    }
}

fn process_is_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // `kill(pid, 0)` checks the PID namespace directly and also works when
    // `/proc` is absent or mounted with hidepid in a build sandbox.
    // SAFETY: signal 0 performs no delivery and `pid` is a checked positive PID.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn read_directories(path: &Path) -> Result<Vec<PathBuf>> {
    let mut output = Vec::new();
    if !path.exists() {
        return Ok(output);
    }
    for entry in fs::read_dir(path)
        .map_err(|error| RnApkError::io("cannot enumerate content store", error))?
    {
        let path = entry
            .map_err(|error| RnApkError::io("cannot enumerate content store", error))?
            .path();
        if path.is_dir() {
            output.push(path);
        }
    }
    Ok(output)
}

fn validate_digest(digest: &str) -> Result<()> {
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Err(RnApkError::new(
            ErrorId::StoreInvalid,
            ErrorCategory::Toolchain,
            "object digest must be 64 hexadecimal characters",
        ))
    } else {
        Ok(())
    }
}

fn validate_ref_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 120
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Err(RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Cli,
            "reference name contains forbidden characters",
        ))
    } else {
        Ok(())
    }
}

fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(|error| RnApkError::io(format!("cannot create {}", path.display()), error))?;
    file.write_all(bytes)
        .map_err(|error| RnApkError::io(format!("cannot write {}", path.display()), error))?;
    file.sync_all()
        .map_err(|error| RnApkError::io(format!("cannot sync {}", path.display()), error))
}

fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::InternalInvariant,
            ErrorCategory::Internal,
            "atomic output path has no parent",
        )
    })?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create atomic output parent", error))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create atomic temporary file", error))?;
    serde_json::to_writer_pretty(&mut temporary, value).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize atomic JSON",
        )
        .caused_by(error)
    })?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync atomic JSON", error))?;
    temporary
        .persist(path)
        .map_err(|error| RnApkError::io("cannot publish atomic JSON", error.error))?;
    sync_directory(parent)
}

fn sync_tree(root: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(root)
        .contents_first(true)
        .follow_links(false)
    {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::ObjectInstallFailed,
                ErrorCategory::Toolchain,
                "cannot walk object for fsync",
            )
            .caused_by(error)
        })?;
        if entry.file_type().is_file() {
            File::open(entry.path())
                .and_then(|file| file.sync_all())
                .map_err(|error| RnApkError::io("cannot sync object file", error))?;
        } else if entry.file_type().is_dir() {
            sync_directory(entry.path())?;
        }
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| RnApkError::io(format!("cannot sync directory {}", path.display()), error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::digest_bytes;
    use crate::catalog::{ArchiveFormat, ArchiveSource, LayerEntryKind, LayerFile, LayerKind};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use rn_apk_core::fault::ScriptedFault;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, tempfile::NamedTempFile, LayerManifest) {
        let temp = tempfile::tempdir().unwrap();
        let archive = tempfile::NamedTempFile::new_in(temp.path()).unwrap();
        let encoder = GzEncoder::new(archive.reopen().unwrap(), Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        let body = b"#!/bin/sh\nprintf fake";
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(body.len() as u64);
        header.set_cksum();
        builder
            .append_data(&mut header, "bin/fake", &body[..])
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        let digest = sha256_file(archive.path()).unwrap();
        let size = archive.as_file().metadata().unwrap().len();
        let manifest = LayerManifest {
            id: "fake/1/linux-x86_64".into(),
            kind: LayerKind::Other,
            version: "1".into(),
            platform: "linux-x86_64".into(),
            archive: ArchiveSource {
                url: format!("file://{}", archive.path().display()),
                sha256: digest,
                size,
                format: ArchiveFormat::TarGz,
                allowed_redirect_hosts: Vec::new(),
            },
            files: vec![LayerFile {
                path: "bin/fake".into(),
                sha256: digest_bytes(body),
                mode: 0o755,
                size: body.len() as u64,
                kind: LayerEntryKind::File,
                link_target: None,
            }],
            expose: Vec::new(),
            entrypoints: std::collections::BTreeMap::new(),
            dependencies: Vec::new(),
            license: None,
            smoke: None,
        };
        (temp, archive, manifest)
    }

    #[test]
    fn object_appears_only_after_complete_verification() {
        let (temp, archive, manifest) = fixture();
        let store = ContentStore::open(temp.path().join("store/rn-apk/v1")).unwrap();
        let object = store
            .install_archive(&manifest, archive.path(), &ExtractionLimits::default())
            .unwrap();
        assert_eq!(object.digest, manifest.archive.sha256);
        assert_eq!(
            fs::metadata(object.payload.join("bin/fake"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(store.list_objects().unwrap().len(), 1);
    }

    #[test]
    fn corrupt_archive_never_creates_an_object() {
        let (temp, archive, mut manifest) = fixture();
        manifest.archive.sha256 = "0".repeat(64);
        let store = ContentStore::open(temp.path().join("store/rn-apk/v1")).unwrap();
        assert_eq!(
            store
                .install_archive(&manifest, archive.path(), &ExtractionLimits::default())
                .unwrap_err()
                .id,
            ErrorId::DigestMismatch
        );
        assert!(store.list_objects().unwrap().is_empty());
    }

    #[test]
    fn injected_extract_and_rename_failures_leave_no_object() {
        for point in [
            FaultPoint::ExtractBeforeCommit,
            FaultPoint::ObjectBeforeRename,
        ] {
            let (temp, archive, manifest) = fixture();
            let store = ContentStore::open(temp.path().join("store/rn-apk/v1")).unwrap();
            let error = store
                .install_archive_with_faults(
                    &manifest,
                    archive.path(),
                    &ExtractionLimits::default(),
                    &ScriptedFault::once([point]),
                )
                .unwrap_err();
            assert_eq!(error.id, ErrorId::FaultInjected);
            assert!(store.list_objects().unwrap().is_empty());
        }
    }

    #[test]
    fn lease_protects_object_from_gc() {
        let (temp, archive, manifest) = fixture();
        let store = ContentStore::open(temp.path().join("store/rn-apk/v1")).unwrap();
        let object = store
            .install_archive(&manifest, archive.path(), &ExtractionLimits::default())
            .unwrap();
        let lease = store
            .lease("build-1", std::slice::from_ref(&object.digest))
            .unwrap();
        assert!(store.gc(false).unwrap().removed.is_empty());
        drop(lease);
        assert_eq!(store.gc(false).unwrap().removed, vec![object.digest]);
    }

    #[test]
    fn purge_views_removes_only_derived_views() {
        let temp = tempfile::tempdir().unwrap();
        let store = ContentStore::open(temp.path().join("store/rn-apk/v1")).unwrap();
        fs::create_dir_all(store.views_dir().join("first")).unwrap();
        fs::create_dir_all(store.views_dir().join("second")).unwrap();
        fs::write(store.views_dir().join("first/view.json"), b"[]").unwrap();
        let object_root = store.root.join("objects/sha256/aa");
        fs::create_dir_all(&object_root).unwrap();
        fs::write(object_root.join("sentinel"), b"keep").unwrap();

        assert_eq!(store.purge_views().unwrap(), 2);
        assert!(store.views_dir().read_dir().unwrap().next().is_none());
        assert!(object_root.join("sentinel").is_file());
    }

    #[test]
    fn project_purge_removes_only_the_digest_scoped_cache() {
        let temp = tempfile::tempdir().unwrap();
        let store = ContentStore::open(temp.path().join("store/rn-apk/v1")).unwrap();
        let first = "1".repeat(64);
        let second = "2".repeat(64);
        fs::create_dir_all(store.root.join("project-caches").join(&first)).unwrap();
        fs::create_dir_all(store.root.join("project-caches").join(&second)).unwrap();
        fs::write(
            store
                .root
                .join("project-caches")
                .join(&first)
                .join("marker"),
            b"first",
        )
        .unwrap();
        assert!(store.purge_project_cache(&first).unwrap());
        assert!(!store.root.join("project-caches").join(&first).exists());
        assert!(store.root.join("project-caches").join(&second).is_dir());
        assert!(!store.purge_project_cache(&first).unwrap());
    }
}
