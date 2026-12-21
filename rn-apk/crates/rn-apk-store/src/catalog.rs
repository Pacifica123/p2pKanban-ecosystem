use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use fs2::FileExt;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::validate_relative;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

const CATALOG_DOMAIN: &[u8] = b"rn-apk.catalog/v1\0";
const TRUST_ROTATION_DOMAIN: &[u8] = b"rn-apk.trust-rotation/v1\0";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayerKind {
    Node,
    Npm,
    Pnpm,
    Yarn,
    Jdk,
    Gradle,
    AndroidPlatform,
    AndroidBuildTools,
    GradleProbe,
    Bundletool,
    Ndk,
    Cmake,
    HostPack,
    CapabilityPack,
    SigningRuntime,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArchiveFormat {
    TarGz,
    TarXz,
    Zip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveSource {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub format: ArchiveFormat,
    #[serde(default)]
    pub allowed_redirect_hosts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayerFile {
    pub path: String,
    pub sha256: String,
    pub mode: u32,
    pub size: u64,
    #[serde(default)]
    pub kind: LayerEntryKind,
    #[serde(default)]
    pub link_target: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayerEntryKind {
    #[default]
    File,
    Symlink,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExposePath {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LicenseRequirement {
    pub id: String,
    pub text_sha256: String,
    pub acceptance_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SmokeCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub expected_stdout_contains: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LayerManifest {
    pub id: String,
    pub kind: LayerKind,
    pub version: String,
    pub platform: String,
    pub archive: ArchiveSource,
    pub files: Vec<LayerFile>,
    #[serde(default)]
    pub expose: Vec<ExposePath>,
    #[serde(default)]
    pub entrypoints: BTreeMap<String, String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub license: Option<LicenseRequirement>,
    #[serde(default)]
    pub smoke: Option<SmokeCommand>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub schema: String,
    pub sequence: u64,
    pub valid_until_unix: u64,
    #[serde(default)]
    pub compatibility: Vec<CompatibilityProfile>,
    #[serde(default)]
    pub gradle_wrapper_jars: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub host_packs: Vec<HostPackProfile>,
    pub layers: Vec<LayerManifest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostArchitecture {
    Legacy,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostJsEngine {
    Hermes,
    Jsc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostCapability {
    pub id: String,
    pub version: String,
    pub layer_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostPackProfile {
    pub id: String,
    pub layer_id: String,
    pub platform: String,
    pub react_native: String,
    pub runtime_abi_sha256: String,
    pub architecture: HostArchitecture,
    pub js_engine: HostJsEngine,
    #[serde(default)]
    pub bytecode_abi: Option<String>,
    pub schema_version: u32,
    pub application_class: String,
    pub activity_class: String,
    pub component_metadata_key: String,
    pub compile_sdk: u32,
    pub build_tools: String,
    pub min_sdk: u32,
    pub max_target_sdk: u32,
    pub abis: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<HostCapability>,
    #[serde(default)]
    pub signing_runtime_layer_id: Option<String>,
    pub reference_inventory_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompatibilityProfile {
    pub id: String,
    pub react_native: String,
    pub node: String,
    pub jdk: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub package_managers: BTreeMap<String, String>,
    #[serde(default)]
    pub default_build_tools: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_build_tools: Vec<String>,
    #[serde(default)]
    pub default_compile_sdk: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ndk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_cmake: Option<String>,
    #[serde(default)]
    pub gradle_probe: Option<String>,
    #[serde(default)]
    pub bundletool: Option<String>,
}

impl Catalog {
    pub fn layer(&self, id: &str) -> Option<&LayerManifest> {
        self.layers.iter().find(|layer| layer.id == id)
    }

    pub fn resolve(
        &self,
        kind: LayerKind,
        version: &str,
        platform: &str,
    ) -> Result<&LayerManifest> {
        let mut matches = self.layers.iter().filter(|layer| {
            layer.kind == kind && layer.version == version && layer.platform == platform
        });
        let first = matches.next().ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogLayerMissing,
                ErrorCategory::Toolchain,
                format!("catalog has no {kind:?} {version} for {platform}"),
            )
        })?;
        if matches.next().is_some() {
            return Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("catalog contains duplicate {kind:?} {version} for {platform}"),
            ));
        }
        Ok(first)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != "rn-apk.catalog/v1" {
            return Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("unsupported catalog schema {}", self.schema),
            ));
        }
        let mut profile_ids = BTreeSet::new();
        for profile in &self.compatibility {
            if profile.id.is_empty() || !profile_ids.insert(&profile.id) {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    "compatibility profile IDs must be non-empty and unique",
                ));
            }
            let package_managers_valid = profile.package_managers.iter().all(|(name, version)| {
                matches!(name.as_str(), "npm" | "pnpm" | "yarn") && is_exact_version(version)
            });
            let mut additional_build_tools = BTreeSet::new();
            let additional_build_tools_valid =
                profile.additional_build_tools.iter().all(|version| {
                    is_exact_version(version)
                        && additional_build_tools.insert(version)
                        && profile.default_build_tools.as_ref() != Some(version)
                });
            if profile.react_native.is_empty()
                || !is_exact_version(&profile.node)
                || !is_exact_version(&profile.jdk)
                || !package_managers_valid
                || profile
                    .default_build_tools
                    .as_deref()
                    .is_some_and(|version| !is_exact_version(version))
                || !additional_build_tools_valid
                || profile
                    .default_ndk
                    .as_deref()
                    .is_some_and(|version| !is_exact_version(version))
                || profile
                    .default_cmake
                    .as_deref()
                    .is_some_and(|version| !is_exact_version(version))
                || profile
                    .gradle_probe
                    .as_deref()
                    .is_some_and(|version| !is_exact_version(version))
                || profile
                    .bundletool
                    .as_deref()
                    .is_some_and(|version| !is_exact_version(version))
                || profile.default_compile_sdk == Some(0)
            {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!(
                        "compatibility profile {} has non-exact tool versions",
                        profile.id
                    ),
                ));
            }
        }
        for (version, digests) in &self.gradle_wrapper_jars {
            if !is_exact_version(version) || digests.is_empty() {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("Gradle {version} Wrapper JAR trust set is invalid"),
                ));
            }
            for digest in digests {
                validate_digest(digest)?;
            }
        }
        let mut host_pack_ids = BTreeSet::new();
        for host_pack in &self.host_packs {
            if host_pack.id.is_empty()
                || !host_pack_ids.insert(&host_pack.id)
                || host_pack.platform.is_empty()
                || !is_exact_version(&host_pack.react_native)
                || host_pack.schema_version == 0
                || !is_java_identifier(&host_pack.application_class)
                || !is_java_identifier(&host_pack.activity_class)
                || !is_java_identifier(&host_pack.component_metadata_key)
                || host_pack.compile_sdk == 0
                || !is_exact_version(&host_pack.build_tools)
                || host_pack.min_sdk == 0
                || host_pack.max_target_sdk < host_pack.min_sdk
                || host_pack.abis.is_empty()
            {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!(
                        "HostPack profile {} has invalid exact coordinates",
                        host_pack.id
                    ),
                ));
            }
            validate_digest(&host_pack.runtime_abi_sha256)?;
            validate_digest(&host_pack.reference_inventory_sha256)?;
            let mut abis = BTreeSet::new();
            for abi in &host_pack.abis {
                if !matches!(abi.as_str(), "arm64-v8a" | "armeabi-v7a" | "x86" | "x86_64")
                    || !abis.insert(abi)
                {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("HostPack {} has an invalid ABI set", host_pack.id),
                    ));
                }
            }
            if host_pack.js_engine == HostJsEngine::Hermes
                && host_pack.bytecode_abi.as_deref().is_none_or(str::is_empty)
            {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("Hermes HostPack {} has no bytecode ABI", host_pack.id),
                ));
            }
            let mut capabilities = BTreeSet::new();
            for capability in &host_pack.capabilities {
                if capability.id.is_empty()
                    || !is_exact_version(&capability.version)
                    || !capabilities.insert((&capability.id, &capability.version))
                {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!(
                            "HostPack {} has invalid capability coordinates",
                            host_pack.id
                        ),
                    ));
                }
            }
        }
        let mut ids = BTreeSet::new();
        let mut coordinates = BTreeSet::new();
        for layer in &self.layers {
            if layer.id.is_empty()
                || layer.platform.is_empty()
                || !is_exact_version(&layer.version)
                || !ids.insert(layer.id.clone())
            {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!(
                        "layer IDs/platforms must be non-empty and versions exact; offending layer: {}",
                        layer.id
                    ),
                ));
            }
            if !coordinates.insert((
                layer.kind.clone(),
                layer.version.clone(),
                layer.platform.clone(),
            )) {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!(
                        "catalog repeats {:?} {} for {}",
                        layer.kind, layer.version, layer.platform
                    ),
                ));
            }
            let archive_url = url::Url::parse(&layer.archive.url).map_err(|error| {
                RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("layer {} has an invalid archive URL", layer.id),
                )
                .caused_by(error)
            })?;
            if !archive_url.username().is_empty()
                || archive_url.password().is_some()
                || !matches!(archive_url.scheme(), "https" | "http" | "file")
            {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("layer {} has a forbidden archive URL", layer.id),
                ));
            }
            validate_digest(&layer.archive.sha256)?;
            for host in &layer.archive.allowed_redirect_hosts {
                if host.is_empty() || host.contains('/') || host.contains('@') || host.contains(':')
                {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("layer {} has an invalid redirect host", layer.id),
                    ));
                }
            }
            if layer.archive.size == 0 {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("layer {} has a zero archive size", layer.id),
                ));
            }
            let mut paths = BTreeSet::new();
            for file in &layer.files {
                validate_relative(Path::new(&file.path)).map_err(|error| {
                    RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("layer {} contains unsafe inventory path", layer.id),
                    )
                    .caused_by(error)
                })?;
                if !paths.insert(file.path.clone()) {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("layer {} repeats inventory path {}", layer.id, file.path),
                    ));
                }
                validate_digest(&file.sha256)?;
                if file.mode & 0o7000 != 0 || file.mode & !0o777 != 0 {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("layer {} has unsafe mode for {}", layer.id, file.path),
                    ));
                }
                match file.kind {
                    LayerEntryKind::File if file.link_target.is_some() => {
                        return Err(RnApkError::new(
                            ErrorId::CatalogInvalid,
                            ErrorCategory::Toolchain,
                            format!("regular file {} declares a symlink target", file.path),
                        ));
                    }
                    LayerEntryKind::Symlink => {
                        let target = file.link_target.as_deref().ok_or_else(|| {
                            RnApkError::new(
                                ErrorId::CatalogInvalid,
                                ErrorCategory::Toolchain,
                                format!("symlink {} has no target", file.path),
                            )
                        })?;
                        validate_safe_link_target(Path::new(&file.path), Path::new(target))?;
                    }
                    LayerEntryKind::File => {}
                }
            }
            for expose in &layer.expose {
                validate_expose_source(Path::new(&expose.from))?;
                validate_relative(Path::new(&expose.to))?;
            }
            for (name, path) in &layer.entrypoints {
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("layer {} has an invalid entrypoint name", layer.id),
                    ));
                }
                validate_relative(Path::new(path))?;
                if !paths.contains(path) {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!(
                            "layer {} entrypoint {name} is absent from inventory",
                            layer.id
                        ),
                    ));
                }
            }
            if let Some(smoke) = &layer.smoke {
                validate_relative(Path::new(&smoke.program))?;
                let program = layer
                    .files
                    .iter()
                    .find(|file| file.path == smoke.program)
                    .ok_or_else(|| {
                        RnApkError::new(
                            ErrorId::CatalogInvalid,
                            ErrorCategory::Toolchain,
                            format!("layer {} smoke program is absent from inventory", layer.id),
                        )
                    })?;
                if program.kind != LayerEntryKind::File || program.mode & 0o111 == 0 {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("layer {} smoke program is not executable", layer.id),
                    ));
                }
            }
            if let Some(license) = &layer.license {
                if license.id.is_empty()
                    || !license.id.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
                {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!("layer {} has an invalid license ID", layer.id),
                    ));
                }
                validate_digest(&license.text_sha256)?;
            }
        }
        for layer in &self.layers {
            for dependency in &layer.dependencies {
                if !ids.contains(dependency) {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!(
                            "layer {} references missing dependency {dependency}",
                            layer.id
                        ),
                    ));
                }
            }
        }
        for host_pack in &self.host_packs {
            let layer = self.layer(&host_pack.layer_id).ok_or_else(|| {
                RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("HostPack {} references a missing layer", host_pack.id),
                )
            })?;
            if layer.kind != LayerKind::HostPack || layer.platform != host_pack.platform {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("HostPack {} layer kind/platform is invalid", host_pack.id),
                ));
            }
            for capability in &host_pack.capabilities {
                if !self.layer(&capability.layer_id).is_some_and(|layer| {
                    layer.kind == LayerKind::CapabilityPack
                        && layer.version == capability.version
                        && layer.platform == host_pack.platform
                }) {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        format!(
                            "HostPack {} capability {} is not bound to a matching layer",
                            host_pack.id, capability.id
                        ),
                    ));
                }
            }
            if let Some(layer_id) = &host_pack.signing_runtime_layer_id
                && !self.layer(layer_id).is_some_and(|layer| {
                    layer.kind == LayerKind::SigningRuntime && layer.platform == host_pack.platform
                })
            {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("HostPack {} signing runtime is invalid", host_pack.id),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedCatalog {
    pub payload: Catalog,
    pub key_id: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustRoot {
    pub schema: String,
    #[serde(default)]
    pub root_id: String,
    #[serde(default)]
    pub sequence: u64,
    pub minimum_sequence: u64,
    #[serde(default = "default_signature_threshold")]
    pub threshold: u8,
    pub keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyedSignature {
    pub key_id: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustRotation {
    pub schema: String,
    pub root_id: String,
    pub sequence: u64,
    pub valid_from_unix: u64,
    pub valid_until_unix: u64,
    pub previous_trust_sha256: String,
    pub minimum_catalog_sequence: u64,
    pub threshold: u8,
    pub keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedTrustRotation {
    pub payload: TrustRotation,
    pub signatures: Vec<KeyedSignature>,
}

fn default_signature_threshold() -> u8 {
    1
}

impl TrustRoot {
    pub fn fingerprint(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|error| {
            RnApkError::new(
                ErrorId::Serialization,
                ErrorCategory::Internal,
                "cannot serialize catalog trust root",
            )
            .caused_by(error)
        })?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }
}

pub struct CatalogVerifier {
    trust: TrustRoot,
}

impl CatalogVerifier {
    pub fn new(trust: TrustRoot) -> Result<Self> {
        let supported = trust.schema == "rn-apk.trust/v1"
            || (trust.schema == "rn-apk.trust/v2"
                && !trust.root_id.is_empty()
                && trust.sequence > 0);
        if !supported
            || trust.keys.is_empty()
            || trust.threshold == 0
            || usize::from(trust.threshold) > trust.keys.len()
            || trust
                .keys
                .iter()
                .any(|(id, key)| id.is_empty() || parse_verifying_key(key).is_err())
        {
            return Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                "trust root schema, threshold, or public keys are invalid",
            ));
        }
        Ok(Self { trust })
    }

    pub fn verify_bytes(&self, bytes: &[u8], now_unix: u64) -> Result<Catalog> {
        let signed: SignedCatalog = serde_json::from_slice(bytes).map_err(|error| {
            RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                "signed catalog JSON is invalid",
            )
            .caused_by(error)
        })?;
        self.verify(&signed, now_unix)
    }

    pub fn verify(&self, signed: &SignedCatalog, now_unix: u64) -> Result<Catalog> {
        signed.payload.validate()?;
        if signed.payload.sequence < self.trust.minimum_sequence {
            return Err(RnApkError::new(
                ErrorId::CatalogDowngrade,
                ErrorCategory::Toolchain,
                format!(
                    "catalog sequence {} is below trusted minimum {}",
                    signed.payload.sequence, self.trust.minimum_sequence
                ),
            ));
        }
        if signed.payload.valid_until_unix < now_unix {
            return Err(RnApkError::new(
                ErrorId::CatalogExpired,
                ErrorCategory::Toolchain,
                "catalog validity window has expired",
            ));
        }
        let key = self.trust.keys.get(&signed.key_id).ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogSignatureInvalid,
                ErrorCategory::Toolchain,
                format!("catalog key {} is not trusted", signed.key_id),
            )
        })?;
        let key_bytes = decode_base64(key, "catalog public key")?;
        let key_array: [u8; 32] = key_bytes.try_into().map_err(|_| {
            RnApkError::new(
                ErrorId::CatalogSignatureInvalid,
                ErrorCategory::Toolchain,
                "catalog public key must contain exactly 32 bytes",
            )
        })?;
        let verifying_key = VerifyingKey::from_bytes(&key_array).map_err(|error| {
            RnApkError::new(
                ErrorId::CatalogSignatureInvalid,
                ErrorCategory::Toolchain,
                "catalog public key is invalid",
            )
            .caused_by(error)
        })?;
        let signature_bytes = decode_base64(&signed.signature, "catalog signature")?;
        let signature = Signature::from_slice(&signature_bytes).map_err(|error| {
            RnApkError::new(
                ErrorId::CatalogSignatureInvalid,
                ErrorCategory::Toolchain,
                "catalog signature has an invalid length",
            )
            .caused_by(error)
        })?;
        verifying_key
            .verify(&catalog_signing_bytes(&signed.payload)?, &signature)
            .map_err(|error| {
                RnApkError::new(
                    ErrorId::CatalogSignatureInvalid,
                    ErrorCategory::Toolchain,
                    "catalog signature verification failed",
                )
                .caused_by(error)
            })?;
        Ok(signed.payload.clone())
    }

    pub fn trust_fingerprint(&self) -> Result<String> {
        self.trust.fingerprint()
    }

    pub fn apply_rotation(&self, signed: &SignedTrustRotation, now_unix: u64) -> Result<TrustRoot> {
        let payload = &signed.payload;
        if payload.schema != "rn-apk.trust-rotation/v1"
            || payload.root_id.is_empty()
            || payload.sequence <= self.trust.sequence
            || (self.trust.schema == "rn-apk.trust/v2" && payload.root_id != self.trust.root_id)
            || payload.valid_from_unix > now_unix
            || payload.valid_until_unix < now_unix
            || payload.valid_until_unix < payload.valid_from_unix
            || payload.minimum_catalog_sequence < self.trust.minimum_sequence
            || payload.threshold == 0
            || usize::from(payload.threshold) > payload.keys.len()
            || payload.keys.is_empty()
            || payload
                .keys
                .iter()
                .any(|(id, key)| id.is_empty() || parse_verifying_key(key).is_err())
        {
            return Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                "catalog trust rotation payload is invalid",
            ));
        }
        validate_digest(&payload.previous_trust_sha256)?;
        if payload.previous_trust_sha256 != self.trust.fingerprint()? {
            return Err(RnApkError::new(
                ErrorId::CatalogDowngrade,
                ErrorCategory::Toolchain,
                "catalog trust rotation does not continue the active root",
            ));
        }
        let message = trust_rotation_signing_bytes(payload)?;
        let mut valid_signers = BTreeSet::new();
        for candidate in &signed.signatures {
            if !valid_signers.insert(&candidate.key_id) {
                continue;
            }
            let Some(encoded_key) = self.trust.keys.get(&candidate.key_id) else {
                continue;
            };
            let key = parse_verifying_key(encoded_key)?;
            let signature = parse_signature(&candidate.signature, "trust rotation signature")?;
            if key.verify(&message, &signature).is_err() {
                valid_signers.remove(&candidate.key_id);
            }
        }
        if valid_signers.len() < usize::from(self.trust.threshold) {
            return Err(RnApkError::new(
                ErrorId::CatalogSignatureInvalid,
                ErrorCategory::Toolchain,
                format!(
                    "catalog trust rotation has {} valid signer(s); {} required",
                    valid_signers.len(),
                    self.trust.threshold
                ),
            ));
        }
        Ok(TrustRoot {
            schema: "rn-apk.trust/v2".into(),
            root_id: payload.root_id.clone(),
            sequence: payload.sequence,
            minimum_sequence: payload.minimum_catalog_sequence,
            threshold: payload.threshold,
            keys: payload.keys.clone(),
        })
    }
}

pub fn trust_rotation_signing_bytes(rotation: &TrustRotation) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(rotation).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize catalog trust rotation",
        )
        .caused_by(error)
    })?;
    let mut message = Vec::with_capacity(TRUST_ROTATION_DOMAIN.len() + payload.len());
    message.extend_from_slice(TRUST_ROTATION_DOMAIN);
    message.extend_from_slice(&payload);
    Ok(message)
}

fn parse_verifying_key(value: &str) -> Result<VerifyingKey> {
    let bytes = decode_base64(value, "catalog public key")?;
    let array: [u8; 32] = bytes.try_into().map_err(|_| {
        RnApkError::new(
            ErrorId::CatalogSignatureInvalid,
            ErrorCategory::Toolchain,
            "catalog public key must contain exactly 32 bytes",
        )
    })?;
    VerifyingKey::from_bytes(&array).map_err(|error| {
        RnApkError::new(
            ErrorId::CatalogSignatureInvalid,
            ErrorCategory::Toolchain,
            "catalog public key is invalid",
        )
        .caused_by(error)
    })
}

fn parse_signature(value: &str, label: &str) -> Result<Signature> {
    Signature::from_slice(&decode_base64(value, label)?).map_err(|error| {
        RnApkError::new(
            ErrorId::CatalogSignatureInvalid,
            ErrorCategory::Toolchain,
            format!("{label} has an invalid length"),
        )
        .caused_by(error)
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CatalogSequenceState {
    schema: String,
    highest_sequence: u64,
}

pub struct CatalogSequenceStore {
    root: std::path::PathBuf,
}

impl CatalogSequenceStore {
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self> {
        let root = data_root.as_ref().join("catalog-state");
        fs::create_dir_all(&root)
            .map_err(|error| RnApkError::io("cannot create catalog state directory", error))?;
        Ok(Self { root })
    }

    pub fn verify_and_record(
        &self,
        verifier: &CatalogVerifier,
        signed: &SignedCatalog,
        now_unix: u64,
    ) -> Result<Catalog> {
        let catalog = verifier.verify(signed, now_unix)?;
        let fingerprint = verifier.trust_fingerprint()?;
        let lock_path = self.root.join(format!("{fingerprint}.lock"));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|error| RnApkError::io("cannot open catalog sequence lock", error))?;
        lock.lock_exclusive()
            .map_err(|error| RnApkError::io("cannot lock catalog sequence state", error))?;
        let state_path = self.root.join(format!("{fingerprint}.json"));
        let previous = match fs::read(&state_path) {
            Ok(bytes) => {
                let state: CatalogSequenceState =
                    serde_json::from_slice(&bytes).map_err(|error| {
                        RnApkError::new(
                            ErrorId::CatalogInvalid,
                            ErrorCategory::Toolchain,
                            "local catalog sequence state is invalid",
                        )
                        .caused_by(error)
                    })?;
                if state.schema != "rn-apk.catalog-sequence/v1" {
                    return Err(RnApkError::new(
                        ErrorId::CatalogInvalid,
                        ErrorCategory::Toolchain,
                        "local catalog sequence state has an unsupported schema",
                    ));
                }
                Some(state.highest_sequence)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(RnApkError::io(
                    "cannot read local catalog sequence state",
                    error,
                ));
            }
        };
        if previous.is_some_and(|sequence| catalog.sequence < sequence) {
            return Err(RnApkError::new(
                ErrorId::CatalogDowngrade,
                ErrorCategory::Toolchain,
                format!(
                    "catalog sequence {} is below the locally observed sequence {}",
                    catalog.sequence,
                    previous.unwrap_or_default()
                ),
            ));
        }
        if previous.is_none_or(|sequence| catalog.sequence > sequence) {
            let state = CatalogSequenceState {
                schema: "rn-apk.catalog-sequence/v1".into(),
                highest_sequence: catalog.sequence,
            };
            let mut temporary = tempfile::NamedTempFile::new_in(&self.root)
                .map_err(|error| RnApkError::io("cannot create catalog state file", error))?;
            serde_json::to_writer_pretty(&mut temporary, &state).map_err(|error| {
                RnApkError::new(
                    ErrorId::Serialization,
                    ErrorCategory::Internal,
                    "cannot serialize catalog sequence state",
                )
                .caused_by(error)
            })?;
            temporary
                .write_all(b"\n")
                .map_err(|error| RnApkError::io("cannot finish catalog state file", error))?;
            temporary
                .as_file()
                .sync_all()
                .map_err(|error| RnApkError::io("cannot sync catalog sequence state", error))?;
            temporary.persist(&state_path).map_err(|error| {
                RnApkError::io("cannot publish catalog sequence state", error.error)
            })?;
            File::open(&self.root)
                .and_then(|directory| directory.sync_all())
                .map_err(|error| RnApkError::io("cannot sync catalog state directory", error))?;
        }
        drop(lock);
        Ok(catalog)
    }
}

pub fn catalog_signing_bytes(catalog: &Catalog) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(catalog).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize catalog for signature verification",
        )
        .caused_by(error)
    })?;
    let mut message = Vec::with_capacity(CATALOG_DOMAIN.len() + payload.len());
    message.extend_from_slice(CATALOG_DOMAIN);
    message.extend_from_slice(&payload);
    Ok(message)
}

fn decode_base64(value: &str, label: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .map_err(|error| {
            RnApkError::new(
                ErrorId::CatalogSignatureInvalid,
                ErrorCategory::Toolchain,
                format!("{label} is not valid base64"),
            )
            .caused_by(error)
        })
}

fn validate_expose_source(path: &Path) -> Result<()> {
    if path == Path::new(".") {
        Ok(())
    } else {
        validate_relative(path)
    }
}

fn validate_digest(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            format!("invalid SHA-256 digest {value}"),
        ));
    }
    Ok(())
}

fn is_exact_version(value: &str) -> bool {
    !value.is_empty()
        && !value.eq_ignore_ascii_case("latest")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'_' | b'-'))
}

fn is_java_identifier(value: &str) -> bool {
    let parts: Vec<_> = value.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|part| {
            let mut bytes = part.bytes();
            bytes
                .next()
                .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
                && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
}

pub fn validate_safe_link_target(link_path: &Path, target: &Path) -> Result<()> {
    if target.is_absolute() || target.as_os_str().is_empty() {
        return Err(RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            format!("unsafe symlink target {}", target.display()),
        ));
    }
    let mut depth = link_path
        .parent()
        .map(|path| path.components().count())
        .unwrap_or(0);
    for component in target.components() {
        match component {
            std::path::Component::Normal(_) => depth += 1,
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir if depth > 0 => depth -= 1,
            _ => {
                return Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!("symlink target escapes layer root: {}", target.display()),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn p14_profile_roundtrip_does_not_add_fields_to_signed_bytes() {
        let old = r#"{"id":"legacy","reactNative":"0.86.0","node":"22.23.1","jdk":"17.0.19","defaultBuildTools":"36.0.0","defaultCompileSdk":36,"gradleProbe":"1.0.0","bundletool":null}"#;
        let profile: CompatibilityProfile = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&profile).unwrap(), old);
    }

    fn signed(valid_until_unix: u64, sequence: u64) -> (SignedCatalog, TrustRoot) {
        let key = SigningKey::from_bytes(&[7_u8; 32]);
        let payload = Catalog {
            schema: "rn-apk.catalog/v1".into(),
            sequence,
            valid_until_unix,
            compatibility: Vec::new(),
            gradle_wrapper_jars: BTreeMap::new(),
            host_packs: Vec::new(),
            layers: Vec::new(),
        };
        let signature = key.sign(&catalog_signing_bytes(&payload).unwrap());
        (
            SignedCatalog {
                payload,
                key_id: "test".into(),
                signature: STANDARD.encode(signature.to_bytes()),
            },
            TrustRoot {
                schema: "rn-apk.trust/v1".into(),
                root_id: String::new(),
                sequence: 0,
                minimum_sequence: 4,
                threshold: 1,
                keys: BTreeMap::from([(
                    "test".into(),
                    STANDARD.encode(key.verifying_key().to_bytes()),
                )]),
            },
        )
    }

    #[test]
    fn root_exposure_is_allowed_without_relaxing_general_paths() {
        assert!(validate_expose_source(Path::new(".")).is_ok());
        assert!(validate_expose_source(Path::new("package")).is_ok());
        assert!(validate_expose_source(Path::new("")).is_err());
        assert!(validate_expose_source(Path::new("..")).is_err());
    }

    #[test]
    fn verifies_signature_expiry_and_rollback() {
        let (catalog, trust) = signed(2_000, 4);
        let verifier = CatalogVerifier::new(trust).unwrap();
        assert!(verifier.verify(&catalog, 1_999).is_ok());
        assert_eq!(
            verifier.verify(&catalog, 2_001).unwrap_err().id,
            ErrorId::CatalogExpired
        );

        let (old, trust) = signed(2_000, 3);
        assert_eq!(
            CatalogVerifier::new(trust)
                .unwrap()
                .verify(&old, 1_000)
                .unwrap_err()
                .id,
            ErrorId::CatalogDowngrade
        );
    }

    #[test]
    fn altered_payload_fails_signature() {
        let (mut catalog, trust) = signed(2_000, 4);
        catalog.payload.sequence = 5;
        assert_eq!(
            CatalogVerifier::new(trust)
                .unwrap()
                .verify(&catalog, 1_000)
                .unwrap_err()
                .id,
            ErrorId::CatalogSignatureInvalid
        );
    }

    #[test]
    fn locally_observed_sequence_cannot_roll_back() {
        let state = tempfile::tempdir().unwrap();
        let store = CatalogSequenceStore::open(state.path()).unwrap();
        let (newer, trust) = signed(2_000, 5);
        let verifier = CatalogVerifier::new(trust).unwrap();
        store.verify_and_record(&verifier, &newer, 1_000).unwrap();
        let (older, trust) = signed(2_000, 4);
        let verifier = CatalogVerifier::new(trust).unwrap();
        assert_eq!(
            store
                .verify_and_record(&verifier, &older, 1_000)
                .unwrap_err()
                .id,
            ErrorId::CatalogDowngrade
        );
    }

    #[test]
    fn trust_rotation_requires_threshold_and_chains_the_previous_root() {
        let (_, mut trust) = signed(2_000, 4);
        trust.schema = "rn-apk.trust/v2".into();
        trust.root_id = "release".into();
        trust.sequence = 7;
        let old_key = SigningKey::from_bytes(&[7_u8; 32]);
        let next_key = SigningKey::from_bytes(&[9_u8; 32]);
        let payload = TrustRotation {
            schema: "rn-apk.trust-rotation/v1".into(),
            root_id: "release".into(),
            sequence: 8,
            valid_from_unix: 900,
            valid_until_unix: 2_000,
            previous_trust_sha256: trust.fingerprint().unwrap(),
            minimum_catalog_sequence: 5,
            threshold: 1,
            keys: BTreeMap::from([(
                "next".into(),
                STANDARD.encode(next_key.verifying_key().to_bytes()),
            )]),
        };
        let signature = old_key.sign(&trust_rotation_signing_bytes(&payload).unwrap());
        let signed = SignedTrustRotation {
            payload,
            signatures: vec![KeyedSignature {
                key_id: "test".into(),
                signature: STANDARD.encode(signature.to_bytes()),
            }],
        };
        let rotated = CatalogVerifier::new(trust)
            .unwrap()
            .apply_rotation(&signed, 1_000)
            .unwrap();
        assert_eq!(rotated.sequence, 8);
        assert_eq!(rotated.minimum_sequence, 5);
        assert!(rotated.keys.contains_key("next"));

        let mut tampered = signed;
        tampered.payload.sequence = 9;
        assert_eq!(
            CatalogVerifier::new(rotated)
                .unwrap()
                .apply_rotation(&tampered, 1_000)
                .unwrap_err()
                .id,
            ErrorId::CatalogDowngrade
        );
    }
}
