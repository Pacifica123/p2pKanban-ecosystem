use rn_apk_core::config::{Engine, InstallPolicy, NetworkPolicy, SandboxPolicy};
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::sandbox::SandboxCapabilities;
use rn_apk_store::catalog::{Catalog, LayerKind};
use rn_apk_store::toolchain::ToolRequirement;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum Provenance {
    Exact,
    Derived,
    Probed,
    Assumed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fact<T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<T>,
    pub provenance: Provenance,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<PathBuf>,
}

impl<T> Fact<T> {
    pub fn exact(value: T, reason: impl Into<String>, source: impl Into<PathBuf>) -> Self {
        Self {
            value: Some(value),
            provenance: Provenance::Exact,
            reason: reason.into(),
            source: Some(source.into()),
        }
    }

    pub fn derived(value: T, reason: impl Into<String>, source: Option<PathBuf>) -> Self {
        Self {
            value: Some(value),
            provenance: Provenance::Derived,
            reason: reason.into(),
            source,
        }
    }

    pub fn unknown(reason: impl Into<String>) -> Self {
        Self {
            value: None,
            provenance: Provenance::Unknown,
            reason: reason.into(),
            source: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageManagerKind {
    Npm,
    Pnpm,
    Yarn,
}

impl PackageManagerKind {
    pub fn layer_kind(self) -> LayerKind {
        match self {
            Self::Npm => LayerKind::Npm,
            Self::Pnpm => LayerKind::Pnpm,
            Self::Yarn => LayerKind::Yarn,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageManagerFacts {
    pub kind: PackageManagerKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub lockfile: PathBuf,
    pub lock_sha256: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradleWrapperFacts {
    pub properties: PathBuf,
    pub wrapper_jar: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapper_jar_sha256: Option<String>,
    pub distribution_url: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distribution_sha256: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeMarkers {
    pub native_source: bool,
    pub cmake: bool,
    pub new_architecture: bool,
    #[serde(default)]
    pub evidence: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectFacts {
    pub schema: String,
    pub project_root: PathBuf,
    pub workspace_root: PathBuf,
    pub android_root: PathBuf,
    pub name: String,
    pub source_digest: String,
    pub package_manager: Fact<PackageManagerFacts>,
    pub react_native: Fact<String>,
    pub node_constraint: Fact<String>,
    pub gradle_wrapper: Fact<GradleWrapperFacts>,
    pub android_gradle_plugin: Fact<String>,
    pub compile_sdk: Fact<u32>,
    pub min_sdk: Fact<u32>,
    pub target_sdk: Fact<u32>,
    pub build_tools: Fact<String>,
    pub ndk: Fact<String>,
    pub cmake: Fact<String>,
    pub hermes_enabled: Fact<bool>,
    pub native: NativeMarkers,
    #[serde(default)]
    pub opaque_inputs: Vec<PathBuf>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Diagnostic {
    pub id: String,
    pub severity: DiagnosticSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnresolvedRequirement {
    pub id: String,
    pub reason: String,
    pub resolution: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JsPlan {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManagerFacts>,
    pub install_policy: InstallPolicy,
    pub entry_file: PathBuf,
    pub bundle_output: PathBuf,
    pub assets_output: PathBuf,
    pub hermes_enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellCapabilityPlan {
    pub id: String,
    pub version: String,
    pub layer_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellAppConfig {
    pub application_id: String,
    pub version_code: u32,
    pub version_name: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellPlan {
    pub host_pack_id: String,
    pub host_pack_layer_id: String,
    pub runtime_abi_sha256: String,
    pub schema_version: u32,
    pub application_class: String,
    pub activity_class: String,
    pub component_metadata_key: String,
    pub component_name: String,
    pub compile_sdk: u32,
    pub build_tools: String,
    pub min_sdk: u32,
    pub target_sdk: u32,
    #[serde(default)]
    pub capabilities: Vec<ShellCapabilityPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_runtime_layer_id: Option<String>,
    pub reference_inventory_sha256: String,
    pub app: ShellAppConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanBody {
    pub project_digest: String,
    pub project_name: String,
    pub project_root: PathBuf,
    pub workspace_root: PathBuf,
    pub android_root: PathBuf,
    pub engine: Engine,
    pub engine_reason: String,
    pub module: String,
    pub variant: String,
    pub abis: Vec<String>,
    pub network: NetworkPolicy,
    pub sandbox: SandboxPolicy,
    pub js: JsPlan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<ShellPlan>,
    pub tools: Vec<ToolRequirement>,
    pub unresolved: Vec<UnresolvedRequirement>,
    pub facts: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftPlan {
    pub schema: String,
    pub body: PlanBody,
    pub digest: String,
}

impl DraftPlan {
    pub fn new(body: PlanBody) -> Result<Self> {
        let digest = canonical_digest(&body)?;
        Ok(Self {
            schema: "rn-apk.draft-plan/v1".into(),
            body,
            digest,
        })
    }

    pub fn verify_digest(&self) -> Result<()> {
        if self.schema != "rn-apk.draft-plan/v1" || canonical_digest(&self.body)? != self.digest {
            return Err(RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Project,
                "DraftPlan schema or digest is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolvedTool {
    pub requirement: ToolRequirement,
    pub layer_id: String,
    pub archive_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapPlanBody {
    pub draft: DraftPlan,
    pub catalog_sequence: u64,
    pub catalog_digest: String,
    pub tools: Vec<ResolvedTool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapPlan {
    pub schema: String,
    pub body: BootstrapPlanBody,
    pub digest: String,
}

impl BootstrapPlan {
    pub fn new(body: BootstrapPlanBody) -> Result<Self> {
        body.draft.verify_digest()?;
        validate_digest(&body.catalog_digest)?;
        if body
            .draft
            .body
            .unresolved
            .iter()
            .any(|item| !probe_resolvable_requirement(&item.id))
        {
            return Err(RnApkError::new(
                ErrorId::PlanIncomplete,
                ErrorCategory::Project,
                "bootstrap plan contains a requirement that the Gradle probe cannot resolve",
            ));
        }
        for tool in &body.tools {
            validate_exact_version(&tool.requirement.version)?;
            validate_digest(&tool.archive_sha256)?;
        }
        validate_bootstrap_tool_bindings(&body.draft.body.tools, &body.tools)?;
        let digest = canonical_digest(&body)?;
        Ok(Self {
            schema: "rn-apk.bootstrap-plan/v1".into(),
            body,
            digest,
        })
    }

    pub fn verify_for_catalog(&self, catalog: &Catalog) -> Result<()> {
        if self.schema != "rn-apk.bootstrap-plan/v1" || canonical_digest(&self.body)? != self.digest
        {
            return Err(RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Project,
                "BootstrapPlan schema or digest is invalid",
            ));
        }
        self.body.draft.verify_digest()?;
        catalog.validate()?;
        validate_bootstrap_tool_bindings(&self.body.draft.body.tools, &self.body.tools)?;
        if self.body.catalog_sequence != catalog.sequence
            || self.body.catalog_digest != canonical_digest(catalog)?
        {
            return Err(RnApkError::new(
                ErrorId::CatalogDowngrade,
                ErrorCategory::Toolchain,
                "BootstrapPlan is bound to a different signed catalog snapshot",
            ));
        }
        verify_catalog_bindings(&self.body.draft.body, &self.body.tools, catalog)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbedAndroidFacts {
    pub module: String,
    pub variant: String,
    pub android_gradle_plugin: String,
    pub compile_sdk: u32,
    pub min_sdk: u32,
    pub target_sdk: u32,
    pub build_tools: String,
    #[serde(default)]
    pub ndk: Option<String>,
    #[serde(default)]
    pub cmake: Option<String>,
    #[serde(default)]
    pub hermes_enabled: Option<bool>,
    #[serde(default)]
    pub abi_filters: Vec<String>,
    pub assemble_task: String,
    #[serde(default)]
    pub bundle_task: Option<String>,
    pub has_single_apk: bool,
    pub has_universal_apk: bool,
    pub bundle_available: bool,
    pub native_build: bool,
    pub new_architecture: bool,
}

pub fn probe_resolvable_requirement(id: &str) -> bool {
    matches!(
        id,
        "ANDROID_GRADLE_PLUGIN_UNKNOWN"
            | "COMPILE_SDK_UNKNOWN"
            | "MIN_SDK_UNKNOWN"
            | "TARGET_SDK_UNKNOWN"
            | "BUILD_TOOLS_UNKNOWN"
            | "NDK_VERSION_UNKNOWN"
            | "CMAKE_VERSION_UNKNOWN"
            | "HERMES_MODE_UNKNOWN"
            | "COMPILE_SDK_AWAITING_PROBE"
            | "BUILD_TOOLS_AWAITING_PROBE"
            | "NDK_AWAITING_PROBE"
            | "CMAKE_AWAITING_PROBE"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinalPlanBody {
    pub draft_digest: String,
    pub plan: PlanBody,
    pub catalog_sequence: u64,
    pub catalog_digest: String,
    pub tools: Vec<ResolvedTool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinalPlan {
    pub schema: String,
    pub body: FinalPlanBody,
    pub digest: String,
}

impl FinalPlan {
    pub fn new(body: FinalPlanBody) -> Result<Self> {
        if !body.plan.unresolved.is_empty() {
            return Err(RnApkError::new(
                ErrorId::PlanIncomplete,
                ErrorCategory::Project,
                "cannot finalize a plan with unresolved requirements",
            ));
        }
        for tool in &body.tools {
            validate_exact_version(&tool.requirement.version)?;
            validate_digest(&tool.archive_sha256)?;
        }
        validate_final_structure(&body)?;
        let digest = canonical_digest(&body)?;
        Ok(Self {
            schema: "rn-apk.build-plan/v1".into(),
            body,
            digest,
        })
    }

    pub fn verify_digest(&self) -> Result<()> {
        if self.schema != "rn-apk.build-plan/v1" || canonical_digest(&self.body)? != self.digest {
            return Err(RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Project,
                "FinalPlan schema or digest is invalid",
            ));
        }
        validate_final_structure(&self.body)
    }

    pub fn verify_for_catalog(&self, catalog: &Catalog) -> Result<()> {
        self.verify_digest()?;
        catalog.validate()?;
        if self.body.catalog_sequence != catalog.sequence
            || self.body.catalog_digest != canonical_digest(catalog)?
        {
            return Err(RnApkError::new(
                ErrorId::CatalogDowngrade,
                ErrorCategory::Toolchain,
                "FinalPlan is bound to a different signed catalog snapshot",
            ));
        }
        verify_catalog_bindings(&self.body.plan, &self.body.tools, catalog)
    }
}

fn verify_catalog_bindings(
    plan: &PlanBody,
    tools: &[ResolvedTool],
    catalog: &Catalog,
) -> Result<()> {
    for tool in tools {
        let layer = catalog.layer(&tool.layer_id).ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogLayerMissing,
                ErrorCategory::Toolchain,
                format!("FinalPlan references missing layer {}", tool.layer_id),
            )
        })?;
        if layer.kind != tool.requirement.kind
            || layer.version != tool.requirement.version
            || layer.platform != tool.requirement.platform
            || !layer
                .archive
                .sha256
                .eq_ignore_ascii_case(&tool.archive_sha256)
        {
            return Err(RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Toolchain,
                format!(
                    "FinalPlan requirement no longer matches layer {}",
                    tool.layer_id
                ),
            ));
        }
        if tool.requirement.kind == LayerKind::Gradle {
            if !plan.facts.contains_key("gradleDistributionUrl") {
                return Err(RnApkError::new(
                    ErrorId::PlanInvalid,
                    ErrorCategory::Toolchain,
                    "FinalPlan has no Gradle Wrapper distribution URL",
                ));
            }
            // The URL is retained as authenticated project metadata, but execution uses the
            // catalog Gradle layer. URL aliases and mirrors are allowed; the binding below is
            // by exact version/digest plus the trusted Wrapper JAR digest.
            if plan
                .facts
                .get("gradleDistributionSha256")
                .is_some_and(|digest| !layer.archive.sha256.eq_ignore_ascii_case(digest))
            {
                return Err(RnApkError::new(
                    ErrorId::DigestMismatch,
                    ErrorCategory::Toolchain,
                    "Gradle layer differs from distributionSha256Sum",
                ));
            }
            let wrapper_digest = plan.facts.get("gradleWrapperJarSha256").ok_or_else(|| {
                RnApkError::new(
                    ErrorId::PlanInvalid,
                    ErrorCategory::Toolchain,
                    "FinalPlan has no authenticated Gradle Wrapper JAR digest",
                )
            })?;
            if !catalog
                .gradle_wrapper_jars
                .get(&tool.requirement.version)
                .is_some_and(|trusted| {
                    trusted
                        .iter()
                        .any(|digest| digest.eq_ignore_ascii_case(wrapper_digest))
                })
            {
                return Err(RnApkError::new(
                    ErrorId::PlanInvalid,
                    ErrorCategory::Toolchain,
                    "Gradle Wrapper JAR is not trusted by the bound catalog",
                ));
            }
        }
    }
    if plan.engine == Engine::Shell {
        verify_shell_binding(plan, tools, catalog)?;
    }
    Ok(())
}

fn verify_shell_binding(plan: &PlanBody, tools: &[ResolvedTool], catalog: &Catalog) -> Result<()> {
    let shell = plan.shell.as_ref().ok_or_else(|| {
        RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "shell FinalPlan has no HostPack contract",
        )
    })?;
    let profile = catalog
        .host_packs
        .iter()
        .find(|profile| profile.id == shell.host_pack_id)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::HostPackInvalid,
                ErrorCategory::Toolchain,
                "shell FinalPlan references a missing HostPack profile",
            )
        })?;
    if profile.layer_id != shell.host_pack_layer_id
        || !profile
            .runtime_abi_sha256
            .eq_ignore_ascii_case(&shell.runtime_abi_sha256)
        || profile.schema_version != shell.schema_version
        || profile.application_class != shell.application_class
        || profile.activity_class != shell.activity_class
        || profile.component_metadata_key != shell.component_metadata_key
        || profile.compile_sdk != shell.compile_sdk
        || profile.build_tools != shell.build_tools
        || profile.min_sdk != shell.min_sdk
        || shell.target_sdk > profile.max_target_sdk
        || profile.reference_inventory_sha256 != shell.reference_inventory_sha256
        || profile.signing_runtime_layer_id != shell.signing_runtime_layer_id
    {
        return Err(RnApkError::new(
            ErrorId::HostPackInvalid,
            ErrorCategory::Toolchain,
            "shell FinalPlan differs from its signed HostPack profile",
        ));
    }
    let resolved_ids: BTreeMap<_, _> = tools
        .iter()
        .map(|tool| (tool.layer_id.as_str(), tool.requirement.kind.clone()))
        .collect();
    if resolved_ids.get(shell.host_pack_layer_id.as_str()) != Some(&LayerKind::HostPack)
        || shell.capabilities.iter().any(|capability| {
            resolved_ids.get(capability.layer_id.as_str()) != Some(&LayerKind::CapabilityPack)
                || !profile.capabilities.iter().any(|candidate| {
                    candidate.id == capability.id
                        && candidate.version == capability.version
                        && candidate.layer_id == capability.layer_id
                })
        })
        || shell
            .signing_runtime_layer_id
            .as_ref()
            .is_some_and(|id| resolved_ids.get(id.as_str()) != Some(&LayerKind::SigningRuntime))
        || tools.iter().any(|tool| {
            matches!(
                tool.requirement.kind,
                LayerKind::Gradle | LayerKind::Jdk | LayerKind::Ndk | LayerKind::Cmake
            )
        })
    {
        return Err(RnApkError::new(
            ErrorId::HostPackInvalid,
            ErrorCategory::Toolchain,
            "shell tool bindings contain a missing, mismatched, or forbidden layer",
        ));
    }
    Ok(())
}

fn validate_final_structure(body: &FinalPlanBody) -> Result<()> {
    validate_digest(&body.draft_digest)?;
    validate_digest(&body.catalog_digest)?;
    validate_digest(&body.plan.project_digest)?;
    if canonical_digest(&body.plan)? != body.draft_digest {
        return Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "FinalPlan DraftPlan digest does not match its embedded plan body",
        ));
    }
    if (body.plan.engine == Engine::Shell) != body.plan.shell.is_some() {
        return Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "engine and shell plan contract disagree",
        ));
    }
    validate_resolved_tool_bindings(&body.plan.tools, &body.tools)
}

fn validate_resolved_tool_bindings(
    planned_tools: &[ToolRequirement],
    resolved_tools: &[ResolvedTool],
) -> Result<()> {
    if planned_tools.len() != resolved_tools.len() {
        return Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "FinalPlan tool resolution count differs from DraftPlan requirements",
        ));
    }
    for (planned, resolved) in planned_tools.iter().zip(resolved_tools) {
        if planned
            .layer_id
            .as_deref()
            .is_some_and(|id| id != resolved.layer_id)
            || resolved.requirement.layer_id.as_deref() != Some(resolved.layer_id.as_str())
            || planned.kind != resolved.requirement.kind
            || planned.version != resolved.requirement.version
            || planned.platform != resolved.requirement.platform
            || planned.reason != resolved.requirement.reason
        {
            return Err(RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Project,
                "FinalPlan tool bindings do not correspond to DraftPlan requirements",
            ));
        }
    }
    Ok(())
}

fn validate_bootstrap_tool_bindings(
    planned_tools: &[ToolRequirement],
    resolved_tools: &[ResolvedTool],
) -> Result<()> {
    let bootstrap_tools: Vec<_> = planned_tools
        .iter()
        .filter(|tool| {
            matches!(
                tool.kind,
                LayerKind::Node
                    | LayerKind::Npm
                    | LayerKind::Pnpm
                    | LayerKind::Yarn
                    | LayerKind::Jdk
                    | LayerKind::Gradle
                    | LayerKind::AndroidPlatform
                    | LayerKind::AndroidBuildTools
                    | LayerKind::Ndk
                    | LayerKind::Cmake
                    | LayerKind::GradleProbe
            )
        })
        .cloned()
        .collect();
    validate_resolved_tool_bindings(&bootstrap_tools, resolved_tools)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DoctorReport {
    pub schema: String,
    pub ok: bool,
    pub project: PathBuf,
    pub facts: ProjectFacts,
    pub sandbox_capabilities: SandboxCapabilities,
    pub blockers: Vec<UnresolvedRequirement>,
}

pub fn canonical_digest<T: Serialize>(value: &T) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize canonical plan payload",
        )
        .caused_by(error)
    })?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

pub fn validate_exact_version(value: &str) -> Result<()> {
    if value.is_empty()
        || value.eq_ignore_ascii_case("latest")
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'_' | b'-'))
    {
        return Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            format!("tool version must be exact, got {value}"),
        ));
    }
    Ok(())
}

fn validate_digest(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "plan contains an invalid SHA-256 digest",
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_changes_when_plan_changes() {
        let mut body = PlanBody {
            project_digest: "a".repeat(64),
            project_name: "app".into(),
            project_root: "/project".into(),
            workspace_root: "/project".into(),
            android_root: "/project/android".into(),
            engine: Engine::Compat,
            engine_reason: "default".into(),
            module: "app".into(),
            variant: "release".into(),
            abis: vec!["arm64-v8a".into()],
            network: NetworkPolicy::Resolve,
            sandbox: SandboxPolicy::Standard,
            js: JsPlan {
                package_manager: Some(PackageManagerFacts {
                    kind: PackageManagerKind::Npm,
                    version: Some("10.0.0".into()),
                    lockfile: "/project/package-lock.json".into(),
                    lock_sha256: "b".repeat(64),
                    reason: "fixture".into(),
                }),
                install_policy: InstallPolicy::Auto,
                entry_file: "index.js".into(),
                bundle_output: "generated/index.android.bundle".into(),
                assets_output: "generated/res".into(),
                hermes_enabled: Some(true),
            },
            shell: None,
            tools: Vec::new(),
            unresolved: Vec::new(),
            facts: BTreeMap::new(),
        };
        let first = DraftPlan::new(body.clone()).unwrap();
        first.verify_digest().unwrap();
        body.variant = "debug".into();
        let second = DraftPlan::new(body).unwrap();
        assert_ne!(first.digest, second.digest);
    }
}
