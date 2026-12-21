use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};

pub type Result<T> = std::result::Result<T, RnApkError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCategory {
    Cli,
    Host,
    Project,
    Toolchain,
    Dependencies,
    JavaScript,
    Android,
    Artifact,
    Signing,
    Verification,
    Cancelled,
    Internal,
}

impl ErrorCategory {
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Cli => 10,
            Self::Host => 20,
            Self::Project => 30,
            Self::Toolchain => 40,
            Self::Dependencies => 50,
            Self::JavaScript => 60,
            Self::Android => 70,
            Self::Artifact => 80,
            Self::Signing => 90,
            Self::Verification => 91,
            Self::Cancelled => 130,
            Self::Internal => 99,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorId {
    InvalidArguments,
    ConfigInvalid,
    ConfigUnsupportedSchema,
    XdgPathUnavailable,
    PathNotAbsolute,
    PathEscapesRoot,
    PathInvalid,
    ExecutableInvalid,
    ProcessSpawnFailed,
    ProcessFailed,
    ProcessTimedOut,
    ProcessOutputLimit,
    Cancelled,
    SandboxUnavailable,
    SandboxPolicyInvalid,
    SandboxSetupFailed,
    SandboxProtocolInvalid,
    CatalogInvalid,
    CatalogSignatureInvalid,
    CatalogExpired,
    CatalogDowngrade,
    CatalogLayerMissing,
    DownloadPolicyDenied,
    DownloadFailed,
    DownloadTooLarge,
    DigestMismatch,
    ArchiveUnsafe,
    ArchiveLimitExceeded,
    ObjectCorrupt,
    ObjectInstallFailed,
    StoreInvalid,
    LicenseNotAccepted,
    ToolRequirementUnknown,
    ToolSmokeFailed,
    SyntheticViewInvalid,
    ProjectRootInvalid,
    PackageJsonInvalid,
    LockfileMissing,
    LockfileConflict,
    LockfileInvalid,
    GradleWrapperInvalid,
    ProjectFactUnknown,
    PlanIncomplete,
    PlanInvalid,
    SnapshotFailed,
    DependencyInstallFailed,
    MetroCliMissing,
    MetroBundleFailed,
    HermesCompatibilityUnknown,
    GradleProbeArtifactInvalid,
    GradleModelInvalid,
    GradleProbeFailed,
    GradleOutputMissing,
    WorkspaceGraphInvalid,
    ApkOutputAmbiguous,
    ApkInvalid,
    BundleConversionFailed,
    NativeCoverageInvalid,
    SigningIdentityInvalid,
    ApkAlignmentFailed,
    SigningFailed,
    ApkSignatureInvalid,
    ApkCertMismatch,
    ApkPostVerifyMutation,
    OutputPublishFailed,
    OfflineKitInvalid,
    OfflineKitIncomplete,
    HostPackIncompatible,
    HostPackInvalid,
    ShellAssemblyFailed,
    ReleaseManifestInvalid,
    ReleaseSignatureInvalid,
    ReleaseDowngrade,
    ReleaseBudgetExceeded,
    SbomInvalid,
    FaultInjected,
    BuildRecordMissing,
    BuildPipelineIncomplete,
    FeatureNotImplemented,
    Io,
    Serialization,
    InternalInvariant,
}

impl ErrorId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArguments => "INVALID_ARGUMENTS",
            Self::ConfigInvalid => "CONFIG_INVALID",
            Self::ConfigUnsupportedSchema => "CONFIG_UNSUPPORTED_SCHEMA",
            Self::XdgPathUnavailable => "XDG_PATH_UNAVAILABLE",
            Self::PathNotAbsolute => "PATH_NOT_ABSOLUTE",
            Self::PathEscapesRoot => "PATH_ESCAPES_ROOT",
            Self::PathInvalid => "PATH_INVALID",
            Self::ExecutableInvalid => "EXECUTABLE_INVALID",
            Self::ProcessSpawnFailed => "PROCESS_SPAWN_FAILED",
            Self::ProcessFailed => "PROCESS_FAILED",
            Self::ProcessTimedOut => "PROCESS_TIMED_OUT",
            Self::ProcessOutputLimit => "PROCESS_OUTPUT_LIMIT",
            Self::Cancelled => "CANCELLED",
            Self::SandboxUnavailable => "SANDBOX_UNAVAILABLE",
            Self::SandboxPolicyInvalid => "SANDBOX_POLICY_INVALID",
            Self::SandboxSetupFailed => "SANDBOX_SETUP_FAILED",
            Self::SandboxProtocolInvalid => "SANDBOX_PROTOCOL_INVALID",
            Self::CatalogInvalid => "CATALOG_INVALID",
            Self::CatalogSignatureInvalid => "CATALOG_SIGNATURE_INVALID",
            Self::CatalogExpired => "CATALOG_EXPIRED",
            Self::CatalogDowngrade => "CATALOG_DOWNGRADE",
            Self::CatalogLayerMissing => "CATALOG_LAYER_MISSING",
            Self::DownloadPolicyDenied => "DOWNLOAD_POLICY_DENIED",
            Self::DownloadFailed => "DOWNLOAD_FAILED",
            Self::DownloadTooLarge => "DOWNLOAD_TOO_LARGE",
            Self::DigestMismatch => "DIGEST_MISMATCH",
            Self::ArchiveUnsafe => "ARCHIVE_UNSAFE",
            Self::ArchiveLimitExceeded => "ARCHIVE_LIMIT_EXCEEDED",
            Self::ObjectCorrupt => "OBJECT_CORRUPT",
            Self::ObjectInstallFailed => "OBJECT_INSTALL_FAILED",
            Self::StoreInvalid => "STORE_INVALID",
            Self::LicenseNotAccepted => "LICENSE_NOT_ACCEPTED",
            Self::ToolRequirementUnknown => "TOOL_REQUIREMENT_UNKNOWN",
            Self::ToolSmokeFailed => "TOOL_SMOKE_FAILED",
            Self::SyntheticViewInvalid => "SYNTHETIC_VIEW_INVALID",
            Self::ProjectRootInvalid => "PROJECT_ROOT_INVALID",
            Self::PackageJsonInvalid => "PACKAGE_JSON_INVALID",
            Self::LockfileMissing => "LOCKFILE_MISSING",
            Self::LockfileConflict => "LOCKFILE_CONFLICT",
            Self::LockfileInvalid => "LOCKFILE_INVALID",
            Self::GradleWrapperInvalid => "GRADLE_WRAPPER_INVALID",
            Self::ProjectFactUnknown => "PROJECT_FACT_UNKNOWN",
            Self::PlanIncomplete => "PLAN_INCOMPLETE",
            Self::PlanInvalid => "PLAN_INVALID",
            Self::SnapshotFailed => "SNAPSHOT_FAILED",
            Self::DependencyInstallFailed => "DEPENDENCY_INSTALL_FAILED",
            Self::MetroCliMissing => "METRO_CLI_MISSING",
            Self::MetroBundleFailed => "METRO_BUNDLE_FAILED",
            Self::HermesCompatibilityUnknown => "HERMES_COMPATIBILITY_UNKNOWN",
            Self::GradleProbeArtifactInvalid => "GRADLE_PROBE_ARTIFACT_INVALID",
            Self::GradleModelInvalid => "GRADLE_MODEL_INVALID",
            Self::GradleProbeFailed => "GRADLE_PROBE_FAILED",
            Self::GradleOutputMissing => "GRADLE_OUTPUT_MISSING",
            Self::WorkspaceGraphInvalid => "WORKSPACE_GRAPH_INVALID",
            Self::ApkOutputAmbiguous => "APK_OUTPUT_AMBIGUOUS",
            Self::ApkInvalid => "APK_INVALID",
            Self::BundleConversionFailed => "BUNDLE_CONVERSION_FAILED",
            Self::NativeCoverageInvalid => "NATIVE_COVERAGE_INVALID",
            Self::SigningIdentityInvalid => "SIGNING_IDENTITY_INVALID",
            Self::ApkAlignmentFailed => "APK_ALIGNMENT_FAILED",
            Self::SigningFailed => "APK_SIGNING_FAILED",
            Self::ApkSignatureInvalid => "APK_SIGNATURE_INVALID",
            Self::ApkCertMismatch => "APK_CERT_MISMATCH",
            Self::ApkPostVerifyMutation => "APK_POST_VERIFY_MUTATION",
            Self::OutputPublishFailed => "OUTPUT_PUBLISH_FAILED",
            Self::OfflineKitInvalid => "OFFLINE_KIT_INVALID",
            Self::OfflineKitIncomplete => "OFFLINE_KIT_INCOMPLETE",
            Self::HostPackIncompatible => "HOSTPACK_INCOMPATIBLE",
            Self::HostPackInvalid => "HOSTPACK_INVALID",
            Self::ShellAssemblyFailed => "SHELL_ASSEMBLY_FAILED",
            Self::ReleaseManifestInvalid => "RELEASE_MANIFEST_INVALID",
            Self::ReleaseSignatureInvalid => "RELEASE_SIGNATURE_INVALID",
            Self::ReleaseDowngrade => "RELEASE_DOWNGRADE",
            Self::ReleaseBudgetExceeded => "RELEASE_BUDGET_EXCEEDED",
            Self::SbomInvalid => "SBOM_INVALID",
            Self::FaultInjected => "FAULT_INJECTED",
            Self::BuildRecordMissing => "BUILD_RECORD_MISSING",
            Self::BuildPipelineIncomplete => "BUILD_PIPELINE_INCOMPLETE",
            Self::FeatureNotImplemented => "FEATURE_NOT_IMPLEMENTED",
            Self::Io => "IO_ERROR",
            Self::Serialization => "SERIALIZATION_ERROR",
            Self::InternalInvariant => "INTERNAL_INVARIANT",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RnApkError {
    pub id: ErrorId,
    pub category: ErrorCategory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cause_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<String>,
    pub exit_code: u8,
}

impl RnApkError {
    pub fn new(id: ErrorId, category: ErrorCategory, summary: impl Into<String>) -> Self {
        Self {
            id,
            category,
            stage: None,
            summary: summary.into(),
            cause_chain: Vec::new(),
            hints: Vec::new(),
            exit_code: category.exit_code(),
        }
    }

    pub fn at_stage(mut self, stage: impl Into<String>) -> Self {
        self.stage = Some(stage.into());
        self
    }

    pub fn caused_by(mut self, cause: impl Display) -> Self {
        self.cause_chain.push(cause.to_string());
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hints.push(hint.into());
        self
    }

    pub fn io(summary: impl Into<String>, cause: std::io::Error) -> Self {
        Self::new(ErrorId::Io, ErrorCategory::Internal, summary).caused_by(cause)
    }
}

impl Display for RnApkError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.id.as_str(), self.summary)
    }
}

impl std::error::Error for RnApkError {}
