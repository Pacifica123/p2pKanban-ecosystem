use crate::launcher::direct_gradle_command;
use crate::model::{
    AndroidVariantModel, DeclaredOutputKind, GradleModel, OutputFilter, safe_relative,
};
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::{ExecutablePath, safe_join, sanitize_artifact_name};
use rn_apk_core::process::{CancellationToken, CommandSpec, ProcessRunner};
use rn_apk_store::archive::sha256_file;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;
use zip::ZipArchive;

#[derive(Debug, Clone)]
pub struct CompatBuildSpec {
    pub gradle: ExecutablePath,
    pub node: ExecutablePath,
    pub java_home: PathBuf,
    pub android_root: PathBuf,
    pub gradle_user_home: PathBuf,
    pub sdk_root: PathBuf,
    pub task: String,
    pub abis: Vec<String>,
    pub offline: bool,
    pub node_env: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AndroidBuildLog {
    pub schema: String,
    pub task: String,
    pub stdout: String,
    pub stderr: String,
    pub elapsed_millis: u64,
}

#[derive(Debug, Clone, Default)]
pub struct CompatGradle {
    pub runner: ProcessRunner,
}

impl CompatGradle {
    pub fn assemble(
        &self,
        spec: &CompatBuildSpec,
        cancellation: &CancellationToken,
    ) -> Result<AndroidBuildLog> {
        validate_task(&spec.task)?;
        for directory in [
            &spec.java_home,
            &spec.android_root,
            &spec.gradle_user_home,
            &spec.sdk_root,
        ] {
            if !directory.is_absolute() || !directory.is_dir() {
                return Err(android_error(
                    ErrorId::PathInvalid,
                    format!(
                        "Android build directory is invalid: {}",
                        directory.display()
                    ),
                ));
            }
        }
        validate_abis(&spec.abis)?;
        if !matches!(
            spec.node_env.as_str(),
            "development" | "production" | "test"
        ) {
            return Err(android_error(
                ErrorId::InvalidArguments,
                "NODE_ENV must be development, production, or test",
            ));
        }
        let mut args: Vec<std::ffi::OsString> = vec![
            "--no-daemon".into(),
            "--console=plain".into(),
            "--stacktrace".into(),
        ];
        if spec.offline {
            args.push("--offline".into());
        }
        if !spec.abis.is_empty() {
            args.push(format!("-PreactNativeArchitectures={}", spec.abis.join(",")).into());
        }
        args.push(spec.task.clone().into());
        let private_path = private_runtime_path(&spec.node, &spec.java_home)?;
        let command = direct_gradle_command(
            &spec.gradle,
            &spec.java_home,
            &spec.android_root,
            "gradle-assemble",
            args,
        )?
        .env("HOME", spec.gradle_user_home.as_os_str())
        .env("GRADLE_USER_HOME", spec.gradle_user_home.as_os_str())
        .env("ANDROID_HOME", spec.sdk_root.as_os_str())
        .env("ANDROID_SDK_ROOT", spec.sdk_root.as_os_str())
        .env("JAVA_HOME", spec.java_home.as_os_str())
        .env("NODE_BINARY", spec.node.as_path().as_os_str())
        .env("NODE_ENV", &spec.node_env)
        .env("PATH", private_path)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .env("TZ", "UTC")
        .env("SOURCE_DATE_EPOCH", "0")
        .timeout(Duration::from_secs(45 * 60));
        let output = self.runner.run_checked(
            &command,
            cancellation,
            ErrorCategory::Android,
            ErrorId::ProcessFailed,
        )?;
        Ok(AndroidBuildLog {
            schema: "rn-apk.android-build-log/v1".into(),
            task: spec.task.clone(),
            stdout: output.stdout.text,
            stderr: output.stderr.text,
            elapsed_millis: output.elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApkCandidate {
    pub path: PathBuf,
    pub module: String,
    pub variant: String,
    #[serde(default)]
    pub filters: Vec<OutputFilter>,
    pub universal: bool,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundleCandidate {
    pub path: PathBuf,
    pub module: String,
    pub variant: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectedOutputs {
    pub schema: String,
    pub apks: Vec<ApkCandidate>,
    pub bundles: Vec<BundleCandidate>,
}

#[derive(Debug, Clone, Default)]
pub struct OutputCollector;

impl OutputCollector {
    pub fn collect(
        &self,
        model: &GradleModel,
        module: &str,
        variant: &str,
        workspace_root: &Path,
    ) -> Result<CollectedOutputs> {
        let (module_model, variant_model) = model.selected(module, variant)?;
        let root = workspace_root.canonicalize().map_err(|error| {
            android_error(ErrorId::PathInvalid, "cannot resolve build workspace").caused_by(error)
        })?;
        let mut apks = BTreeMap::<PathBuf, ApkCandidate>::new();
        let mut bundles = BTreeMap::<PathBuf, BundleCandidate>::new();
        for output in &variant_model.outputs {
            if let Some(metadata) = &output.metadata_file {
                let path = safe_join(&root, metadata)?;
                if path.is_file() {
                    for candidate in
                        read_agp_metadata(&path, &root, &module_model.name, &variant_model.name)?
                    {
                        apks.insert(candidate.path.clone(), candidate);
                    }
                }
            }
            let path = safe_join(&root, &output.path)?;
            if !path.is_file() {
                continue;
            }
            match output.kind {
                DeclaredOutputKind::Apk => {
                    let candidate = inspect_apk(
                        &path,
                        &root,
                        &module_model.name,
                        &variant_model.name,
                        output.filters.clone(),
                        output.universal,
                        false,
                    )?;
                    apks.insert(candidate.path.clone(), candidate);
                }
                DeclaredOutputKind::Bundle => {
                    let candidate =
                        inspect_bundle(&path, &root, &module_model.name, &variant_model.name)?;
                    bundles.insert(candidate.path.clone(), candidate);
                }
            }
        }
        let mut apks: Vec<_> = apks.into_values().collect();
        let mut bundles: Vec<_> = bundles.into_values().collect();
        apks.sort_by(|left, right| left.path.cmp(&right.path));
        bundles.sort_by(|left, right| left.path.cmp(&right.path));
        if apks.is_empty() && bundles.is_empty() {
            return Err(android_error(
                ErrorId::GradleOutputMissing,
                "structured Gradle metadata contains no existing APK or AAB output",
            ));
        }
        Ok(CollectedOutputs {
            schema: "rn-apk.collected-outputs/v1".into(),
            apks,
            bundles,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn normalize(
        &self,
        outputs: &CollectedOutputs,
        selector: &OutputSelector,
        universal_required: bool,
        bundletool: Option<&BundletoolRunner>,
        staging: &Path,
        project_name: &str,
        cancellation: &CancellationToken,
    ) -> Result<NormalizedApk> {
        if !staging.is_absolute() || !staging.is_dir() {
            return Err(android_error(
                ErrorId::PathInvalid,
                "APK normalization staging directory is invalid",
            ));
        }
        let mut candidates: Vec<_> = outputs
            .apks
            .iter()
            .filter(|candidate| selector.matches(candidate))
            .collect();
        let explicitly_filtered = selector.has_output_filter();
        let selected = if candidates.len() == 1 && (explicitly_filtered || !universal_required) {
            Some((candidates.remove(0), ConversionPath::SelectedOutput))
        } else {
            let universal: Vec<_> = candidates
                .iter()
                .copied()
                .filter(|candidate| candidate.universal)
                .collect();
            let unsplit: Vec<_> = candidates
                .iter()
                .copied()
                .filter(|candidate| candidate.filters.is_empty())
                .collect();
            if universal.len() == 1 {
                Some((universal[0], ConversionPath::DirectUniversal))
            } else if unsplit.len() == 1 {
                Some((unsplit[0], ConversionPath::DirectSingle))
            } else if candidates.len() == 1 && !universal_required {
                Some((candidates[0], ConversionPath::SelectedOutput))
            } else {
                None
            }
        };
        if let Some((candidate, conversion)) = selected {
            let qualifier = candidate_qualifier(candidate);
            let destination = normalization_path(staging, project_name, selector, &qualifier);
            publish_copy(&candidate.path, &destination)?;
            validate_apk(&destination, true)?;
            return Ok(NormalizedApk {
                schema: "rn-apk.normalized-apk/v1".into(),
                path: destination.clone(),
                sha256: sha256_file(&destination)?,
                source_sha256: candidate.sha256.clone(),
                conversion,
                qualifier,
            });
        }

        let bundles: Vec<_> = outputs
            .bundles
            .iter()
            .filter(|candidate| {
                candidate.module == selector.module
                    && candidate.variant.eq_ignore_ascii_case(&selector.variant)
            })
            .collect();
        if universal_required && bundles.len() == 1 {
            let runner = bundletool.ok_or_else(|| {
                android_error(
                    ErrorId::BundleConversionFailed,
                    "split-only output requires a resolved signed bundletool layer",
                )
            })?;
            let qualifier = "universal".to_string();
            let destination = normalization_path(staging, project_name, selector, &qualifier);
            runner.build_universal(&bundles[0].path, &destination, staging, cancellation)?;
            validate_apk(&destination, true)?;
            return Ok(NormalizedApk {
                schema: "rn-apk.normalized-apk/v1".into(),
                path: destination.clone(),
                sha256: sha256_file(&destination)?,
                source_sha256: bundles[0].sha256.clone(),
                conversion: ConversionPath::BundletoolUniversal,
                qualifier,
            });
        }
        Err(android_error(
            ErrorId::ApkOutputAmbiguous,
            format!(
                "selector matched {} APK(s) and {} bundle(s); no unique normalized APK exists",
                candidates.len(),
                bundles.len()
            ),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputSelector {
    pub module: String,
    pub variant: String,
    #[serde(default)]
    pub abi: Option<String>,
    #[serde(default)]
    pub density: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub universal: Option<bool>,
}

impl OutputSelector {
    pub fn new(module: impl Into<String>, variant: impl Into<String>) -> Self {
        Self {
            module: module.into(),
            variant: variant.into(),
            abi: None,
            density: None,
            language: None,
            universal: None,
        }
    }

    pub fn parse(value: &str, default_module: &str, default_variant: &str) -> Result<Self> {
        let mut selector = Self::new(default_module, default_variant);
        if value.trim().is_empty() {
            return Ok(selector);
        }
        let mut seen = BTreeSet::new();
        for item in value.split(',') {
            let (key, value) = item.trim().split_once('=').ok_or_else(|| {
                android_error(
                    ErrorId::InvalidArguments,
                    "APK selector entries must use key=value",
                )
            })?;
            if value.is_empty() || !seen.insert(key) {
                return Err(android_error(
                    ErrorId::InvalidArguments,
                    "APK selector has an empty value or duplicate key",
                ));
            }
            match key {
                "module" => selector.module = value.into(),
                "variant" => selector.variant = value.into(),
                "abi" => {
                    validate_abis(&[value.to_string()])?;
                    selector.abi = Some(value.into());
                }
                "density" => selector.density = Some(value.into()),
                "language" => selector.language = Some(value.into()),
                "universal" => {
                    selector.universal = Some(value.parse::<bool>().map_err(|_| {
                        android_error(
                            ErrorId::InvalidArguments,
                            "selector universal must be true or false",
                        )
                    })?)
                }
                _ => {
                    return Err(android_error(
                        ErrorId::InvalidArguments,
                        format!("unsupported APK selector key {key}"),
                    ));
                }
            }
        }
        Ok(selector)
    }

    fn matches(&self, candidate: &ApkCandidate) -> bool {
        candidate.module == self.module
            && candidate.variant.eq_ignore_ascii_case(&self.variant)
            && self
                .universal
                .is_none_or(|expected| candidate.universal == expected)
            && filter_matches(&candidate.filters, "ABI", self.abi.as_deref())
            && filter_matches(&candidate.filters, "DENSITY", self.density.as_deref())
            && filter_matches(&candidate.filters, "LANGUAGE", self.language.as_deref())
    }

    fn has_output_filter(&self) -> bool {
        self.abi.is_some()
            || self.density.is_some()
            || self.language.is_some()
            || self.universal.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConversionPath {
    DirectSingle,
    DirectUniversal,
    SelectedOutput,
    BundletoolUniversal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedApk {
    pub schema: String,
    pub path: PathBuf,
    pub sha256: String,
    pub source_sha256: String,
    pub conversion: ConversionPath,
    pub qualifier: String,
}

#[derive(Debug, Clone)]
pub struct BundletoolRunner {
    pub runner: ProcessRunner,
    pub java: ExecutablePath,
    pub jar: PathBuf,
    pub expected_jar_sha256: String,
    pub home: PathBuf,
}

impl BundletoolRunner {
    pub fn build_universal(
        &self,
        bundle: &Path,
        destination: &Path,
        cwd: &Path,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        if sha256_file(&self.jar)? != self.expected_jar_sha256.to_ascii_lowercase() {
            return Err(android_error(
                ErrorId::GradleProbeArtifactInvalid,
                "bundletool JAR differs from its signed inventory",
            ));
        }
        let apks = cwd.join("bundletool-universal.apks");
        if apks.exists() || destination.exists() {
            return Err(android_error(
                ErrorId::PathInvalid,
                "bundletool output staging path already exists",
            ));
        }
        let command = CommandSpec::new(self.java.clone(), cwd, "bundletool-universal")
            .args([
                "-jar".into(),
                self.jar.as_os_str().to_os_string(),
                "build-apks".into(),
                format!("--bundle={}", bundle.display()).into(),
                format!("--output={}", apks.display()).into(),
                "--mode=universal".into(),
            ])
            .env("HOME", self.home.as_os_str())
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .timeout(Duration::from_secs(10 * 60));
        self.runner.run_checked(
            &command,
            cancellation,
            ErrorCategory::Android,
            ErrorId::BundleConversionFailed,
        )?;
        let mut archive = ZipArchive::new(File::open(&apks).map_err(|error| {
            android_error(
                ErrorId::BundleConversionFailed,
                "cannot open bundletool output",
            )
            .caused_by(error)
        })?)
        .map_err(|error| {
            android_error(
                ErrorId::BundleConversionFailed,
                "bundletool output is not a ZIP",
            )
            .caused_by(error)
        })?;
        let mut entry = archive.by_name("universal.apk").map_err(|error| {
            android_error(
                ErrorId::BundleConversionFailed,
                "bundletool output has no universal.apk",
            )
            .caused_by(error)
        })?;
        if entry.size() == 0 || entry.size() > 4 * 1024 * 1024 * 1024_u64 {
            return Err(android_error(
                ErrorId::BundleConversionFailed,
                "bundletool universal APK has an invalid size",
            ));
        }
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .map_err(|error| {
                android_error(
                    ErrorId::BundleConversionFailed,
                    "cannot create universal APK",
                )
                .caused_by(error)
            })?;
        std::io::copy(&mut entry, &mut output).map_err(|error| {
            android_error(
                ErrorId::BundleConversionFailed,
                "cannot extract universal APK",
            )
            .caused_by(error)
        })?;
        output.sync_all().map_err(|error| {
            android_error(ErrorId::BundleConversionFailed, "cannot sync universal APK")
                .caused_by(error)
        })?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativePlan {
    pub schema: String,
    pub required: bool,
    pub new_architecture: bool,
    pub requested_abis: Vec<String>,
    #[serde(default)]
    pub ndk: Option<String>,
    #[serde(default)]
    pub cmake: Option<String>,
}

impl NativePlan {
    pub fn from_variant(variant: &AndroidVariantModel, requested_abis: &[String]) -> Result<Self> {
        validate_abis(requested_abis)?;
        let required = variant.native_build || variant.new_architecture;
        if required && variant.ndk.is_none() {
            return Err(android_error(
                ErrorId::PlanIncomplete,
                "native Android variant has no exact NDK version",
            ));
        }
        if !variant.abi_filters.is_empty()
            && requested_abis
                .iter()
                .any(|abi| !variant.abi_filters.contains(abi))
        {
            return Err(android_error(
                ErrorId::NativeCoverageInvalid,
                "requested ABI is absent from the selected variant filters",
            ));
        }
        Ok(Self {
            schema: "rn-apk.native-plan/v1".into(),
            required,
            new_architecture: variant.new_architecture,
            requested_abis: requested_abis.to_vec(),
            ndk: variant.ndk.clone(),
            cmake: variant.cmake.clone(),
        })
    }

    pub fn verify_apk(&self, apk: &Path) -> Result<()> {
        if !self.required {
            return Ok(());
        }
        let mut archive = ZipArchive::new(File::open(apk).map_err(|error| {
            android_error(
                ErrorId::ApkInvalid,
                "cannot open APK for native verification",
            )
            .caused_by(error)
        })?)
        .map_err(|error| {
            android_error(ErrorId::ApkInvalid, "APK ZIP is invalid").caused_by(error)
        })?;
        let mut libraries = BTreeMap::<String, BTreeSet<String>>::new();
        for index in 0..archive.len() {
            let entry = archive.by_index(index).map_err(|error| {
                android_error(ErrorId::ApkInvalid, "cannot read APK ZIP entry").caused_by(error)
            })?;
            let parts: Vec<_> = entry.name().split('/').collect();
            if parts.len() == 3 && parts[0] == "lib" && parts[2].ends_with(".so") {
                libraries
                    .entry(parts[1].to_string())
                    .or_default()
                    .insert(parts[2].to_string());
            }
        }
        for abi in &self.requested_abis {
            if libraries.get(abi).is_none_or(BTreeSet::is_empty) {
                return Err(android_error(
                    ErrorId::NativeCoverageInvalid,
                    format!("normalized APK has no native library coverage for {abi}"),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgpOutputMetadata {
    #[serde(default)]
    variant_name: Option<String>,
    elements: Vec<AgpOutputElement>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgpOutputElement {
    #[serde(default)]
    filters: Vec<AgpOutputFilter>,
    output_file: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgpOutputFilter {
    filter_type: String,
    value: String,
}

fn read_agp_metadata(
    path: &Path,
    workspace_root: &Path,
    module: &str,
    variant: &str,
) -> Result<Vec<ApkCandidate>> {
    let bytes = fs::read(path).map_err(|error| {
        android_error(
            ErrorId::GradleModelInvalid,
            "cannot read AGP output metadata",
        )
        .caused_by(error)
    })?;
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(android_error(
            ErrorId::GradleModelInvalid,
            "AGP output metadata exceeds 8 MiB",
        ));
    }
    let metadata: AgpOutputMetadata = serde_json::from_slice(&bytes).map_err(|error| {
        android_error(
            ErrorId::GradleModelInvalid,
            "AGP output metadata is invalid JSON",
        )
        .caused_by(error)
    })?;
    if metadata
        .variant_name
        .as_deref()
        .is_some_and(|name| !name.eq_ignore_ascii_case(variant))
    {
        return Err(android_error(
            ErrorId::GradleModelInvalid,
            "AGP output metadata belongs to a different variant",
        ));
    }
    let parent = path.parent().ok_or_else(|| {
        android_error(
            ErrorId::GradleModelInvalid,
            "AGP output metadata has no parent",
        )
    })?;
    let mut output = Vec::new();
    for element in metadata.elements {
        safe_relative(&element.output_file)?;
        let apk = safe_join(parent, &element.output_file)?;
        let filters: Vec<_> = element
            .filters
            .into_iter()
            .map(|filter| OutputFilter {
                kind: filter.filter_type.to_ascii_uppercase(),
                value: filter.value,
            })
            .collect();
        let universal = filters.is_empty()
            || filters
                .iter()
                .any(|filter| filter.value.eq_ignore_ascii_case("universal"));
        output.push(inspect_apk(
            &apk,
            workspace_root,
            module,
            variant,
            filters,
            universal,
            false,
        )?);
    }
    Ok(output)
}

fn inspect_apk(
    path: &Path,
    workspace_root: &Path,
    module: &str,
    variant: &str,
    mut filters: Vec<OutputFilter>,
    universal: bool,
    require_dex: bool,
) -> Result<ApkCandidate> {
    let path = stable_regular_file(path, workspace_root, ErrorId::ApkInvalid)?;
    validate_apk(&path, require_dex)?;
    filters.sort();
    filters.dedup();
    let metadata =
        fs::metadata(&path).map_err(|error| RnApkError::io("cannot inspect APK", error))?;
    Ok(ApkCandidate {
        sha256: sha256_file(&path)?,
        size: metadata.len(),
        path,
        module: module.into(),
        variant: variant.into(),
        filters,
        universal,
    })
}

fn inspect_bundle(
    path: &Path,
    workspace_root: &Path,
    module: &str,
    variant: &str,
) -> Result<BundleCandidate> {
    let path = stable_regular_file(path, workspace_root, ErrorId::ApkInvalid)?;
    let mut archive = ZipArchive::new(File::open(&path).map_err(|error| {
        android_error(ErrorId::ApkInvalid, "cannot open Android App Bundle").caused_by(error)
    })?)
    .map_err(|error| {
        android_error(ErrorId::ApkInvalid, "Android App Bundle is not a valid ZIP").caused_by(error)
    })?;
    let manifest = archive
        .by_name("base/manifest/AndroidManifest.xml")
        .map_err(|error| {
            android_error(ErrorId::ApkInvalid, "AAB has no base module manifest").caused_by(error)
        })?;
    if manifest.size() == 0 {
        return Err(android_error(
            ErrorId::ApkInvalid,
            "AAB base module manifest is empty",
        ));
    }
    let metadata = fs::metadata(&path)
        .map_err(|error| RnApkError::io("cannot inspect Android App Bundle", error))?;
    Ok(BundleCandidate {
        sha256: sha256_file(&path)?,
        size: metadata.len(),
        path,
        module: module.into(),
        variant: variant.into(),
    })
}

pub fn validate_apk(path: &Path, require_dex: bool) -> Result<()> {
    let metadata = fs::metadata(path).map_err(|error| {
        android_error(ErrorId::ApkInvalid, "APK does not exist").caused_by(error)
    })?;
    if !metadata.is_file() || metadata.len() < 22 {
        return Err(android_error(
            ErrorId::ApkInvalid,
            "APK is not a non-empty regular ZIP file",
        ));
    }
    let mut archive =
        ZipArchive::new(File::open(path).map_err(|error| {
            android_error(ErrorId::ApkInvalid, "cannot open APK").caused_by(error)
        })?)
        .map_err(|error| {
            android_error(ErrorId::ApkInvalid, "APK central directory is invalid").caused_by(error)
        })?;
    let mut names = BTreeSet::new();
    let mut manifest = false;
    let mut dex = false;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|error| {
            android_error(ErrorId::ApkInvalid, "cannot read APK entry").caused_by(error)
        })?;
        if entry.enclosed_name().is_none() || !names.insert(entry.name().to_string()) {
            return Err(android_error(
                ErrorId::ApkInvalid,
                "APK contains an unsafe or duplicate ZIP entry",
            ));
        }
        manifest |= entry.name() == "AndroidManifest.xml" && entry.size() > 0;
        dex |= (entry.name() == "classes.dex"
            || (entry.name().starts_with("classes") && entry.name().ends_with(".dex")))
            && entry.size() > 0;
    }
    if !manifest || (require_dex && !dex) {
        return Err(android_error(
            ErrorId::ApkInvalid,
            "APK lacks AndroidManifest.xml or application DEX",
        ));
    }
    Ok(())
}

fn stable_regular_file(path: &Path, root: &Path, id: ErrorId) -> Result<PathBuf> {
    let before = fs::symlink_metadata(path).map_err(|error| {
        android_error(id, "declared Gradle output does not exist").caused_by(error)
    })?;
    if !before.file_type().is_file() {
        return Err(android_error(
            id,
            "declared Gradle output is not a regular file",
        ));
    }
    let canonical = path.canonicalize().map_err(|error| {
        android_error(id, "cannot resolve declared Gradle output").caused_by(error)
    })?;
    if !canonical.starts_with(root) {
        return Err(android_error(
            id,
            "declared Gradle output escapes the build workspace",
        ));
    }
    let digest = sha256_file(&canonical)?;
    let after = fs::metadata(&canonical)
        .map_err(|error| android_error(id, "cannot recheck Gradle output").caused_by(error))?;
    if before.len() != after.len() || digest != sha256_file(&canonical)? {
        return Err(android_error(
            id,
            "Gradle output changed while it was collected",
        ));
    }
    Ok(canonical)
}

fn publish_copy(source: &Path, destination: &Path) -> Result<()> {
    if destination.exists() {
        return Err(android_error(
            ErrorId::PathInvalid,
            "normalized APK destination already exists",
        ));
    }
    let parent = destination.parent().ok_or_else(|| {
        android_error(
            ErrorId::PathInvalid,
            "normalized APK destination has no parent",
        )
    })?;
    let mut input = File::open(source).map_err(|error| {
        android_error(ErrorId::ApkInvalid, "cannot open selected APK").caused_by(error)
    })?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create normalized APK staging file", error))?;
    std::io::copy(&mut input, temporary.as_file_mut())
        .map_err(|error| RnApkError::io("cannot stage normalized APK", error))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync normalized APK", error))?;
    temporary
        .persist(destination)
        .map_err(|error| RnApkError::io("cannot publish normalized APK", error.error))?;
    if sha256_file(source)? != sha256_file(destination)? {
        return Err(android_error(
            ErrorId::DigestMismatch,
            "normalized APK copy digest differs from its source",
        ));
    }
    Ok(())
}

fn filter_matches(filters: &[OutputFilter], kind: &str, expected: Option<&str>) -> bool {
    expected.is_none_or(|expected| {
        filters.iter().any(|filter| {
            filter.kind.eq_ignore_ascii_case(kind) && filter.value.eq_ignore_ascii_case(expected)
        })
    })
}

fn candidate_qualifier(candidate: &ApkCandidate) -> String {
    if candidate.universal || candidate.filters.is_empty() {
        return "universal".into();
    }
    candidate
        .filters
        .iter()
        .find(|filter| filter.kind.eq_ignore_ascii_case("ABI"))
        .map(|filter| sanitize_artifact_name(&filter.value))
        .unwrap_or_else(|| "selected".into())
}

fn normalization_path(
    staging: &Path,
    project_name: &str,
    selector: &OutputSelector,
    qualifier: &str,
) -> PathBuf {
    staging.join(format!(
        "{}-{}-{}.apk",
        sanitize_artifact_name(project_name),
        sanitize_artifact_name(&selector.variant),
        sanitize_artifact_name(qualifier)
    ))
}

fn private_runtime_path(node: &ExecutablePath, java_home: &Path) -> Result<std::ffi::OsString> {
    let node_bin = node.as_path().parent().ok_or_else(|| {
        android_error(
            ErrorId::ExecutableInvalid,
            "portable Node executable has no parent directory",
        )
    })?;
    std::env::join_paths([node_bin, &java_home.join("bin")]).map_err(|error| {
        android_error(
            ErrorId::PathInvalid,
            "portable Java/Node paths cannot form a private PATH",
        )
        .caused_by(error)
    })
}

fn validate_task(task: &str) -> Result<()> {
    if !task.starts_with(':')
        || task.len() < 2
        || !task
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_' | b'.'))
    {
        return Err(android_error(
            ErrorId::GradleModelInvalid,
            "Gradle task is not an exact safe task path",
        ));
    }
    Ok(())
}

fn validate_abis(abis: &[String]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for abi in abis {
        if !matches!(abi.as_str(), "arm64-v8a" | "armeabi-v7a" | "x86" | "x86_64")
            || !seen.insert(abi)
        {
            return Err(android_error(
                ErrorId::InvalidArguments,
                format!("invalid or duplicate Android ABI {abi}"),
            ));
        }
    }
    Ok(())
}

fn android_error(id: ErrorId, summary: impl Into<String>) -> RnApkError {
    RnApkError::new(id, ErrorCategory::Android, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AndroidModuleKind, AndroidModuleModel, DeclaredOutput, GradleModel, ProbeAdapter,
    };
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn write_apk(path: &Path, libraries: &[&str]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut archive = ZipWriter::new(File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        archive.start_file("AndroidManifest.xml", options).unwrap();
        archive.write_all(b"binary-manifest").unwrap();
        archive.start_file("classes.dex", options).unwrap();
        archive.write_all(b"dex\n035\0fixture").unwrap();
        for library in libraries {
            archive.start_file(*library, options).unwrap();
            archive.write_all(b"ELF fixture").unwrap();
        }
        archive.finish().unwrap();
    }

    fn variant(outputs: Vec<DeclaredOutput>) -> AndroidVariantModel {
        AndroidVariantModel {
            name: "release".into(),
            debuggable: false,
            application_id: Some("dev.rnapk.fixture".into()),
            assemble_task: ":app:assembleRelease".into(),
            bundle_task: Some(":app:bundleRelease".into()),
            compile_sdk: 35,
            min_sdk: 24,
            target_sdk: 35,
            build_tools: "35.0.0".into(),
            ndk: Some("27.1.12297006".into()),
            cmake: Some("3.22.1".into()),
            abi_filters: vec!["arm64-v8a".into(), "x86_64".into()],
            hermes_enabled: Some(true),
            native_build: true,
            new_architecture: true,
            outputs,
        }
    }

    fn model(outputs: Vec<DeclaredOutput>) -> GradleModel {
        GradleModel {
            schema: "rn-apk.gradle-model/v1".into(),
            adapter: ProbeAdapter {
                id: "adapter".into(),
                agp_family: "8.7.2".into(),
                artifact_sha256: "a".repeat(64),
            },
            root_project: "fixture".into(),
            modules: vec![AndroidModuleModel {
                name: "app".into(),
                project_path: ":app".into(),
                directory: "app".into(),
                kind: AndroidModuleKind::Application,
                variants: vec![variant(outputs)],
            }],
        }
    }

    fn candidate(path: &Path, abi: &str) -> ApkCandidate {
        ApkCandidate {
            path: path.into(),
            module: "app".into(),
            variant: "release".into(),
            filters: vec![OutputFilter {
                kind: "ABI".into(),
                value: abi.into(),
            }],
            universal: false,
            sha256: sha256_file(path).unwrap(),
            size: fs::metadata(path).unwrap().len(),
        }
    }

    #[test]
    fn structured_metadata_collects_and_selects_exact_abi() {
        let root = tempfile::tempdir().unwrap();
        let output_dir = root.path().join("app/build/outputs/apk/release");
        let apk = output_dir.join("app-arm64-v8a-release.apk");
        write_apk(&apk, &["lib/arm64-v8a/libfixture.so"]);
        fs::write(
            output_dir.join("output-metadata.json"),
            r#"{"variantName":"release","elements":[{"filters":[{"filterType":"ABI","value":"arm64-v8a"}],"outputFile":"app-arm64-v8a-release.apk"}]}"#,
        )
        .unwrap();
        let model = model(vec![DeclaredOutput {
            kind: DeclaredOutputKind::Apk,
            path: "app/build/outputs/apk/release/not-a-glob.apk".into(),
            metadata_file: Some("app/build/outputs/apk/release/output-metadata.json".into()),
            filters: Vec::new(),
            universal: false,
        }]);
        let outputs = OutputCollector
            .collect(&model, "app", "release", root.path())
            .unwrap();
        assert_eq!(outputs.apks.len(), 1);
        assert_eq!(outputs.apks[0].filters[0].value, "arm64-v8a");

        let staging = tempfile::tempdir().unwrap();
        let selector = OutputSelector::parse("abi=arm64-v8a", "app", "release").unwrap();
        let normalized = OutputCollector
            .normalize(
                &outputs,
                &selector,
                true,
                None,
                staging.path(),
                "Fixture App",
                &CancellationToken::default(),
            )
            .unwrap();
        assert_eq!(normalized.qualifier, "arm64-v8a");
        assert_eq!(normalized.conversion, ConversionPath::SelectedOutput);
        assert!(
            normalized
                .path
                .ends_with("fixture-app-release-arm64-v8a.apk")
        );
    }

    #[test]
    fn ambiguous_split_set_is_never_resolved_by_order() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first.apk");
        let second = root.path().join("second.apk");
        write_apk(&first, &[]);
        write_apk(&second, &[]);
        let outputs = CollectedOutputs {
            schema: "rn-apk.collected-outputs/v1".into(),
            apks: vec![candidate(&first, "arm64-v8a"), candidate(&second, "x86_64")],
            bundles: Vec::new(),
        };
        let staging = tempfile::tempdir().unwrap();
        let error = OutputCollector
            .normalize(
                &outputs,
                &OutputSelector::new("app", "release"),
                true,
                None,
                staging.path(),
                "fixture",
                &CancellationToken::default(),
            )
            .unwrap_err();
        assert_eq!(error.id, ErrorId::ApkOutputAmbiguous);
    }

    #[test]
    fn bundletool_fallback_extracts_one_universal_apk() {
        let root = tempfile::tempdir().unwrap();
        let universal = root.path().join("universal-source.apk");
        write_apk(&universal, &[]);
        let prebuilt_apks = root.path().join("prebuilt.apks");
        let mut archive = ZipWriter::new(File::create(&prebuilt_apks).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        archive.start_file("universal.apk", options).unwrap();
        archive.write_all(&fs::read(&universal).unwrap()).unwrap();
        archive.finish().unwrap();

        let java = root.path().join("java");
        fs::write(
            &java,
            format!(
                "#!/bin/sh\nfor arg in \"$@\"; do case \"$arg\" in --output=*) out=${{arg#--output=}};; esac; done\n/bin/cp '{}' \"$out\"\n",
                prebuilt_apks.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&java, fs::Permissions::from_mode(0o700)).unwrap();
        let jar = root.path().join("bundletool.jar");
        fs::write(&jar, b"signed bundletool fixture").unwrap();
        let bundle = root.path().join("fixture.aab");
        fs::write(&bundle, b"bundle fixture").unwrap();
        let staging = root.path().join("staging");
        fs::create_dir(&staging).unwrap();
        let outputs = CollectedOutputs {
            schema: "rn-apk.collected-outputs/v1".into(),
            apks: Vec::new(),
            bundles: vec![BundleCandidate {
                path: bundle,
                module: "app".into(),
                variant: "release".into(),
                sha256: "b".repeat(64),
                size: 1,
            }],
        };
        let runner = BundletoolRunner {
            runner: ProcessRunner::default(),
            java: ExecutablePath::new(java).unwrap(),
            expected_jar_sha256: sha256_file(&jar).unwrap(),
            jar,
            home: root.path().into(),
        };
        let normalized = OutputCollector
            .normalize(
                &outputs,
                &OutputSelector::new("app", "release"),
                true,
                Some(&runner),
                &staging,
                "fixture",
                &CancellationToken::default(),
            )
            .unwrap();
        assert_eq!(normalized.conversion, ConversionPath::BundletoolUniversal);
        assert_eq!(normalized.qualifier, "universal");
        validate_apk(&normalized.path, true).unwrap();
    }

    #[test]
    fn native_plan_requires_every_requested_abi() {
        let root = tempfile::tempdir().unwrap();
        let apk = root.path().join("native.apk");
        write_apk(&apk, &["lib/arm64-v8a/libfixture.so"]);
        let plan =
            NativePlan::from_variant(&variant(Vec::new()), &["arm64-v8a".into(), "x86_64".into()])
                .unwrap();
        assert_eq!(
            plan.verify_apk(&apk).unwrap_err().id,
            ErrorId::NativeCoverageInvalid
        );
    }

    #[test]
    fn malformed_selector_and_empty_dex_are_rejected() {
        assert_eq!(
            OutputSelector::parse("abi=arm64-v8a,abi=x86_64", "app", "release")
                .unwrap_err()
                .id,
            ErrorId::InvalidArguments
        );
        let root = tempfile::tempdir().unwrap();
        let apk = root.path().join("empty-dex.apk");
        let mut archive = ZipWriter::new(File::create(&apk).unwrap());
        let options = SimpleFileOptions::default();
        archive.start_file("AndroidManifest.xml", options).unwrap();
        archive.write_all(b"manifest").unwrap();
        archive.start_file("classes.dex", options).unwrap();
        archive.finish().unwrap();
        assert_eq!(
            validate_apk(&apk, true).unwrap_err().id,
            ErrorId::ApkInvalid
        );
    }
}
