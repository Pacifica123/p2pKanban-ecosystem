//! Gradle-free HostPack assembly for projects with an exact signed profile.

use rn_apk_android::validate_apk;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::{ExecutablePath, safe_join, validate_relative};
use rn_apk_core::process::{CancellationToken, CommandSpec, ProcessRunner};
use rn_apk_project::model::ShellPlan;
use rn_apk_store::archive::sha256_file;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const HOSTPACK_SCHEMA: &str = "rn-apk.hostpack/v1";
const CAPABILITY_SCHEMA: &str = "rn-apk.capability-pack/v1";
const MAX_PACK_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_APK_ENTRIES: usize = 100_000;
const MAX_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackEntry {
    pub source: PathBuf,
    pub destination: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostPackPayloadManifest {
    pub schema: String,
    pub profile_id: String,
    pub runtime_abi_sha256: String,
    pub schema_version: u32,
    pub entries: Vec<PackEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapabilityPayloadManifest {
    pub schema: String,
    pub id: String,
    pub version: String,
    pub entries: Vec<PackEntry>,
}

#[derive(Debug, Clone)]
pub struct CapabilityInput {
    pub root: PathBuf,
    pub manifest: PathBuf,
    pub expected_manifest_sha256: String,
}

#[derive(Debug, Clone)]
pub struct ShellBuildSpec {
    pub aapt2: ExecutablePath,
    pub android_jar: PathBuf,
    pub host_pack_root: PathBuf,
    pub host_pack_manifest: PathBuf,
    pub expected_host_pack_manifest_sha256: String,
    pub capabilities: Vec<CapabilityInput>,
    pub metro_bundle: PathBuf,
    pub metro_assets: PathBuf,
    pub staging: PathBuf,
    pub output: PathBuf,
    pub plan: ShellPlan,
    pub abis: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellBuildResult {
    pub schema: String,
    pub apk: PathBuf,
    pub apk_sha256: String,
    pub runtime_inventory_sha256: String,
    pub entries: usize,
    pub aapt2_stdout: String,
    pub aapt2_stderr: String,
}

#[derive(Debug, Clone, Default)]
pub struct ShellEngine {
    pub runner: ProcessRunner,
}

impl ShellEngine {
    pub fn build(
        &self,
        spec: &ShellBuildSpec,
        cancellation: &CancellationToken,
    ) -> Result<ShellBuildResult> {
        validate_spec(spec)?;
        let host_pack: HostPackPayloadManifest = read_bound_manifest(
            &spec.host_pack_manifest,
            &spec.expected_host_pack_manifest_sha256,
        )?;
        if host_pack.schema != HOSTPACK_SCHEMA
            || host_pack.profile_id != spec.plan.host_pack_id
            || !host_pack
                .runtime_abi_sha256
                .eq_ignore_ascii_case(&spec.plan.runtime_abi_sha256)
            || host_pack.schema_version != spec.plan.schema_version
        {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                "HostPack payload manifest differs from the signed shell plan",
            ));
        }
        validate_pack_entries(&spec.host_pack_root, &host_pack.entries, &spec.abis)?;
        let mut capabilities = Vec::new();
        for (planned, input) in spec.plan.capabilities.iter().zip(&spec.capabilities) {
            let manifest: CapabilityPayloadManifest =
                read_bound_manifest(&input.manifest, &input.expected_manifest_sha256)?;
            if manifest.schema != CAPABILITY_SCHEMA
                || manifest.id != planned.id
                || manifest.version != planned.version
            {
                return Err(shell_error(
                    ErrorId::HostPackInvalid,
                    "capability payload differs from the signed shell plan",
                ));
            }
            validate_pack_entries(&input.root, &manifest.entries, &spec.abis)?;
            capabilities.push((input, manifest));
        }
        if capabilities.len() != spec.plan.capabilities.len() {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                "shell capability input count differs from the plan",
            ));
        }
        let runtime_digest = runtime_inventory_digest(
            &host_pack,
            capabilities.iter().map(|(_, manifest)| manifest),
        )?;
        if runtime_digest != spec.plan.reference_inventory_sha256 {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                "HostPack runtime inventory differs from the signed reference",
            ));
        }
        if spec.staging.exists() || spec.output.exists() {
            return Err(shell_error(
                ErrorId::ShellAssemblyFailed,
                "shell staging/output must not exist before the build",
            ));
        }
        fs::create_dir_all(&spec.staging)
            .map_err(|error| RnApkError::io("cannot create shell staging directory", error))?;
        let generated = spec.staging.join("generated");
        let resources = generated.join("res");
        fs::create_dir_all(resources.join("values"))
            .map_err(|error| RnApkError::io("cannot create shell resources", error))?;
        fs::write(
            generated.join("AndroidManifest.xml"),
            android_manifest(&spec.plan),
        )
        .map_err(|error| RnApkError::io("cannot write shell AndroidManifest.xml", error))?;
        fs::write(resources.join("values/rn_apk.xml"), values_xml(&spec.plan))
            .map_err(|error| RnApkError::io("cannot write shell values resource", error))?;
        copy_metro_resources(&spec.metro_assets, &resources)?;

        let compiled = spec.staging.join("compiled-resources.zip");
        let compile = CommandSpec::new(spec.aapt2.clone(), &spec.staging, "shell-aapt2-compile")
            .args([
                "compile".into(),
                "--dir".into(),
                resources.as_os_str().to_os_string(),
                "-o".into(),
                compiled.as_os_str().to_os_string(),
            ])
            .env("HOME", spec.staging.as_os_str())
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .env("SOURCE_DATE_EPOCH", "0")
            .timeout(Duration::from_secs(5 * 60));
        let compile_output = self.runner.run_checked(
            &compile,
            cancellation,
            ErrorCategory::Android,
            ErrorId::ShellAssemblyFailed,
        )?;
        if !compiled.is_file() {
            return Err(shell_error(
                ErrorId::ShellAssemblyFailed,
                "aapt2 compile did not create the declared output",
            ));
        }
        let base_apk = spec.staging.join("resource-base.apk");
        let link = CommandSpec::new(spec.aapt2.clone(), &spec.staging, "shell-aapt2-link")
            .args([
                "link".into(),
                "-o".into(),
                base_apk.as_os_str().to_os_string(),
                "--manifest".into(),
                generated.join("AndroidManifest.xml").into_os_string(),
                "-I".into(),
                spec.android_jar.as_os_str().to_os_string(),
                "--min-sdk-version".into(),
                spec.plan.min_sdk.to_string().into(),
                "--target-sdk-version".into(),
                spec.plan.target_sdk.to_string().into(),
                "--version-code".into(),
                spec.plan.app.version_code.to_string().into(),
                "--version-name".into(),
                spec.plan.app.version_name.clone().into(),
                "--auto-add-overlay".into(),
                "-R".into(),
                compiled.as_os_str().to_os_string(),
            ])
            .env("HOME", spec.staging.as_os_str())
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .env("SOURCE_DATE_EPOCH", "0")
            .timeout(Duration::from_secs(5 * 60));
        let link_output = self.runner.run_checked(
            &link,
            cancellation,
            ErrorCategory::Android,
            ErrorId::ShellAssemblyFailed,
        )?;
        validate_apk(&base_apk, false)?;
        let entries = assemble(
            &base_apk,
            &host_pack,
            &spec.host_pack_root,
            &capabilities,
            &spec.metro_bundle,
            &spec.output,
        )?;
        validate_apk(&spec.output, true)?;
        verify_abi_coverage(&spec.output, &spec.abis)?;
        Ok(ShellBuildResult {
            schema: "rn-apk.shell-build-result/v1".into(),
            apk: spec.output.clone(),
            apk_sha256: sha256_file(&spec.output)?,
            runtime_inventory_sha256: runtime_digest,
            entries,
            aapt2_stdout: format!("{}{}", compile_output.stdout.text, link_output.stdout.text),
            aapt2_stderr: format!("{}{}", compile_output.stderr.text, link_output.stderr.text),
        })
    }
}

pub fn runtime_inventory_digest<'a>(
    host_pack: &HostPackPayloadManifest,
    capabilities: impl IntoIterator<Item = &'a CapabilityPayloadManifest>,
) -> Result<String> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Inventory<'a> {
        destination: &'a str,
        sha256: &'a str,
        size: u64,
    }
    let mut entries: Vec<_> = host_pack
        .entries
        .iter()
        .map(|entry| Inventory {
            destination: &entry.destination,
            sha256: &entry.sha256,
            size: entry.size,
        })
        .collect();
    for capability in capabilities {
        entries.extend(capability.entries.iter().map(|entry| Inventory {
            destination: &entry.destination,
            sha256: &entry.sha256,
            size: entry.size,
        }));
    }
    entries.sort_by(|left, right| left.destination.cmp(right.destination));
    let mut names = BTreeSet::new();
    if entries.iter().any(|entry| !names.insert(entry.destination)) {
        return Err(shell_error(
            ErrorId::HostPackInvalid,
            "HostPack/capability runtime inventory has duplicate destinations",
        ));
    }
    let bytes = serde_json::to_vec(&entries).map_err(|error| {
        shell_error(
            ErrorId::Serialization,
            "cannot serialize HostPack runtime inventory",
        )
        .caused_by(error)
    })?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

fn validate_spec(spec: &ShellBuildSpec) -> Result<()> {
    for directory in [&spec.host_pack_root, &spec.metro_assets] {
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                format!("shell directory is invalid: {}", directory.display()),
            ));
        }
    }
    for file in [
        &spec.android_jar,
        &spec.host_pack_manifest,
        &spec.metro_bundle,
    ] {
        if !file.is_absolute() || !file.is_file() {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                format!("shell input is invalid: {}", file.display()),
            ));
        }
    }
    if spec.output.extension().and_then(|value| value.to_str()) != Some("apk")
        || spec.output.parent().is_none()
        || !spec.output.is_absolute()
        || !spec.staging.is_absolute()
    {
        return Err(shell_error(
            ErrorId::ShellAssemblyFailed,
            "shell output/staging paths are invalid",
        ));
    }
    validate_digest(&spec.expected_host_pack_manifest_sha256)?;
    if spec.capabilities.len() != spec.plan.capabilities.len() {
        return Err(shell_error(
            ErrorId::HostPackInvalid,
            "shell capability inputs differ from the plan",
        ));
    }
    let mut abis = BTreeSet::new();
    if spec.abis.is_empty()
        || spec.abis.iter().any(|abi| {
            !matches!(abi.as_str(), "arm64-v8a" | "armeabi-v7a" | "x86" | "x86_64")
                || !abis.insert(abi)
        })
    {
        return Err(shell_error(
            ErrorId::HostPackIncompatible,
            "shell ABI request is empty, invalid, or duplicated",
        ));
    }
    Ok(())
}

fn validate_pack_entries(root: &Path, entries: &[PackEntry], abis: &[String]) -> Result<()> {
    if entries.is_empty() || entries.len() > MAX_APK_ENTRIES {
        return Err(shell_error(
            ErrorId::HostPackInvalid,
            "HostPack payload inventory has invalid bounds",
        ));
    }
    let mut destinations = BTreeSet::new();
    for entry in entries {
        validate_relative(&entry.source).map_err(|error| {
            shell_error(ErrorId::HostPackInvalid, "HostPack source path is unsafe").caused_by(error)
        })?;
        validate_apk_destination(&entry.destination, abis)?;
        validate_digest(&entry.sha256)?;
        if entry.size == 0
            || entry.size > MAX_ENTRY_BYTES
            || !destinations.insert(&entry.destination)
        {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                "HostPack contains an empty, oversized, or duplicate entry",
            ));
        }
        let source = safe_join(root, &entry.source)?;
        let metadata = fs::symlink_metadata(&source).map_err(|error| {
            shell_error(ErrorId::HostPackInvalid, "HostPack source file is missing")
                .caused_by(error)
        })?;
        if !metadata.file_type().is_file()
            || metadata.len() != entry.size
            || sha256_file(&source)? != entry.sha256
        {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                format!(
                    "HostPack file differs from inventory: {}",
                    entry.source.display()
                ),
            ));
        }
    }
    Ok(())
}

fn validate_apk_destination(destination: &str, abis: &[String]) -> Result<()> {
    validate_relative(Path::new(destination)).map_err(|error| {
        shell_error(
            ErrorId::HostPackInvalid,
            "HostPack APK destination is unsafe",
        )
        .caused_by(error)
    })?;
    let dex = destination == "classes.dex"
        || destination
            .strip_prefix("classes")
            .and_then(|tail| tail.strip_suffix(".dex"))
            .is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            });
    let native = destination
        .strip_prefix("lib/")
        .and_then(|tail| tail.split_once('/'))
        .is_some_and(|(abi, file)| {
            abis.iter().any(|allowed| allowed == abi)
                && file.ends_with(".so")
                && !file.contains('/')
        });
    let asset = destination.starts_with("assets/") && destination.len() > "assets/".len();
    if dex || native || asset {
        Ok(())
    } else {
        Err(shell_error(
            ErrorId::HostPackInvalid,
            format!("HostPack destination is not an allowed runtime entry: {destination}"),
        ))
    }
}

fn read_bound_manifest<T: serde::de::DeserializeOwned>(
    path: &Path,
    expected_sha256: &str,
) -> Result<T> {
    validate_digest(expected_sha256)?;
    let metadata = fs::metadata(path).map_err(|error| {
        shell_error(ErrorId::HostPackInvalid, "pack manifest is missing").caused_by(error)
    })?;
    if metadata.len() == 0 || metadata.len() > MAX_PACK_MANIFEST_BYTES {
        return Err(shell_error(
            ErrorId::HostPackInvalid,
            "pack manifest has invalid bounds",
        ));
    }
    if sha256_file(path)? != expected_sha256.to_ascii_lowercase() {
        return Err(shell_error(
            ErrorId::HostPackInvalid,
            "pack manifest differs from signed layer inventory",
        ));
    }
    serde_json::from_slice(
        &fs::read(path).map_err(|error| RnApkError::io("cannot read pack manifest", error))?,
    )
    .map_err(|error| {
        shell_error(ErrorId::HostPackInvalid, "pack manifest JSON is invalid").caused_by(error)
    })
}

fn copy_metro_resources(source: &Path, destination: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .min_depth(1)
    {
        let entry = entry.map_err(|error| {
            shell_error(
                ErrorId::ShellAssemblyFailed,
                "cannot walk Metro assets for shell packaging",
            )
            .caused_by(error)
        })?;
        let relative = entry.path().strip_prefix(source).map_err(|_| {
            shell_error(
                ErrorId::InternalInvariant,
                "Metro asset walker escaped its root",
            )
        })?;
        validate_relative(relative)?;
        let output = destination.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&output)
                .map_err(|error| RnApkError::io("cannot create Metro resource directory", error))?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    RnApkError::io("cannot create Metro resource parent", error)
                })?;
            }
            fs::copy(entry.path(), output)
                .map_err(|error| RnApkError::io("cannot copy Metro resource", error))?;
        } else {
            return Err(shell_error(
                ErrorId::ShellAssemblyFailed,
                "Metro resources may contain only regular files/directories",
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
enum EntrySource {
    Base { apk: PathBuf, name: String },
    File(PathBuf),
}

fn assemble(
    base_apk: &Path,
    host_pack: &HostPackPayloadManifest,
    host_pack_root: &Path,
    capabilities: &[(&CapabilityInput, CapabilityPayloadManifest)],
    metro_bundle: &Path,
    output: &Path,
) -> Result<usize> {
    let mut sources = BTreeMap::new();
    let mut base = ZipArchive::new(
        File::open(base_apk)
            .map_err(|error| RnApkError::io("cannot open aapt2 base APK", error))?,
    )
    .map_err(|error| {
        shell_error(ErrorId::ShellAssemblyFailed, "aapt2 base APK is invalid").caused_by(error)
    })?;
    if base.is_empty() || base.len() > MAX_APK_ENTRIES {
        return Err(shell_error(
            ErrorId::ShellAssemblyFailed,
            "aapt2 base APK has invalid entry bounds",
        ));
    }
    for index in 0..base.len() {
        let entry = base.by_index(index).map_err(zip_error)?;
        let name = entry.name().to_string();
        if entry.enclosed_name().is_none() {
            return Err(shell_error(
                ErrorId::ShellAssemblyFailed,
                "aapt2 base APK contains an unsafe entry",
            ));
        }
        if entry.is_dir() || name.starts_with("META-INF/") {
            continue;
        }
        if sources
            .insert(
                name.clone(),
                EntrySource::Base {
                    apk: base_apk.to_path_buf(),
                    name,
                },
            )
            .is_some()
        {
            return Err(shell_error(
                ErrorId::ShellAssemblyFailed,
                "aapt2 base APK contains a duplicate entry",
            ));
        }
    }
    add_pack_sources(&mut sources, host_pack_root, &host_pack.entries)?;
    for (input, capability) in capabilities {
        add_pack_sources(&mut sources, &input.root, &capability.entries)?;
    }
    if sources
        .insert(
            "assets/index.android.bundle".into(),
            EntrySource::File(metro_bundle.to_path_buf()),
        )
        .is_some()
    {
        return Err(shell_error(
            ErrorId::HostPackInvalid,
            "HostPack attempts to replace the project Metro bundle",
        ));
    }
    let parent = output
        .parent()
        .ok_or_else(|| shell_error(ErrorId::ShellAssemblyFailed, "shell APK has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create shell APK parent", error))?;
    let temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create shell APK staging file", error))?;
    let mut writer = ZipWriter::new(
        temporary
            .reopen()
            .map_err(|error| RnApkError::io("cannot reopen shell APK staging", error))?,
    );
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o644);
    for (name, source) in &sources {
        writer.start_file(name, options).map_err(zip_error)?;
        match source {
            EntrySource::Base { apk, name } => {
                let mut archive = ZipArchive::new(
                    File::open(apk)
                        .map_err(|error| RnApkError::io("cannot reopen aapt2 base APK", error))?,
                )
                .map_err(zip_error)?;
                let mut entry = archive.by_name(name).map_err(zip_error)?;
                if entry.size() > MAX_ENTRY_BYTES {
                    return Err(shell_error(
                        ErrorId::ShellAssemblyFailed,
                        "aapt2 base APK entry exceeds shell limit",
                    ));
                }
                std::io::copy(&mut entry, &mut writer)
                    .map_err(|error| RnApkError::io("cannot copy aapt2 APK entry", error))?;
            }
            EntrySource::File(path) => {
                let mut file = File::open(path)
                    .map_err(|error| RnApkError::io("cannot open shell APK input", error))?;
                std::io::copy(&mut file, &mut writer)
                    .map_err(|error| RnApkError::io("cannot copy shell APK input", error))?;
            }
        }
    }
    writer.finish().map_err(zip_error)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync shell APK", error))?;
    temporary
        .persist(output)
        .map_err(|error| RnApkError::io("cannot publish shell APK", error.error))?;
    Ok(sources.len())
}

fn add_pack_sources(
    output: &mut BTreeMap<String, EntrySource>,
    root: &Path,
    entries: &[PackEntry],
) -> Result<()> {
    for entry in entries {
        let source = safe_join(root, &entry.source)?;
        if output
            .insert(entry.destination.clone(), EntrySource::File(source))
            .is_some()
        {
            return Err(shell_error(
                ErrorId::HostPackInvalid,
                format!("duplicate shell APK destination {}", entry.destination),
            ));
        }
    }
    Ok(())
}

fn verify_abi_coverage(apk: &Path, abis: &[String]) -> Result<()> {
    let mut archive = ZipArchive::new(
        File::open(apk).map_err(|error| RnApkError::io("cannot open shell APK", error))?,
    )
    .map_err(zip_error)?;
    let mut covered = BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(zip_error)?;
        if let Some((abi, file)) = entry
            .name()
            .strip_prefix("lib/")
            .and_then(|tail| tail.split_once('/'))
            && file.ends_with(".so")
        {
            covered.insert(abi.to_string());
        }
    }
    if abis.iter().any(|abi| !covered.contains(abi)) {
        return Err(shell_error(
            ErrorId::NativeCoverageInvalid,
            "HostPack does not provide native runtime libraries for every requested ABI",
        ));
    }
    Ok(())
}

fn android_manifest(plan: &ShellPlan) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\" package=\"{}\"><uses-sdk android:minSdkVersion=\"{}\" android:targetSdkVersion=\"{}\"/><uses-permission android:name=\"android.permission.INTERNET\"/><application android:name=\"{}\" android:label=\"@string/app_name\" android:extractNativeLibs=\"false\"><meta-data android:name=\"{}\" android:value=\"{}\"/><activity android:name=\"{}\" android:exported=\"true\"><intent-filter><action android:name=\"android.intent.action.MAIN\"/><category android:name=\"android.intent.category.LAUNCHER\"/></intent-filter></activity></application></manifest>\n",
        xml_escape(&plan.app.application_id),
        plan.min_sdk,
        plan.target_sdk,
        xml_escape(&plan.application_class),
        xml_escape(&plan.component_metadata_key),
        xml_escape(&plan.component_name),
        xml_escape(&plan.activity_class),
    )
}

fn values_xml(plan: &ShellPlan) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources><string name=\"app_name\">{}</string></resources>\n",
        xml_escape(&plan.app.label)
    )
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn validate_digest(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Err(shell_error(
            ErrorId::HostPackInvalid,
            "HostPack contains an invalid SHA-256 digest",
        ))
    } else {
        Ok(())
    }
}

fn shell_error(id: ErrorId, summary: impl Into<String>) -> RnApkError {
    RnApkError::new(id, ErrorCategory::Android, summary)
}

fn zip_error(error: impl std::fmt::Display) -> RnApkError {
    shell_error(
        ErrorId::ShellAssemblyFailed,
        "shell APK ZIP operation failed",
    )
    .caused_by(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rn_apk_project::model::{ShellAppConfig, ShellCapabilityPlan};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn write_base_apk(path: &Path) {
        let mut writer = ZipWriter::new(File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("AndroidManifest.xml", options).unwrap();
        writer.write_all(b"binary manifest").unwrap();
        writer.start_file("resources.arsc", options).unwrap();
        writer.write_all(b"resources").unwrap();
        writer.finish().unwrap();
    }

    fn pack_entry(root: &Path, source: &str, destination: &str, bytes: &[u8]) -> PackEntry {
        let path = root.join(source);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        PackEntry {
            source: source.into(),
            destination: destination.into(),
            sha256: sha256_file(&path).unwrap(),
            size: bytes.len() as u64,
        }
    }

    #[test]
    fn direct_shell_pipeline_uses_aapt2_and_runtime_inventory_without_gradle() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base.apk");
        write_base_apk(&base);
        let fake = temp.path().join("aapt2");
        fs::write(
            &fake,
            format!(
                "#!/bin/sh\nmode=$1\nout=\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"-o\" ]; then shift; out=$1; fi; shift; done\nif [ \"$mode\" = compile ]; then printf compiled > \"$out\"; else /bin/cp '{}' \"$out\"; fi\n",
                base.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        let host_root = temp.path().join("hostpack");
        fs::create_dir(&host_root).unwrap();
        let host = HostPackPayloadManifest {
            schema: HOSTPACK_SCHEMA.into(),
            profile_id: "rn-076-hermes".into(),
            runtime_abi_sha256: "a".repeat(64),
            schema_version: 1,
            entries: vec![
                pack_entry(
                    &host_root,
                    "dex/classes.dex",
                    "classes.dex",
                    b"dex\n035\0host",
                ),
                pack_entry(
                    &host_root,
                    "lib/arm64-v8a/libreact.so",
                    "lib/arm64-v8a/libreact.so",
                    b"ELF host",
                ),
            ],
        };
        let host_manifest = host_root.join("manifest.json");
        fs::write(&host_manifest, serde_json::to_vec(&host).unwrap()).unwrap();
        let runtime = runtime_inventory_digest(&host, std::iter::empty()).unwrap();
        let metro = temp.path().join("index.android.bundle");
        fs::write(&metro, b"bundle").unwrap();
        let metro_assets = temp.path().join("metro-assets");
        fs::create_dir(&metro_assets).unwrap();
        let android_jar = temp.path().join("android.jar");
        fs::write(&android_jar, b"android").unwrap();
        let output = temp.path().join("out.apk");
        let result = ShellEngine::default()
            .build(
                &ShellBuildSpec {
                    aapt2: ExecutablePath::new(fake).unwrap(),
                    android_jar,
                    host_pack_root: host_root,
                    host_pack_manifest: host_manifest.clone(),
                    expected_host_pack_manifest_sha256: sha256_file(&host_manifest).unwrap(),
                    capabilities: Vec::new(),
                    metro_bundle: metro,
                    metro_assets,
                    staging: temp.path().join("staging"),
                    output: output.clone(),
                    plan: ShellPlan {
                        host_pack_id: host.profile_id.clone(),
                        host_pack_layer_id: "host-layer".into(),
                        runtime_abi_sha256: host.runtime_abi_sha256.clone(),
                        schema_version: 1,
                        application_class: "dev.rnapk.host.MainApplication".into(),
                        activity_class: "dev.rnapk.host.MainActivity".into(),
                        component_metadata_key: "dev.rnapk.component".into(),
                        component_name: "Fixture".into(),
                        compile_sdk: 35,
                        build_tools: "35.0.0".into(),
                        min_sdk: 24,
                        target_sdk: 35,
                        capabilities: Vec::<ShellCapabilityPlan>::new(),
                        signing_runtime_layer_id: Some("signing".into()),
                        reference_inventory_sha256: runtime.clone(),
                        app: ShellAppConfig {
                            application_id: "dev.rnapk.fixture".into(),
                            version_code: 1,
                            version_name: "1.0".into(),
                            label: "Fixture".into(),
                        },
                    },
                    abis: vec!["arm64-v8a".into()],
                },
                &CancellationToken::default(),
            )
            .unwrap();
        assert_eq!(result.runtime_inventory_sha256, runtime);
        assert_eq!(result.apk_sha256, sha256_file(&output).unwrap());
        validate_apk(&output, true).unwrap();
    }

    #[test]
    fn unknown_runtime_destination_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let entry = pack_entry(temp.path(), "bad", "AndroidManifest.xml", b"replace");
        assert_eq!(
            validate_pack_entries(temp.path(), &[entry], &["arm64-v8a".into()])
                .unwrap_err()
                .id,
            ErrorId::HostPackInvalid
        );
    }
}
