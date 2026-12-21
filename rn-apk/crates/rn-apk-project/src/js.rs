use crate::model::{JsPlan, PackageManagerKind};
use crate::snapshot::SourceSnapshot;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::{ExecutablePath, safe_join, validate_relative};
use rn_apk_core::process::{
    CancellationToken, CommandSpec, ProcessRunner, apply_explicit_network_proxy,
};
use rn_apk_store::archive::sha256_file;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct JsToolchain {
    pub node: ExecutablePath,
    pub node_version: String,
    pub package_manager_cli: PathBuf,
    pub package_manager_kind: PackageManagerKind,
    pub package_manager_version: String,
    pub host_platform: String,
}

impl JsToolchain {
    pub fn new(
        node: impl AsRef<Path>,
        node_version: impl Into<String>,
        package_manager_cli: impl AsRef<Path>,
        package_manager_kind: PackageManagerKind,
        package_manager_version: impl Into<String>,
        host_platform: impl Into<String>,
    ) -> Result<Self> {
        let package_manager_cli = package_manager_cli.as_ref();
        if !package_manager_cli.is_absolute() || !package_manager_cli.is_file() {
            return Err(RnApkError::new(
                ErrorId::ExecutableInvalid,
                ErrorCategory::Toolchain,
                format!(
                    "package manager CLI is not an absolute regular file: {}",
                    package_manager_cli.display()
                ),
            ));
        }
        Ok(Self {
            node: ExecutablePath::new(node)?,
            node_version: node_version.into(),
            package_manager_cli: package_manager_cli.to_path_buf(),
            package_manager_kind,
            package_manager_version: package_manager_version.into(),
            host_platform: host_platform.into(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DependencyIdentity {
    schema: String,
    lock_sha256: String,
    node_version: String,
    package_manager: PackageManagerKind,
    package_manager_version: String,
    platform: String,
    project_relative_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DependencyMarker {
    identity: DependencyIdentity,
    tree_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallOutcome {
    Installed,
    Reused,
}

#[derive(Debug, Clone, Default)]
pub struct DependencyInstaller {
    pub runner: ProcessRunner,
}

impl DependencyInstaller {
    pub fn prepare(
        &self,
        snapshot: &SourceSnapshot,
        plan: &JsPlan,
        toolchain: &JsToolchain,
        cache_root: &Path,
        offline: bool,
        cancellation: &CancellationToken,
    ) -> Result<InstallOutcome> {
        let manager = plan.package_manager.as_ref().ok_or_else(|| {
            RnApkError::new(
                ErrorId::LockfileMissing,
                ErrorCategory::Project,
                "JS dependency stage requires an exact package manager and lockfile",
            )
        })?;
        if manager.kind != toolchain.package_manager_kind {
            return Err(RnApkError::new(
                ErrorId::LockfileConflict,
                ErrorCategory::Project,
                "resolved package manager layer disagrees with DraftPlan",
            ));
        }
        if manager.version.as_deref() != Some(toolchain.package_manager_version.as_str()) {
            return Err(RnApkError::new(
                ErrorId::LockfileConflict,
                ErrorCategory::Project,
                "resolved package manager version disagrees with package.json packageManager",
            ));
        }
        let lock_relative = manager
            .lockfile
            .strip_prefix(&snapshot.manifest.source_root)
            .map_err(|_| {
                RnApkError::new(
                    ErrorId::LockfileInvalid,
                    ErrorCategory::Project,
                    "active lockfile is outside the source snapshot root",
                )
            })?;
        let lockfile = safe_join(&snapshot.root, lock_relative)?;
        if sha256_file(&lockfile)? != manager.lock_sha256 {
            return Err(RnApkError::new(
                ErrorId::LockfileInvalid,
                ErrorCategory::Project,
                "lockfile digest changed between plan and dependency install",
            ));
        }
        let node_modules = snapshot.project_root.join("node_modules");
        let expected = DependencyIdentity {
            schema: "rn-apk.dependencies/v1".into(),
            lock_sha256: manager.lock_sha256.clone(),
            node_version: toolchain.node_version.clone(),
            package_manager: manager.kind,
            package_manager_version: toolchain.package_manager_version.clone(),
            platform: toolchain.host_platform.clone(),
            project_relative_root: snapshot.manifest.project_relative_root.clone(),
        };
        fs::create_dir_all(cache_root)
            .map_err(|error| RnApkError::io("cannot create JS dependency cache", error))?;
        let cache_key = dependency_identity_digest(&expected)?;
        let cache_tree = cache_root.join("trees").join(cache_key);
        let marker_matches = dependency_tree_matches(&node_modules, &expected)?;
        match plan.install_policy {
            rn_apk_core::config::InstallPolicy::Never
            | rn_apk_core::config::InstallPolicy::Auto
                if marker_matches =>
            {
                return Ok(InstallOutcome::Reused);
            }
            _ => {}
        }
        if !matches!(
            plan.install_policy,
            rn_apk_core::config::InstallPolicy::Always
        ) && dependency_tree_matches(&cache_tree.join("node_modules"), &expected)?
        {
            remove_path_if_exists(&node_modules)?;
            restore_dependency_cache(
                &cache_tree.join("node_modules"),
                &node_modules,
                &snapshot.root,
            )?;
            if !dependency_tree_matches(&node_modules, &expected)? {
                return Err(RnApkError::new(
                    ErrorId::DependencyInstallFailed,
                    ErrorCategory::Dependencies,
                    "restored dependency cache failed its content digest",
                ));
            }
            return Ok(InstallOutcome::Reused);
        }
        if matches!(
            plan.install_policy,
            rn_apk_core::config::InstallPolicy::Never
        ) {
            return Err(RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                "install-deps=never requires a validated node_modules snapshot or warm cache",
            ));
        }
        remove_path_if_exists(&node_modules)?;
        let private_home = snapshot.root.join(".rn-apk-home");
        fs::create_dir_all(&private_home)
            .map_err(|error| RnApkError::io("cannot create private JS HOME", error))?;
        let mut args = vec![toolchain.package_manager_cli.as_os_str().to_os_string()];
        match manager.kind {
            PackageManagerKind::Npm => {
                args.extend(os_args(["ci", "--no-audit", "--no-fund"]));
                if offline {
                    args.push("--offline".into());
                }
            }
            PackageManagerKind::Pnpm => {
                args.extend(os_args(["install", "--frozen-lockfile"]));
                if offline {
                    args.push("--offline".into());
                }
            }
            PackageManagerKind::Yarn => {
                args.push("install".into());
                let modern = toolchain
                    .package_manager_version
                    .split('.')
                    .next()
                    .and_then(|part| part.parse::<u32>().ok())
                    .is_some_and(|major| major >= 2);
                args.push(
                    if modern {
                        "--immutable"
                    } else {
                        "--frozen-lockfile"
                    }
                    .into(),
                );
                if offline {
                    args.push(
                        if modern {
                            "--immutable-cache"
                        } else {
                            "--offline"
                        }
                        .into(),
                    );
                }
            }
        }
        let path = toolchain.node.as_path().parent().ok_or_else(|| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "Node executable has no parent",
            )
        })?;
        let mut spec =
            CommandSpec::new(toolchain.node.clone(), &snapshot.project_root, "install-js")
                .args(args)
                .env("HOME", &private_home)
                .env("PATH", path)
                .env("CI", "1")
                .env("NPM_CONFIG_CACHE", cache_root.join("npm"))
                .env("npm_config_cache", cache_root.join("npm"))
                .env("PNPM_HOME", cache_root.join("pnpm/home"))
                .env("COREPACK_HOME", cache_root.join("corepack"))
                .env("YARN_CACHE_FOLDER", cache_root.join("yarn"))
                .timeout(Duration::from_secs(30 * 60));
        if offline {
            spec = spec
                .env("npm_config_offline", "true")
                .env("YARN_ENABLE_NETWORK", "false");
        } else {
            spec = apply_explicit_network_proxy(spec)?;
        }
        self.runner.run_checked(
            &spec,
            cancellation,
            ErrorCategory::Dependencies,
            ErrorId::DependencyInstallFailed,
        )?;
        if !node_modules.is_dir() {
            return Err(RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                "package manager exited successfully but did not materialize node_modules",
            ));
        }
        let tree_sha256 = dependency_tree_digest(&node_modules, &expected.project_relative_root)?;
        let marker = DependencyMarker {
            identity: expected.clone(),
            tree_sha256,
        };
        write_dependency_marker(&node_modules, &marker)?;
        if !dependency_tree_matches(&node_modules, &expected)? {
            return Err(RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                "installed dependency tree failed post-install verification",
            ));
        }
        publish_dependency_cache(&node_modules, &cache_tree, &expected, &snapshot.root)?;
        Ok(InstallOutcome::Installed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HermesStatus {
    Disabled,
    CompatibleCompilerFound,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HermesCompatibility {
    pub enabled: bool,
    pub status: HermesStatus,
    pub react_native_version: Option<String>,
    pub hermes_version: Option<String>,
    pub compiler: Option<PathBuf>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputEntry {
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MetroResult {
    pub schema: String,
    pub bundle: OutputEntry,
    pub assets: Vec<OutputEntry>,
    pub hermes: HermesCompatibility,
}

#[derive(Debug, Clone, Default)]
pub struct MetroBundler {
    pub runner: ProcessRunner,
}

impl MetroBundler {
    pub fn bundle(
        &self,
        snapshot: &SourceSnapshot,
        plan: &JsPlan,
        toolchain: &JsToolchain,
        cancellation: &CancellationToken,
    ) -> Result<MetroResult> {
        validate_relative(&plan.entry_file)?;
        validate_relative(&plan.bundle_output)?;
        validate_relative(&plan.assets_output)?;
        let entry_file = safe_join(&snapshot.project_root, &plan.entry_file)?;
        if !entry_file.is_file() {
            return Err(RnApkError::new(
                ErrorId::MetroBundleFailed,
                ErrorCategory::JavaScript,
                format!("Metro entry file is missing: {}", plan.entry_file.display()),
            ));
        }
        let (metro_cli, metro_command) = find_metro_cli(&snapshot.project_root)?;
        let bundle = safe_join(&snapshot.project_root, &plan.bundle_output)?;
        let assets = safe_join(&snapshot.project_root, &plan.assets_output)?;
        if bundle.exists() {
            fs::remove_file(&bundle)
                .map_err(|error| RnApkError::io("cannot clear previous Metro bundle", error))?;
        }
        if assets.exists() {
            fs::remove_dir_all(&assets)
                .map_err(|error| RnApkError::io("cannot clear previous Metro assets", error))?;
        }
        if let Some(parent) = bundle.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| RnApkError::io("cannot create Metro bundle directory", error))?;
        }
        fs::create_dir_all(&assets)
            .map_err(|error| RnApkError::io("cannot create Metro assets directory", error))?;
        let private_home = snapshot.root.join(".rn-apk-home");
        let metro_cache = snapshot.root.join(".rn-apk-metro-cache");
        fs::create_dir_all(&private_home)
            .and_then(|_| fs::create_dir_all(&metro_cache))
            .map_err(|error| RnApkError::io("cannot create private Metro state", error))?;
        let node_path = toolchain.node.as_path().parent().ok_or_else(|| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "Node executable has no parent",
            )
        })?;
        let spec = CommandSpec::new(
            toolchain.node.clone(),
            &snapshot.project_root,
            "metro-bundle",
        )
        .args([
            metro_cli.as_os_str().to_os_string(),
            metro_command.into(),
            "--platform".into(),
            "android".into(),
            "--dev".into(),
            "false".into(),
            "--entry-file".into(),
            plan.entry_file.as_os_str().to_os_string(),
            "--bundle-output".into(),
            bundle.as_os_str().to_os_string(),
            "--assets-dest".into(),
            assets.as_os_str().to_os_string(),
            "--reset-cache".into(),
        ])
        .env("HOME", &private_home)
        .env("PATH", node_path)
        .env("NODE_ENV", "production")
        .env("METRO_CACHE", &metro_cache)
        .env("CI", "1")
        .timeout(Duration::from_secs(20 * 60));
        let spec = apply_explicit_network_proxy(spec)?;
        self.runner.run_checked(
            &spec,
            cancellation,
            ErrorCategory::JavaScript,
            ErrorId::MetroBundleFailed,
        )?;
        if !bundle.is_file()
            || fs::symlink_metadata(&bundle).is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(RnApkError::new(
                ErrorId::MetroBundleFailed,
                ErrorCategory::JavaScript,
                "Metro did not produce a regular bundle file",
            ));
        }
        let bundle_entry = inventory_entry(&snapshot.project_root, &bundle)?;
        let mut asset_entries = Vec::new();
        for entry in walkdir::WalkDir::new(&assets)
            .follow_links(false)
            .min_depth(1)
        {
            let entry = entry.map_err(|error| {
                RnApkError::new(
                    ErrorId::MetroBundleFailed,
                    ErrorCategory::JavaScript,
                    "cannot inspect Metro asset output",
                )
                .caused_by(error)
            })?;
            if entry.file_type().is_symlink() {
                return Err(RnApkError::new(
                    ErrorId::MetroBundleFailed,
                    ErrorCategory::JavaScript,
                    "Metro asset output contains a symlink",
                ));
            }
            if entry.file_type().is_file() {
                asset_entries.push(inventory_entry(&snapshot.project_root, entry.path())?);
            }
        }
        asset_entries.sort_by(|left, right| left.path.cmp(&right.path));
        let hermes = detect_hermes(&snapshot.project_root, plan.hermes_enabled);
        Ok(MetroResult {
            schema: "rn-apk.metro-result/v1".into(),
            bundle: bundle_entry,
            assets: asset_entries,
            hermes,
        })
    }
}

pub fn detect_hermes(project_root: &Path, enabled: Option<bool>) -> HermesCompatibility {
    if enabled == Some(false) {
        return HermesCompatibility {
            enabled: false,
            status: HermesStatus::Disabled,
            react_native_version: package_version(
                &project_root.join("node_modules/react-native/package.json"),
            ),
            hermes_version: None,
            compiler: None,
            reason: "project explicitly disables Hermes".into(),
        };
    }
    let rn_version = package_version(&project_root.join("node_modules/react-native/package.json"));
    let hermes_version = package_version(
        &project_root.join("node_modules/hermes-engine/package.json"),
    )
    .or_else(|| package_version(&project_root.join("node_modules/hermes-compiler/package.json")));
    let compiler = [
        "node_modules/react-native/sdks/hermesc/linux64-bin/hermesc",
        "node_modules/hermes-engine/linux64-bin/hermesc",
        "node_modules/hermes-compiler/hermesc/linux64-bin/hermesc",
    ]
    .into_iter()
    .map(|relative| project_root.join(relative))
    .find(|path| ExecutablePath::new(path).is_ok());
    if enabled == Some(true) && rn_version.is_some() && compiler.is_some() {
        HermesCompatibility {
            enabled: true,
            status: HermesStatus::CompatibleCompilerFound,
            react_native_version: rn_version,
            hermes_version,
            compiler,
            reason: "Hermes is enabled and a compiler shipped inside the immutable dependency snapshot was found".into(),
        }
    } else {
        HermesCompatibility {
            enabled: enabled.unwrap_or(false),
            status: HermesStatus::Unknown,
            react_native_version: rn_version,
            hermes_version,
            compiler,
            reason: if enabled.is_none() {
                "Hermes mode is unresolved; Gradle probe or override is required".into()
            } else {
                "Hermes is enabled but no compiler tied to the dependency snapshot was found".into()
            },
        }
    }
}

fn find_metro_cli(project_root: &Path) -> Result<(PathBuf, &'static str)> {
    [
        ("node_modules/expo/bin/cli", "export:embed"),
        ("node_modules/react-native/cli.js", "bundle"),
        (
            "node_modules/@react-native-community/cli/build/bin.js",
            "bundle",
        ),
        (
            "node_modules/react-native/node_modules/@react-native-community/cli/build/bin.js",
            "bundle",
        ),
    ]
    .into_iter()
    .map(|(relative, command)| (project_root.join(relative), command))
    .find(|(path, _)| path.is_file())
    .ok_or_else(|| {
        RnApkError::new(
            ErrorId::MetroCliMissing,
            ErrorCategory::JavaScript,
            "no supported React Native Metro CLI entry point exists in node_modules",
        )
    })
}

fn inventory_entry(root: &Path, path: &Path) -> Result<OutputEntry> {
    let relative = path.strip_prefix(root).map_err(|_| {
        RnApkError::new(
            ErrorId::MetroBundleFailed,
            ErrorCategory::JavaScript,
            "Metro output escaped project workspace",
        )
    })?;
    Ok(OutputEntry {
        path: relative.to_path_buf(),
        sha256: sha256_file(path)?,
        size: fs::metadata(path)
            .map_err(|error| RnApkError::io("cannot inspect Metro output", error))?
            .len(),
    })
}

fn package_version(path: &Path) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn dependency_identity_digest(identity: &DependencyIdentity) -> Result<String> {
    let bytes = serde_json::to_vec(identity).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize dependency cache identity",
        )
        .caused_by(error)
    })?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

fn dependency_tree_matches(root: &Path, expected: &DependencyIdentity) -> Result<bool> {
    let metadata = match fs::symlink_metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(RnApkError::io("cannot inspect dependency tree", error)),
    };
    if !metadata.file_type().is_dir() {
        return Ok(false);
    }
    let marker = match read_marker(&root.join(".rn-apk-deps.json")) {
        Some(marker) if marker.identity == *expected => marker,
        _ => return Ok(false),
    };
    Ok(dependency_tree_digest(root, &expected.project_relative_root)? == marker.tree_sha256)
}

fn dependency_tree_digest(root: &Path, project_relative_root: &Path) -> Result<String> {
    let logical_root = project_relative_root.join("node_modules");
    validate_relative(&logical_root)?;
    let mut paths = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                "cannot inspect dependency tree",
            )
            .caused_by(error)
        })?;
        let relative = entry.path().strip_prefix(root).map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "dependency tree walk escaped its root",
            )
        })?;
        if relative == Path::new(".rn-apk-deps.json") {
            continue;
        }
        validate_relative(relative)?;
        paths.push(relative.to_path_buf());
    }
    paths.sort();
    let mut hasher = Sha256::new();
    for relative in paths {
        let path = root.join(&relative);
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| RnApkError::io("cannot inspect dependency entry", error))?;
        let relative_bytes = relative.as_os_str().as_encoded_bytes();
        hasher.update((relative_bytes.len() as u64).to_le_bytes());
        hasher.update(relative_bytes);
        if metadata.file_type().is_dir() {
            hasher.update(b"d");
            hasher.update((metadata.permissions().mode() & 0o777).to_le_bytes());
        } else if metadata.file_type().is_file() {
            hasher.update(b"f");
            hasher.update((metadata.permissions().mode() & 0o777).to_le_bytes());
            hasher.update(metadata.len().to_le_bytes());
            hasher.update(sha256_file(&path)?.as_bytes());
        } else if metadata.file_type().is_symlink() {
            hasher.update(b"l");
            let target = fs::read_link(&path)
                .map_err(|error| RnApkError::io("cannot read dependency symlink", error))?;
            validate_dependency_link(&logical_root.join(&relative), &target)?;
            let target_bytes = target.as_os_str().as_encoded_bytes();
            hasher.update((target_bytes.len() as u64).to_le_bytes());
            hasher.update(target_bytes);
        } else {
            return Err(RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                format!(
                    "dependency tree contains a special file: {}",
                    relative.display()
                ),
            ));
        }
    }
    Ok(hex::encode(hasher.finalize()))
}

fn write_dependency_marker(root: &Path, marker: &DependencyMarker) -> Result<()> {
    let temporary = tempfile::NamedTempFile::new_in(root)
        .map_err(|error| RnApkError::io("cannot create dependency marker", error))?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| RnApkError::io("cannot protect dependency marker", error))?;
    serde_json::to_writer_pretty(temporary.as_file(), marker).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize dependency marker",
        )
        .caused_by(error)
    })?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync dependency marker", error))?;
    temporary
        .persist(root.join(".rn-apk-deps.json"))
        .map_err(|error| RnApkError::io("cannot publish dependency marker", error.error))?;
    Ok(())
}

fn restore_dependency_cache(
    source: &Path,
    destination: &Path,
    workspace_root: &Path,
) -> Result<()> {
    let logical_root = destination.strip_prefix(workspace_root).map_err(|_| {
        RnApkError::new(
            ErrorId::DependencyInstallFailed,
            ErrorCategory::Dependencies,
            "dependency destination is outside the build snapshot",
        )
    })?;
    validate_relative(logical_root)?;
    let parent = destination.parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::InternalInvariant,
            ErrorCategory::Internal,
            "node_modules destination has no parent",
        )
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".rn-apk-deps-restore-")
        .tempdir_in(parent)
        .map_err(|error| RnApkError::io("cannot stage dependency cache restore", error))?;
    let staged_tree = staging.path().join("node_modules");
    copy_dependency_tree(source, &staged_tree, logical_root)?;
    fs::rename(&staged_tree, destination)
        .map_err(|error| RnApkError::io("cannot publish restored dependency tree", error))?;
    Ok(())
}

fn publish_dependency_cache(
    source: &Path,
    cache_tree: &Path,
    identity: &DependencyIdentity,
    workspace_root: &Path,
) -> Result<()> {
    if dependency_tree_matches(&cache_tree.join("node_modules"), identity)? {
        return Ok(());
    }
    remove_path_if_exists(cache_tree)?;
    let parent = cache_tree.parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::InternalInvariant,
            ErrorCategory::Internal,
            "dependency cache path has no parent",
        )
    })?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create dependency tree cache", error))?;
    let logical_root = source.strip_prefix(workspace_root).map_err(|_| {
        RnApkError::new(
            ErrorId::InternalInvariant,
            ErrorCategory::Internal,
            "installed dependencies are outside the build snapshot",
        )
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".rn-apk-deps-cache-")
        .tempdir_in(parent)
        .map_err(|error| RnApkError::io("cannot stage dependency tree cache", error))?;
    copy_dependency_tree(source, &staging.path().join("node_modules"), logical_root)?;
    let staging_path = staging.keep();
    match fs::rename(&staging_path, cache_tree) {
        Ok(()) => Ok(()),
        Err(_) if dependency_tree_matches(&cache_tree.join("node_modules"), identity)? => {
            let _ = fs::remove_dir_all(staging_path);
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_dir_all(staging_path);
            Err(RnApkError::io(
                "cannot publish dependency tree cache",
                error,
            ))
        }
    }
}

fn copy_dependency_tree(source: &Path, destination: &Path, logical_root: &Path) -> Result<()> {
    validate_relative(logical_root)?;
    fs::create_dir(destination)
        .map_err(|error| RnApkError::io("cannot create dependency tree copy", error))?;
    let mut paths = Vec::new();
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .min_depth(1)
    {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                "cannot walk dependency tree for copy",
            )
            .caused_by(error)
        })?;
        paths.push(
            entry
                .path()
                .strip_prefix(source)
                .map_err(|_| {
                    RnApkError::new(
                        ErrorId::InternalInvariant,
                        ErrorCategory::Internal,
                        "dependency copy walk escaped its root",
                    )
                })?
                .to_path_buf(),
        );
    }
    paths.sort();
    for relative in paths {
        validate_relative(&relative)?;
        let from = source.join(&relative);
        let to = destination.join(&relative);
        let metadata = fs::symlink_metadata(&from)
            .map_err(|error| RnApkError::io("cannot inspect dependency copy source", error))?;
        if metadata.permissions().mode() & 0o7000 != 0 {
            return Err(RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                format!(
                    "dependency entry has unsafe mode bits: {}",
                    relative.display()
                ),
            ));
        }
        if metadata.file_type().is_dir() {
            fs::create_dir_all(&to).map_err(|error| {
                RnApkError::io("cannot create dependency cache directory", error)
            })?;
            fs::set_permissions(
                &to,
                fs::Permissions::from_mode(metadata.permissions().mode() & 0o777),
            )
            .map_err(|error| RnApkError::io("cannot set dependency directory mode", error))?;
        } else if metadata.file_type().is_file() {
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    RnApkError::io("cannot create dependency file parent", error)
                })?;
            }
            fs::copy(&from, &to)
                .map_err(|error| RnApkError::io("cannot copy dependency file", error))?;
            fs::set_permissions(
                &to,
                fs::Permissions::from_mode(metadata.permissions().mode() & 0o777),
            )
            .map_err(|error| RnApkError::io("cannot set dependency file mode", error))?;
        } else if metadata.file_type().is_symlink() {
            let target = fs::read_link(&from)
                .map_err(|error| RnApkError::io("cannot read dependency symlink", error))?;
            validate_dependency_link(&logical_root.join(&relative), &target)?;
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    RnApkError::io("cannot create dependency symlink parent", error)
                })?;
            }
            symlink(target, to)
                .map_err(|error| RnApkError::io("cannot copy dependency symlink", error))?;
        } else {
            return Err(RnApkError::new(
                ErrorId::DependencyInstallFailed,
                ErrorCategory::Dependencies,
                format!(
                    "dependency tree contains a special file: {}",
                    relative.display()
                ),
            ));
        }
    }
    Ok(())
}

fn validate_dependency_link(link: &Path, target: &Path) -> Result<()> {
    if target.is_absolute() || target.as_os_str().is_empty() {
        return Err(RnApkError::new(
            ErrorId::DependencyInstallFailed,
            ErrorCategory::Dependencies,
            format!(
                "dependency symlink is unsafe: {} -> {}",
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
                    ErrorId::DependencyInstallFailed,
                    ErrorCategory::Dependencies,
                    format!(
                        "dependency symlink escapes the build snapshot: {} -> {}",
                        link.display(),
                        target.display()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn remove_path_if_exists(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => fs::remove_dir_all(path)
            .map_err(|error| RnApkError::io("cannot remove stale dependency tree", error)),
        Ok(_) => fs::remove_file(path)
            .map_err(|error| RnApkError::io("cannot remove stale dependency path", error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(RnApkError::io(
            "cannot inspect stale dependency path",
            error,
        )),
    }
}

fn read_marker(path: &Path) -> Option<DependencyMarker> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn os_args<const N: usize>(values: [&str; N]) -> impl Iterator<Item = OsString> {
    values.into_iter().map(OsString::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PackageManagerFacts;
    use crate::snapshot::{SnapshotPolicy, SourceSnapshot};
    use rn_apk_core::config::InstallPolicy;
    use rn_apk_store::archive::sha256_file;
    use std::os::unix::fs::PermissionsExt;

    fn write_executable(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn fixture(
        node_body: &str,
    ) -> (
        tempfile::TempDir,
        tempfile::TempDir,
        SourceSnapshot,
        JsToolchain,
        JsPlan,
    ) {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("node_modules/react-native")).unwrap();
        fs::create_dir_all(source.path().join("tools")).unwrap();
        fs::write(source.path().join("package.json"), r#"{"name":"fixture"}"#).unwrap();
        fs::write(source.path().join("package-lock.json"), "lock").unwrap();
        fs::write(source.path().join("index.js"), "const x = 1;").unwrap();
        fs::write(
            source.path().join("node_modules/react-native/cli.js"),
            "// cli",
        )
        .unwrap();
        fs::write(
            source.path().join("node_modules/react-native/package.json"),
            r#"{"version":"0.76.1"}"#,
        )
        .unwrap();
        fs::write(source.path().join("tools/npm-cli.js"), "// npm").unwrap();
        let node = source.path().join("tools/node");
        write_executable(&node, node_body);
        let output_parent = tempfile::tempdir().unwrap();
        let snapshot = SourceSnapshot::create(
            source.path(),
            source.path(),
            &output_parent.path().join("snapshot"),
            &SnapshotPolicy {
                include_node_modules: true,
                ..SnapshotPolicy::default()
            },
        )
        .unwrap();
        let toolchain = JsToolchain::new(
            &node,
            "22.11.0",
            source.path().join("tools/npm-cli.js"),
            PackageManagerKind::Npm,
            "10.8.0",
            "linux-x86_64",
        )
        .unwrap();
        let lock = source.path().join("package-lock.json");
        let plan = JsPlan {
            package_manager: Some(PackageManagerFacts {
                kind: PackageManagerKind::Npm,
                version: Some("10.8.0".into()),
                lockfile: lock.clone(),
                lock_sha256: sha256_file(&lock).unwrap(),
                reason: "fixture".into(),
            }),
            install_policy: InstallPolicy::Always,
            entry_file: "index.js".into(),
            bundle_output: "generated/index.android.bundle".into(),
            assets_output: "generated/res".into(),
            hermes_enabled: Some(false),
        };
        (source, output_parent, snapshot, toolchain, plan)
    }

    #[test]
    fn frozen_offline_install_writes_validated_marker_and_warm_rerun_skips_process() {
        let body = r#"
case "$1" in
  *npm-cli.js)
    /bin/mkdir -p node_modules
    /bin/printf '%s\n%s\n' "$*" "${npm_config_offline-unset}" > install-observed
    ;;
esac
"#;
        let (source, output_parent, snapshot, toolchain, mut plan) = fixture(body);
        let cache = output_parent.path().join("cache");
        let installer = DependencyInstaller::default();
        let result = installer
            .prepare(
                &snapshot,
                &plan,
                &toolchain,
                &cache,
                true,
                &CancellationToken::default(),
            )
            .unwrap();
        assert_eq!(result, InstallOutcome::Installed);
        let observed = fs::read_to_string(snapshot.project_root.join("install-observed")).unwrap();
        assert!(observed.contains("--offline"));
        assert!(observed.ends_with("true\n"));
        plan.install_policy = InstallPolicy::Auto;
        fs::write(toolchain.node.as_path(), "not executable content").unwrap();
        assert_eq!(
            installer
                .prepare(
                    &snapshot,
                    &plan,
                    &toolchain,
                    &cache,
                    true,
                    &CancellationToken::default()
                )
                .unwrap(),
            InstallOutcome::Reused
        );
        let second_snapshot = SourceSnapshot::create(
            source.path(),
            source.path(),
            &output_parent.path().join("snapshot-2"),
            &SnapshotPolicy {
                include_node_modules: true,
                ..SnapshotPolicy::default()
            },
        )
        .unwrap();
        assert_eq!(
            installer
                .prepare(
                    &second_snapshot,
                    &plan,
                    &toolchain,
                    &cache,
                    true,
                    &CancellationToken::default()
                )
                .unwrap(),
            InstallOutcome::Reused
        );
        assert!(
            second_snapshot
                .project_root
                .join("node_modules/.rn-apk-deps.json")
                .is_file()
        );
    }

    #[test]
    fn metro_inventory_matches_reference_outputs() {
        let body = r#"
case "$1" in
  *cli.js)
    shift
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --bundle-output) shift; bundle="$1" ;;
        --assets-dest) shift; assets="$1" ;;
      esac
      shift
    done
    /bin/mkdir -p "$assets/drawable-mdpi"
    /bin/printf 'bundle-reference' > "$bundle"
    /bin/printf 'asset-reference' > "$assets/drawable-mdpi/icon.png"
    ;;
esac
"#;
        let (_source, _output_parent, snapshot, toolchain, plan) = fixture(body);
        let result = MetroBundler::default()
            .bundle(&snapshot, &plan, &toolchain, &CancellationToken::default())
            .unwrap();
        assert_eq!(
            result.bundle.sha256,
            rn_apk_store::archive::digest_bytes(b"bundle-reference")
        );
        assert_eq!(result.assets.len(), 1);
        assert_eq!(
            result.assets[0].sha256,
            rn_apk_store::archive::digest_bytes(b"asset-reference")
        );
        assert_eq!(result.hermes.status, HermesStatus::Disabled);
    }

    #[test]
    fn expo_export_embed_is_preferred_over_react_native_bundle() {
        let project = tempfile::tempdir().unwrap();
        fs::create_dir_all(project.path().join("node_modules/expo/bin")).unwrap();
        fs::create_dir_all(project.path().join("node_modules/react-native")).unwrap();
        fs::write(project.path().join("node_modules/expo/bin/cli"), "expo").unwrap();
        fs::write(
            project.path().join("node_modules/react-native/cli.js"),
            "react-native",
        )
        .unwrap();
        let (cli, command) = find_metro_cli(project.path()).unwrap();
        assert_eq!(cli, project.path().join("node_modules/expo/bin/cli"));
        assert_eq!(command, "export:embed");
    }
}
