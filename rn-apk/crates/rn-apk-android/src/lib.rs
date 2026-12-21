//! Trusted Gradle probing, compat builds, APK collection, native coverage, and
//! universal-output normalization for P6–P10.

pub mod engine;
mod launcher;
pub mod model;
pub mod probe;
pub mod workspace;

pub use engine::validate_apk;
pub use engine::{
    AndroidBuildLog, BundletoolRunner, CollectedOutputs, CompatBuildSpec, CompatGradle,
    ConversionPath, NativePlan, NormalizedApk, OutputCollector, OutputSelector,
};
pub use model::{AndroidVariantModel, GradleModel};
pub use probe::{GradleProbe, GradleProbeSpec, ProbeResult};
pub use workspace::{WorkspaceGraph, WorkspaceGraphAnalyzer};
