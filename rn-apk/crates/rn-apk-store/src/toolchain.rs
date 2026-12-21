use crate::archive::ExtractionLimits;
use crate::catalog::{Catalog, LayerKind, LayerManifest};
use crate::download::Downloader;
use crate::store::{ContentStore, InstalledObject};
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::{ExecutablePath, safe_join, validate_relative};
use rn_apk_core::process::{CancellationToken, CommandSpec, ProcessRunner};
use rn_apk_core::sandbox::{SandboxNetwork, SandboxPhase, StrictSandbox};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolRequirement {
    pub kind: LayerKind,
    pub version: String,
    pub platform: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LicenseReceipt {
    pub schema: String,
    pub license_id: String,
    pub text_sha256: String,
    pub accepted_at_unix: u64,
}

#[derive(Debug, Clone)]
pub struct LicenseReceiptStore {
    root: PathBuf,
    android_sdk_root: PathBuf,
}

impl LicenseReceiptStore {
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self> {
        let data_root = data_root.as_ref();
        let root = data_root.join("licenses");
        fs::create_dir_all(&root)
            .map_err(|error| RnApkError::io("cannot create license receipt directory", error))?;
        Ok(Self {
            root,
            android_sdk_root: data_root.join("android-sdk-licenses"),
        })
    }

    pub fn import_android_sdk_licenses(&self, source: impl AsRef<Path>) -> Result<usize> {
        let source = source.as_ref();
        let metadata = fs::symlink_metadata(source).map_err(|error| {
            RnApkError::new(
                ErrorId::LicenseNotAccepted,
                ErrorCategory::Toolchain,
                format!(
                    "cannot inspect Android SDK license directory {}",
                    source.display()
                ),
            )
            .caused_by(error)
        })?;
        if !metadata.file_type().is_dir() {
            return Err(RnApkError::new(
                ErrorId::LicenseNotAccepted,
                ErrorCategory::Toolchain,
                "Android SDK license source must be a real directory",
            ));
        }
        fs::create_dir_all(&self.android_sdk_root)
            .map_err(|error| RnApkError::io("cannot create Android SDK license store", error))?;
        let mut imported = 0_usize;
        for entry in fs::read_dir(source)
            .map_err(|error| RnApkError::io("cannot read Android SDK license directory", error))?
        {
            let entry = entry.map_err(|error| {
                RnApkError::io("cannot inspect Android SDK license entry", error)
            })?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(|error| {
                RnApkError::io("cannot inspect Android SDK license entry", error)
            })?;
            if !metadata.file_type().is_file() {
                return Err(RnApkError::new(
                    ErrorId::LicenseNotAccepted,
                    ErrorCategory::Toolchain,
                    "Android SDK license directory may contain only regular files",
                ));
            }
            let name = entry.file_name();
            let name = name.to_str().ok_or_else(|| {
                RnApkError::new(
                    ErrorId::LicenseNotAccepted,
                    ErrorCategory::Toolchain,
                    "Android SDK license filename is not UTF-8",
                )
            })?;
            validate_android_license_name(name)?;
            let bytes = fs::read(entry.path())
                .map_err(|error| RnApkError::io("cannot read Android SDK license file", error))?;
            validate_android_license_bytes(name, &bytes)?;
            atomic_private_bytes(&self.android_sdk_root.join(name), &bytes)?;
            imported += 1;
        }
        if imported == 0 {
            return Err(RnApkError::new(
                ErrorId::LicenseNotAccepted,
                ErrorCategory::Toolchain,
                "Android SDK license directory contains no license files",
            ));
        }
        File::open(&self.android_sdk_root)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| RnApkError::io("cannot sync Android SDK license store", error))?;
        Ok(imported)
    }

    pub fn android_sdk_licenses_dir(&self) -> Result<Option<PathBuf>> {
        match fs::symlink_metadata(&self.android_sdk_root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(RnApkError::io(
                    "cannot inspect Android SDK license store",
                    error,
                ));
            }
            Ok(metadata) if !metadata.file_type().is_dir() => {
                return Err(RnApkError::new(
                    ErrorId::LicenseNotAccepted,
                    ErrorCategory::Toolchain,
                    "Android SDK license store is not a real directory",
                ));
            }
            Ok(_) => {}
        }
        let mut count = 0_usize;
        for entry in fs::read_dir(&self.android_sdk_root)
            .map_err(|error| RnApkError::io("cannot read Android SDK license store", error))?
        {
            let entry = entry.map_err(|error| {
                RnApkError::io("cannot inspect Android SDK license entry", error)
            })?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(|error| {
                RnApkError::io("cannot inspect Android SDK license entry", error)
            })?;
            if !metadata.file_type().is_file() {
                return Err(RnApkError::new(
                    ErrorId::LicenseNotAccepted,
                    ErrorCategory::Toolchain,
                    "Android SDK license store may contain only regular files",
                ));
            }
            let name = entry.file_name();
            let name = name.to_str().ok_or_else(|| {
                RnApkError::new(
                    ErrorId::LicenseNotAccepted,
                    ErrorCategory::Toolchain,
                    "Android SDK license filename is not UTF-8",
                )
            })?;
            validate_android_license_name(name)?;
            let bytes = fs::read(entry.path())
                .map_err(|error| RnApkError::io("cannot read Android SDK license file", error))?;
            validate_android_license_bytes(name, &bytes)?;
            count += 1;
        }
        if count == 0 {
            return Ok(None);
        }
        Ok(Some(self.android_sdk_root.canonicalize().map_err(
            |error| RnApkError::io("cannot resolve Android SDK license store", error),
        )?))
    }

    pub fn accept(&self, license_id: &str, text_sha256: &str) -> Result<PathBuf> {
        validate_identifier(license_id)?;
        validate_digest(text_sha256)?;
        let receipt = LicenseReceipt {
            schema: "rn-apk.license-receipt/v1".into(),
            license_id: license_id.into(),
            text_sha256: text_sha256.to_ascii_lowercase(),
            accepted_at_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        };
        let path = self.root.join(format!("{license_id}.json"));
        atomic_private_json(&path, &receipt)?;
        Ok(path)
    }

    pub fn require(&self, license_id: &str, text_sha256: &str) -> Result<()> {
        self.export(license_id, text_sha256).map(|_| ())
    }

    pub fn export(&self, license_id: &str, text_sha256: &str) -> Result<LicenseReceipt> {
        validate_identifier(license_id)?;
        let path = self.root.join(format!("{license_id}.json"));
        let receipt: LicenseReceipt = serde_json::from_slice(&fs::read(&path).map_err(|_| {
            RnApkError::new(
                ErrorId::LicenseNotAccepted,
                ErrorCategory::Toolchain,
                format!("license {license_id} has not been accepted"),
            )
            .hint(format!(
                "run `rn-apk capsule license accept {license_id} --digest {text_sha256}`"
            ))
        })?)
        .map_err(|error| {
            RnApkError::new(
                ErrorId::LicenseNotAccepted,
                ErrorCategory::Toolchain,
                format!("license receipt for {license_id} is invalid"),
            )
            .caused_by(error)
        })?;
        if receipt.schema != "rn-apk.license-receipt/v1"
            || receipt.license_id != license_id
            || receipt.text_sha256 != text_sha256.to_ascii_lowercase()
        {
            return Err(RnApkError::new(
                ErrorId::LicenseNotAccepted,
                ErrorCategory::Toolchain,
                format!("license {license_id} changed or its receipt is stale"),
            ));
        }
        Ok(receipt)
    }

    pub fn import_verified(&self, receipt: &LicenseReceipt) -> Result<PathBuf> {
        validate_identifier(&receipt.license_id)?;
        validate_digest(&receipt.text_sha256)?;
        if receipt.schema != "rn-apk.license-receipt/v1" || receipt.accepted_at_unix == 0 {
            return Err(RnApkError::new(
                ErrorId::OfflineKitInvalid,
                ErrorCategory::Toolchain,
                "offline kit contains an invalid license receipt",
            ));
        }
        let path = self.root.join(format!("{}.json", receipt.license_id));
        if path.exists() {
            let existing: LicenseReceipt =
                serde_json::from_slice(&fs::read(&path).map_err(|error| {
                    RnApkError::io("cannot read existing license receipt", error)
                })?)
                .map_err(|error| {
                    RnApkError::new(
                        ErrorId::LicenseNotAccepted,
                        ErrorCategory::Toolchain,
                        "existing license receipt is invalid",
                    )
                    .caused_by(error)
                })?;
            if existing.license_id != receipt.license_id
                || existing.text_sha256 != receipt.text_sha256
            {
                return Err(RnApkError::new(
                    ErrorId::LicenseNotAccepted,
                    ErrorCategory::Toolchain,
                    "offline kit receipt conflicts with local license state",
                ));
            }
            return Ok(path);
        }
        atomic_private_json(&path, receipt)?;
        Ok(path)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedLayer {
    pub id: String,
    pub digest: String,
    pub payload: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedToolchain {
    pub layers: Vec<ResolvedLayer>,
    pub view: PathBuf,
}

#[derive(Debug, Clone)]
pub struct SyntheticSdkView {
    pub root: PathBuf,
    pub android_jar: PathBuf,
    pub aapt2: ExecutablePath,
    pub zipalign: ExecutablePath,
    pub apksigner: ExecutablePath,
}

impl SyntheticSdkView {
    pub fn inspect(view_root: &Path, compile_sdk: u32, build_tools: &str) -> Result<Self> {
        let root = view_root.join("android-sdk");
        let android_jar = root
            .join("platforms")
            .join(format!("android-{compile_sdk}"))
            .join("android.jar");
        let build_tools_root = root.join("build-tools").join(build_tools);
        let aapt2 = build_tools_root.join("aapt2");
        let zipalign = build_tools_root.join("zipalign");
        let apksigner = build_tools_root.join("apksigner");
        if !android_jar.is_file() {
            return Err(RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                format!(
                    "synthetic SDK lacks platform android-{compile_sdk} or build-tools {build_tools}"
                ),
            ));
        }
        for metadata in [
            root.join("platforms")
                .join(format!("android-{compile_sdk}/source.properties")),
            build_tools_root.join("source.properties"),
        ] {
            if !metadata.is_file() {
                return Err(RnApkError::new(
                    ErrorId::SyntheticViewInvalid,
                    ErrorCategory::Toolchain,
                    format!(
                        "synthetic SDK is missing upstream metadata {}",
                        metadata.display()
                    ),
                ));
            }
        }
        Ok(Self {
            root,
            android_jar,
            aapt2: ExecutablePath::new(aapt2)?,
            zipalign: ExecutablePath::new(zipalign)?,
            apksigner: ExecutablePath::new(apksigner)?,
        })
    }
}

pub struct ToolchainResolver<'a> {
    pub catalog: &'a Catalog,
    pub store: &'a ContentStore,
    pub downloader: &'a Downloader,
    pub licenses: &'a LicenseReceiptStore,
    pub runner: ProcessRunner,
    pub strict_smoke: bool,
    pub extraction_limits: ExtractionLimits,
}

impl<'a> ToolchainResolver<'a> {
    pub fn bind_requirements(&self, requirements: &mut [ToolRequirement]) -> Result<()> {
        for requirement in requirements {
            let layer = self.catalog.resolve(
                requirement.kind.clone(),
                &requirement.version,
                &requirement.platform,
            )?;
            requirement.layer_id = Some(layer.id.clone());
        }
        Ok(())
    }

    pub fn resolve(
        &self,
        layer_ids: &[String],
        view_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<ResolvedToolchain> {
        self.catalog.validate()?;
        validate_identifier(view_id)?;
        let ordered = dependency_order(self.catalog, layer_ids)?;
        for id in &ordered {
            let layer = self.catalog.layer(id).ok_or_else(|| {
                RnApkError::new(
                    ErrorId::CatalogLayerMissing,
                    ErrorCategory::Toolchain,
                    format!("catalog has no layer {id}"),
                )
            })?;
            if let Some(license) = &layer.license
                && license.acceptance_required
            {
                self.licenses.require(&license.id, &license.text_sha256)?;
            }
        }
        let expected_digests: Vec<_> = ordered
            .iter()
            .filter_map(|id| self.catalog.layer(id))
            .map(|layer| layer.archive.sha256.clone())
            .collect();
        let lease_name = format!(
            "resolve-{}-{}",
            &view_id[..view_id.len().min(32)],
            std::process::id()
        );
        let _lease = self.store.lease(&lease_name, &expected_digests)?;
        let mut resolved = Vec::with_capacity(ordered.len());
        let mut objects = BTreeMap::new();
        for id in ordered {
            if cancellation.is_cancelled() {
                return Err(RnApkError::new(
                    ErrorId::Cancelled,
                    ErrorCategory::Cancelled,
                    "toolchain resolution was cancelled",
                ));
            }
            let layer = self.catalog.layer(&id).ok_or_else(|| {
                RnApkError::new(
                    ErrorId::CatalogLayerMissing,
                    ErrorCategory::Toolchain,
                    format!("catalog has no layer {id}"),
                )
            })?;
            let object = match self.store.installed_for_layer(layer) {
                Ok(Some(object)) => object,
                Ok(None)
                | Err(RnApkError {
                    id: ErrorId::ObjectCorrupt,
                    ..
                })
                | Err(RnApkError {
                    id: ErrorId::DigestMismatch,
                    ..
                }) => {
                    let archive = self
                        .downloader
                        .fetch(&layer.archive, &self.store.downloads_dir())?;
                    self.store
                        .install_archive(layer, &archive, &self.extraction_limits)?
                }
                Err(error) => return Err(error),
            };
            self.smoke(layer, &object, cancellation)?;
            objects.insert(layer.id.clone(), object.clone());
            resolved.push(ResolvedLayer {
                id: layer.id.clone(),
                digest: object.digest.clone(),
                payload: object.payload,
            });
        }
        let android_sdk_licenses = self.licenses.android_sdk_licenses_dir()?;
        let view = materialize_view(
            self.store,
            self.catalog,
            &objects,
            view_id,
            android_sdk_licenses.as_deref(),
        )?;
        let digests: Vec<_> = resolved.iter().map(|layer| layer.digest.clone()).collect();
        self.store.write_ref(view_id, &digests)?;
        Ok(ResolvedToolchain {
            layers: resolved,
            view,
        })
    }

    fn smoke(
        &self,
        layer: &LayerManifest,
        object: &InstalledObject,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let Some(smoke) = &layer.smoke else {
            return Ok(());
        };
        let program = safe_join(&object.payload, Path::new(&smoke.program))?;
        let executable = ExecutablePath::new(program)?;
        let home = tempfile::tempdir_in(self.store.root().join("work"))
            .map_err(|error| RnApkError::io("cannot create tool smoke workspace", error))?;
        let spec = CommandSpec::new(executable, home.path(), "tool-smoke")
            .args(smoke.args.clone())
            .env("HOME", home.path().as_os_str())
            .env("LC_ALL", "C")
            .timeout(Duration::from_secs(30));
        let runner = if self.strict_smoke {
            ProcessRunner::default().strict(StrictSandbox::new(
                SandboxPhase::ToolSmoke,
                SandboxNetwork::Deny,
                [object.payload.clone()],
                [home.path().to_path_buf()],
                home.path().to_path_buf(),
            )?)
        } else {
            self.runner.clone()
        };
        let output = runner.run_checked(
            &spec,
            cancellation,
            ErrorCategory::Toolchain,
            ErrorId::ToolSmokeFailed,
        )?;
        if smoke
            .expected_stdout_contains
            .as_ref()
            .is_some_and(|needle| !output.stdout.text.contains(needle))
        {
            return Err(RnApkError::new(
                ErrorId::ToolSmokeFailed,
                ErrorCategory::Toolchain,
                format!(
                    "smoke output for {} did not contain the signed expectation",
                    layer.id
                ),
            ));
        }
        Ok(())
    }
}

fn resolve_expose_source(payload: &Path, from: &str) -> Result<PathBuf> {
    if from == "." {
        payload.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "cannot resolve root toolchain exposure",
            )
            .caused_by(error)
        })
    } else {
        safe_join(payload, Path::new(from))
    }
}

pub fn materialize_view(
    store: &ContentStore,
    catalog: &Catalog,
    objects: &BTreeMap<String, InstalledObject>,
    view_id: &str,
    android_sdk_licenses: Option<&Path>,
) -> Result<PathBuf> {
    validate_identifier(view_id)?;
    let _view_lock = store.lock_view(view_id)?;
    let destination = store.views_dir().join(view_id);
    if fs::symlink_metadata(&destination).is_ok() {
        match verify_view(&destination, catalog, objects, android_sdk_licenses) {
            Ok(()) => return Ok(destination),
            Err(error) if error.id == ErrorId::SyntheticViewInvalid => {
                remove_stale_view(&destination)?;
            }
            Err(error) => return Err(error),
        }
    }
    let temporary = tempfile::Builder::new()
        .prefix(".view-")
        .tempdir_in(store.views_dir())
        .map_err(|error| RnApkError::io("cannot create synthetic view staging directory", error))?;
    let mut destinations = BTreeSet::new();
    for (layer_id, object) in objects {
        let layer = catalog.layer(layer_id).ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogLayerMissing,
                ErrorCategory::Toolchain,
                format!("catalog lost layer {layer_id} while materializing view"),
            )
        })?;
        for expose in &layer.expose {
            let from = resolve_expose_source(&object.payload, &expose.from)?;
            if fs::symlink_metadata(&from).is_err() {
                return Err(RnApkError::new(
                    ErrorId::SyntheticViewInvalid,
                    ErrorCategory::Toolchain,
                    format!("layer {layer_id} exposure {} is missing", expose.from),
                ));
            }
            validate_relative(Path::new(&expose.to))?;
            if !destinations.insert(expose.to.clone()) {
                return Err(RnApkError::new(
                    ErrorId::SyntheticViewInvalid,
                    ErrorCategory::Toolchain,
                    format!("multiple layers expose {}", expose.to),
                ));
            }
            let to = temporary.path().join(&expose.to);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    RnApkError::io("cannot create synthetic view directory", error)
                })?;
            }
            if is_android_sdk_exposure(Path::new(&expose.to)) {
                materialize_sdk_facade(&from, &to)?;
            } else {
                symlink(&from, &to).map_err(|error| {
                    RnApkError::io("cannot link synthetic toolchain view", error)
                })?;
            }
        }
    }
    if let Some(licenses) = android_sdk_licenses {
        let to = "android-sdk/licenses".to_string();
        if !destinations.insert(to.clone()) {
            return Err(RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "Android SDK license overlay collides with a catalog exposure",
            ));
        }
        let destination = temporary.path().join(&to);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                RnApkError::io("cannot create Android SDK license overlay parent", error)
            })?;
        }
        symlink(licenses, &destination)
            .map_err(|error| RnApkError::io("cannot link Android SDK licenses", error))?;
    }
    let view_record =
        serde_json::to_vec_pretty(&objects.keys().collect::<Vec<_>>()).map_err(|error| {
            RnApkError::new(
                ErrorId::Serialization,
                ErrorCategory::Internal,
                "cannot serialize synthetic view record",
            )
            .caused_by(error)
        })?;
    fs::write(temporary.path().join("view.json"), view_record)
        .map_err(|error| RnApkError::io("cannot write synthetic view record", error))?;
    let temporary_path = temporary.keep();
    match fs::rename(&temporary_path, &destination) {
        Ok(()) => {}
        Err(_error) if destination.exists() => {
            let _ = fs::remove_dir_all(&temporary_path);
            verify_view(&destination, catalog, objects, android_sdk_licenses)?;
        }
        Err(error) => {
            return Err(RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "cannot atomically publish synthetic toolchain view",
            )
            .caused_by(error));
        }
    }
    Ok(destination)
}

fn is_android_sdk_exposure(path: &Path) -> bool {
    path.starts_with("android-sdk")
}

fn materialize_sdk_facade(source: &Path, destination: &Path) -> Result<()> {
    let source_metadata = fs::symlink_metadata(source)
        .map_err(|error| RnApkError::io("cannot inspect Android SDK exposure", error))?;
    if !source_metadata.file_type().is_dir() {
        return Err(RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "Android SDK exposure must resolve to a real directory",
        ));
    }
    fs::create_dir_all(destination)
        .map_err(|error| RnApkError::io("cannot create Android SDK facade", error))?;
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .min_depth(1)
    {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "cannot inspect Android SDK exposure",
            )
            .caused_by(error)
        })?;
        let relative = entry.path().strip_prefix(source).map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "Android SDK exposure walk escaped its source",
            )
        })?;
        let output = destination.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir(&output)
                .map_err(|error| RnApkError::io("cannot create Android SDK facade", error))?;
        } else {
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    RnApkError::io("cannot create Android SDK facade parent", error)
                })?;
            }
            let target = if entry.file_type().is_symlink() {
                fs::read_link(entry.path()).map_err(|error| {
                    RnApkError::io("cannot read Android SDK exposure symlink", error)
                })?
            } else if entry.file_type().is_file() {
                entry.path().canonicalize().map_err(|error| {
                    RnApkError::io("cannot resolve Android SDK exposure file", error)
                })?
            } else {
                return Err(RnApkError::new(
                    ErrorId::SyntheticViewInvalid,
                    ErrorCategory::Toolchain,
                    format!(
                        "Android SDK exposure contains unsupported entry {}",
                        relative.display()
                    ),
                ));
            };
            symlink(target, &output)
                .map_err(|error| RnApkError::io("cannot link Android SDK facade", error))?;
        }
    }
    Ok(())
}

fn remove_stale_view(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| RnApkError::io("cannot inspect stale synthetic view", error))?;
    if !metadata.file_type().is_dir() {
        return Err(RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "stale synthetic view root is not a real directory",
        ));
    }
    fs::remove_dir_all(path)
        .map_err(|error| RnApkError::io("cannot remove stale synthetic view", error))
}

#[derive(Debug)]
enum ExpectedViewEntry {
    Directory,
    Symlink(PathBuf),
}

fn verify_view(
    path: &Path,
    catalog: &Catalog,
    objects: &BTreeMap<String, InstalledObject>,
    android_sdk_licenses: Option<&Path>,
) -> Result<()> {
    let root_metadata = fs::symlink_metadata(path)
        .map_err(|error| RnApkError::io("cannot inspect synthetic view root", error))?;
    if !root_metadata.file_type().is_dir() {
        return Err(RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "synthetic view root is not a real directory",
        ));
    }
    let record_path = path.join("view.json");
    let record_metadata = fs::symlink_metadata(&record_path).map_err(|error| {
        RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "existing synthetic view has no record",
        )
        .caused_by(error)
    })?;
    if !record_metadata.file_type().is_file() {
        return Err(RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "synthetic view record is not a regular file",
        ));
    }
    let ids: Vec<String> = serde_json::from_slice(&fs::read(&record_path).map_err(|error| {
        RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "existing synthetic view has no record",
        )
        .caused_by(error)
    })?)
    .map_err(|error| {
        RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "existing synthetic view record is invalid",
        )
        .caused_by(error)
    })?;
    if ids != objects.keys().cloned().collect::<Vec<_>>() {
        return Err(RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "synthetic view id collision has a different layer set",
        ));
    }
    let mut expected = BTreeMap::new();
    for (layer_id, object) in objects {
        let layer = catalog.layer(layer_id).ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogLayerMissing,
                ErrorCategory::Toolchain,
                format!("catalog has no layer {layer_id}"),
            )
        })?;
        for expose in &layer.expose {
            let destination = PathBuf::from(&expose.to);
            let source = resolve_expose_source(&object.payload, &expose.from)?;
            insert_expected_parents(&mut expected, &destination)?;
            if is_android_sdk_exposure(&destination) {
                inventory_sdk_facade(&source, &destination, &mut expected)?;
            } else if expected
                .insert(destination, ExpectedViewEntry::Symlink(source))
                .is_some()
            {
                return Err(view_collision());
            }
        }
    }
    if let Some(licenses) = android_sdk_licenses {
        let destination = PathBuf::from("android-sdk/licenses");
        insert_expected_parents(&mut expected, &destination)?;
        if expected
            .insert(
                destination,
                ExpectedViewEntry::Symlink(licenses.to_path_buf()),
            )
            .is_some()
        {
            return Err(RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "Android SDK license overlay collides with a catalog exposure",
            ));
        }
    }
    for entry in walkdir::WalkDir::new(path).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "cannot inspect synthetic view",
            )
            .caused_by(error)
        })?;
        let relative = entry.path().strip_prefix(path).map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "synthetic view walk escaped its root",
            )
        })?;
        if relative == Path::new("view.json") {
            continue;
        }
        let declared = expected.remove(relative).ok_or_else(|| {
            RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                format!(
                    "synthetic view contains undeclared path {}",
                    relative.display()
                ),
            )
        })?;
        let matches = match declared {
            ExpectedViewEntry::Directory => entry.file_type().is_dir(),
            ExpectedViewEntry::Symlink(target) => {
                entry.file_type().is_symlink()
                    && fs::read_link(entry.path())
                        .map(|actual| actual == target)
                        .unwrap_or(false)
            }
        };
        if !matches {
            return Err(RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                format!(
                    "synthetic view exposure {} was modified",
                    relative.display()
                ),
            ));
        }
    }
    if !expected.is_empty() {
        return Err(RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "synthetic view is missing one or more declared exposures",
        ));
    }
    Ok(())
}

fn insert_expected_parents(
    expected: &mut BTreeMap<PathBuf, ExpectedViewEntry>,
    path: &Path,
) -> Result<()> {
    let parents: Vec<_> = path
        .ancestors()
        .skip(1)
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .collect();
    for parent in parents.into_iter().rev() {
        match expected.get(&parent) {
            Some(ExpectedViewEntry::Directory) => {}
            Some(ExpectedViewEntry::Symlink(_)) => return Err(view_collision()),
            None => {
                expected.insert(parent, ExpectedViewEntry::Directory);
            }
        }
    }
    Ok(())
}

fn inventory_sdk_facade(
    source: &Path,
    destination: &Path,
    expected: &mut BTreeMap<PathBuf, ExpectedViewEntry>,
) -> Result<()> {
    if expected
        .insert(destination.to_path_buf(), ExpectedViewEntry::Directory)
        .is_some()
    {
        return Err(view_collision());
    }
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .min_depth(1)
    {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "cannot inventory Android SDK facade",
            )
            .caused_by(error)
        })?;
        let relative = entry.path().strip_prefix(source).map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "Android SDK facade inventory escaped its source",
            )
        })?;
        let output = destination.join(relative);
        let declared = if entry.file_type().is_dir() {
            ExpectedViewEntry::Directory
        } else if entry.file_type().is_symlink() {
            ExpectedViewEntry::Symlink(fs::read_link(entry.path()).map_err(|error| {
                RnApkError::io("cannot read Android SDK facade source symlink", error)
            })?)
        } else if entry.file_type().is_file() {
            ExpectedViewEntry::Symlink(entry.path().canonicalize().map_err(|error| {
                RnApkError::io("cannot resolve Android SDK facade source file", error)
            })?)
        } else {
            return Err(RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "Android SDK facade source contains a special file",
            ));
        };
        if expected.insert(output, declared).is_some() {
            return Err(view_collision());
        }
    }
    Ok(())
}

fn view_collision() -> RnApkError {
    RnApkError::new(
        ErrorId::SyntheticViewInvalid,
        ErrorCategory::Toolchain,
        "synthetic view contains colliding exposure paths",
    )
}

fn dependency_order(catalog: &Catalog, roots: &[String]) -> Result<Vec<String>> {
    fn visit(
        id: &str,
        catalog: &Catalog,
        temporary: &mut BTreeSet<String>,
        permanent: &mut BTreeSet<String>,
        output: &mut Vec<String>,
    ) -> Result<()> {
        if permanent.contains(id) {
            return Ok(());
        }
        if !temporary.insert(id.to_string()) {
            return Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("capsule dependency cycle includes {id}"),
            ));
        }
        let layer = catalog.layer(id).ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogLayerMissing,
                ErrorCategory::Toolchain,
                format!("catalog has no layer {id}"),
            )
        })?;
        for dependency in &layer.dependencies {
            visit(dependency, catalog, temporary, permanent, output)?;
        }
        temporary.remove(id);
        permanent.insert(id.to_string());
        output.push(id.to_string());
        Ok(())
    }

    let mut temporary = BTreeSet::new();
    let mut permanent = BTreeSet::new();
    let mut output = Vec::new();
    for root in roots {
        visit(root, catalog, &mut temporary, &mut permanent, &mut output)?;
    }
    Ok(output)
}

fn validate_identifier(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 120
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        Err(RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Cli,
            format!("invalid stable identifier {value}"),
        ))
    } else {
        Ok(())
    }
}

fn validate_digest(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Err(RnApkError::new(
            ErrorId::DigestMismatch,
            ErrorCategory::Toolchain,
            "license text digest must be SHA-256",
        ))
    } else {
        Ok(())
    }
}

fn validate_android_license_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(RnApkError::new(
            ErrorId::LicenseNotAccepted,
            ErrorCategory::Toolchain,
            format!("invalid Android SDK license filename {name:?}"),
        ));
    }
    Ok(())
}

fn validate_android_license_bytes(name: &str, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > 64 * 1024 {
        return Err(RnApkError::new(
            ErrorId::LicenseNotAccepted,
            ErrorCategory::Toolchain,
            format!("Android SDK license file {name} has an invalid size"),
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|error| {
        RnApkError::new(
            ErrorId::LicenseNotAccepted,
            ErrorCategory::Toolchain,
            format!("Android SDK license file {name} is not UTF-8"),
        )
        .caused_by(error)
    })?;
    let mut hashes = 0_usize;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if line.len() != 40 || !line.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(RnApkError::new(
                ErrorId::LicenseNotAccepted,
                ErrorCategory::Toolchain,
                format!("Android SDK license file {name} contains a malformed acceptance hash"),
            ));
        }
        hashes += 1;
    }
    if hashes == 0 {
        return Err(RnApkError::new(
            ErrorId::LicenseNotAccepted,
            ErrorCategory::Toolchain,
            format!("Android SDK license file {name} contains no acceptance hashes"),
        ));
    }
    Ok(())
}

fn atomic_private_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::InternalInvariant,
            ErrorCategory::Internal,
            "Android SDK license output has no parent",
        )
    })?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create Android SDK license directory", error))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create Android SDK license temp file", error))?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| RnApkError::io("cannot secure Android SDK license temp file", error))?;
    use std::io::Write as _;
    temporary
        .write_all(bytes)
        .and_then(|_| temporary.as_file().sync_all())
        .map_err(|error| RnApkError::io("cannot persist Android SDK license", error))?;
    temporary
        .persist(path)
        .map_err(|error| RnApkError::io("cannot publish Android SDK license", error.error))?;
    Ok(())
}

fn atomic_private_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::InternalInvariant,
            ErrorCategory::Internal,
            "license receipt path has no parent",
        )
    })?;
    let temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create license receipt temporary file", error))?;
    temporary
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|error| RnApkError::io("cannot protect license receipt", error))?;
    serde_json::to_writer_pretty(temporary.as_file(), value).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize license receipt",
        )
        .caused_by(error)
    })?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync license receipt", error))?;
    temporary
        .persist(path)
        .map_err(|error| RnApkError::io("cannot publish license receipt", error.error))?;
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| RnApkError::io("cannot sync license receipt directory", error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{digest_bytes, sha256_file};
    use crate::catalog::{
        ArchiveFormat, ExposePath, LayerEntryKind, LayerFile, LicenseRequirement, SmokeCommand,
    };
    use crate::download::FetchPolicy;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, Catalog, String) {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("node.tar.gz");
        let encoder = GzEncoder::new(File::create(&archive).unwrap(), Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        let body = b"#!/bin/sh\nprintf 'portable-node 1'";
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(body.len() as u64);
        header.set_cksum();
        builder
            .append_data(&mut header, "node/bin/node", &body[..])
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        let digest = sha256_file(&archive).unwrap();
        let license_digest = digest_bytes(b"license text");
        let layer = LayerManifest {
            id: "node-1-linux".into(),
            kind: LayerKind::Node,
            version: "1.0.0".into(),
            platform: "linux-x86_64".into(),
            archive: crate::catalog::ArchiveSource {
                url: url::Url::from_file_path(&archive).unwrap().to_string(),
                sha256: digest,
                size: fs::metadata(&archive).unwrap().len(),
                format: ArchiveFormat::TarGz,
                allowed_redirect_hosts: Vec::new(),
            },
            files: vec![LayerFile {
                path: "node/bin/node".into(),
                sha256: digest_bytes(body),
                mode: 0o755,
                size: body.len() as u64,
                kind: LayerEntryKind::File,
                link_target: None,
            }],
            expose: vec![ExposePath {
                from: "node".into(),
                to: "node".into(),
            }],
            entrypoints: BTreeMap::from([("node".into(), "node/bin/node".into())]),
            dependencies: Vec::new(),
            license: Some(LicenseRequirement {
                id: "node-license".into(),
                text_sha256: license_digest.clone(),
                acceptance_required: true,
            }),
            smoke: Some(SmokeCommand {
                program: "node/bin/node".into(),
                args: vec!["--version".into()],
                expected_stdout_contains: Some("portable-node 1".into()),
            }),
        };
        (
            temp,
            Catalog {
                schema: "rn-apk.catalog/v1".into(),
                sequence: 1,
                valid_until_unix: u64::MAX,
                compatibility: Vec::new(),
                gradle_wrapper_jars: BTreeMap::new(),
                host_packs: Vec::new(),
                layers: vec![layer],
            },
            license_digest,
        )
    }

    #[test]
    fn root_exposure_resolves_to_payload_root() {
        let payload = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_expose_source(payload.path(), ".").unwrap(),
            payload.path().canonicalize().unwrap()
        );
        assert!(resolve_expose_source(payload.path(), "..").is_err());
    }

    #[test]
    fn synthetic_sdk_requires_platform_metadata_and_private_build_tools() {
        let view = tempfile::tempdir().unwrap();
        let platform = view.path().join("android-sdk/platforms/android-35");
        let tools = view.path().join("android-sdk/build-tools/35.0.0");
        fs::create_dir_all(&platform).unwrap();
        fs::create_dir_all(&tools).unwrap();
        fs::write(platform.join("android.jar"), "jar").unwrap();
        fs::write(platform.join("source.properties"), "Pkg.Revision=1").unwrap();
        fs::write(tools.join("source.properties"), "Pkg.Revision=35.0.0").unwrap();
        for name in ["aapt2", "zipalign", "apksigner"] {
            let path = tools.join(name);
            fs::write(&path, "tool").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let sdk = SyntheticSdkView::inspect(view.path(), 35, "35.0.0").unwrap();
        assert_eq!(sdk.android_jar, platform.join("android.jar"));
    }

    #[test]
    fn private_tool_smoke_works_with_empty_path() {
        let (temp, catalog, license_digest) = fixture();
        let store = ContentStore::open(temp.path().join("cache/rn-apk/v1")).unwrap();
        let receipts = LicenseReceiptStore::open(temp.path().join("data")).unwrap();
        receipts.accept("node-license", &license_digest).unwrap();
        let downloader = Downloader::new(FetchPolicy {
            allow_file_urls: true,
            ..FetchPolicy::default()
        });
        let resolver = ToolchainResolver {
            catalog: &catalog,
            store: &store,
            downloader: &downloader,
            licenses: &receipts,
            runner: ProcessRunner::default(),
            strict_smoke: false,
            extraction_limits: ExtractionLimits::default(),
        };
        let resolved = resolver
            .resolve(
                &["node-1-linux".into()],
                "plan-1",
                &CancellationToken::default(),
            )
            .unwrap();
        let node = ExecutablePath::new(resolved.view.join("node/bin/node")).unwrap();
        let output = ProcessRunner::default()
            .run_checked(
                &CommandSpec::new(node, temp.path(), "private-node"),
                &CancellationToken::default(),
                ErrorCategory::Toolchain,
                ErrorId::ToolSmokeFailed,
            )
            .unwrap();
        assert_eq!(output.stdout.text, "portable-node 1");

        for entry in fs::read_dir(store.downloads_dir()).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        let offline_downloader = Downloader::new(FetchPolicy {
            offline: true,
            ..FetchPolicy::default()
        });
        let offline_resolver = ToolchainResolver {
            catalog: &catalog,
            store: &store,
            downloader: &offline_downloader,
            licenses: &receipts,
            runner: ProcessRunner::default(),
            strict_smoke: false,
            extraction_limits: ExtractionLimits::default(),
        };
        assert!(
            offline_resolver
                .resolve(
                    &["node-1-linux".into()],
                    "plan-2",
                    &CancellationToken::default()
                )
                .is_ok()
        );
    }

    #[test]
    fn imported_android_sdk_licenses_are_declared_in_the_view() {
        let (temp, catalog, license_digest) = fixture();
        let store = ContentStore::open(temp.path().join("cache/rn-apk/v1")).unwrap();
        let receipts = LicenseReceiptStore::open(temp.path().join("data")).unwrap();
        receipts.accept("node-license", &license_digest).unwrap();
        let accepted = temp.path().join("accepted-licenses");
        fs::create_dir_all(&accepted).unwrap();
        let hash = "0123456789abcdef0123456789abcdef01234567\n";
        fs::write(accepted.join("android-sdk-license"), hash).unwrap();
        assert_eq!(receipts.import_android_sdk_licenses(&accepted).unwrap(), 1);

        let downloader = Downloader::new(FetchPolicy {
            allow_file_urls: true,
            ..FetchPolicy::default()
        });
        let resolver = ToolchainResolver {
            catalog: &catalog,
            store: &store,
            downloader: &downloader,
            licenses: &receipts,
            runner: ProcessRunner::default(),
            strict_smoke: false,
            extraction_limits: ExtractionLimits::default(),
        };
        let resolved = resolver
            .resolve(
                &["node-1-linux".into()],
                "plan-licenses",
                &CancellationToken::default(),
            )
            .unwrap();
        let overlay = resolved.view.join("android-sdk/licenses");
        assert!(
            fs::symlink_metadata(&overlay)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(overlay.join("android-sdk-license")).unwrap(),
            hash
        );
    }

    #[test]
    fn android_sdk_facade_keeps_gradle_metadata_out_of_objects() {
        let temp = tempfile::tempdir().unwrap();
        let store = ContentStore::open(temp.path().join("cache/rn-apk/v1")).unwrap();
        let payload = temp.path().join("payload");
        let package = payload.join("platform");
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("android.jar"), b"jar").unwrap();
        fs::write(package.join("source.properties"), b"Pkg.Revision=1\n").unwrap();
        let layer = LayerManifest {
            id: "android-platform-35".into(),
            kind: LayerKind::AndroidPlatform,
            version: "35".into(),
            platform: "linux-x86_64".into(),
            archive: crate::catalog::ArchiveSource {
                url: "https://example.invalid/platform.zip".into(),
                sha256: "a".repeat(64),
                size: 1,
                format: ArchiveFormat::Zip,
                allowed_redirect_hosts: Vec::new(),
            },
            files: Vec::new(),
            expose: vec![ExposePath {
                from: "platform".into(),
                to: "android-sdk/platforms/android-35".into(),
            }],
            entrypoints: BTreeMap::new(),
            dependencies: Vec::new(),
            license: None,
            smoke: None,
        };
        let catalog = Catalog {
            schema: "rn-apk.catalog/v1".into(),
            sequence: 1,
            valid_until_unix: u64::MAX,
            compatibility: Vec::new(),
            gradle_wrapper_jars: BTreeMap::new(),
            host_packs: Vec::new(),
            layers: vec![layer],
        };
        let objects = BTreeMap::from([(
            "android-platform-35".into(),
            InstalledObject {
                digest: "a".repeat(64),
                layer_id: "android-platform-35".into(),
                root: temp.path().join("object"),
                payload: payload.clone(),
            },
        )]);

        let view = materialize_view(&store, &catalog, &objects, "plan-sdk", None).unwrap();
        let exposed = view.join("android-sdk/platforms/android-35");
        assert!(fs::symlink_metadata(&exposed).unwrap().file_type().is_dir());
        assert!(
            fs::symlink_metadata(exposed.join("android.jar"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        fs::write(exposed.join("package.xml"), b"gradle metadata").unwrap();
        fs::write(exposed.join(".knownPackages"), b"gradle metadata").unwrap();
        assert!(!package.join("package.xml").exists());
        assert!(!package.join(".knownPackages").exists());

        let rebuilt = materialize_view(&store, &catalog, &objects, "plan-sdk", None).unwrap();
        assert_eq!(rebuilt, view);
        assert!(!exposed.join("package.xml").exists());
        assert!(!exposed.join(".knownPackages").exists());
        assert_eq!(fs::read(package.join("android.jar")).unwrap(), b"jar");
    }

    #[test]
    fn unresolved_license_blocks_download() {
        let (temp, catalog, _) = fixture();
        let store = ContentStore::open(temp.path().join("cache/rn-apk/v1")).unwrap();
        let receipts = LicenseReceiptStore::open(temp.path().join("data")).unwrap();
        let downloader = Downloader::new(FetchPolicy {
            allow_file_urls: true,
            ..FetchPolicy::default()
        });
        let resolver = ToolchainResolver {
            catalog: &catalog,
            store: &store,
            downloader: &downloader,
            licenses: &receipts,
            runner: ProcessRunner::default(),
            strict_smoke: false,
            extraction_limits: ExtractionLimits::default(),
        };
        assert_eq!(
            resolver
                .resolve(
                    &["node-1-linux".into()],
                    "plan-1",
                    &CancellationToken::default()
                )
                .unwrap_err()
                .id,
            ErrorId::LicenseNotAccepted
        );
        assert!(store.list_objects().unwrap().is_empty());
    }
}
