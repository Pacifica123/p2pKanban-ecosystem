use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::validate_relative;
use rn_apk_project::model::ProbedAndroidFacts;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeAdapter {
    pub id: String,
    pub agp_family: String,
    pub artifact_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AndroidModuleKind {
    Application,
    Library,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeclaredOutputKind {
    Apk,
    Bundle,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputFilter {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredOutput {
    pub kind: DeclaredOutputKind,
    pub path: PathBuf,
    #[serde(default)]
    pub metadata_file: Option<PathBuf>,
    #[serde(default)]
    pub filters: Vec<OutputFilter>,
    #[serde(default)]
    pub universal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AndroidVariantModel {
    pub name: String,
    pub debuggable: bool,
    #[serde(default)]
    pub application_id: Option<String>,
    pub assemble_task: String,
    #[serde(default)]
    pub bundle_task: Option<String>,
    pub compile_sdk: u32,
    pub min_sdk: u32,
    pub target_sdk: u32,
    pub build_tools: String,
    #[serde(default)]
    pub ndk: Option<String>,
    #[serde(default)]
    pub cmake: Option<String>,
    #[serde(default)]
    pub abi_filters: Vec<String>,
    #[serde(default)]
    pub hermes_enabled: Option<bool>,
    #[serde(default)]
    pub native_build: bool,
    #[serde(default)]
    pub new_architecture: bool,
    pub outputs: Vec<DeclaredOutput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AndroidModuleModel {
    pub name: String,
    pub project_path: String,
    pub directory: PathBuf,
    pub kind: AndroidModuleKind,
    pub variants: Vec<AndroidVariantModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradleModel {
    pub schema: String,
    pub adapter: ProbeAdapter,
    pub root_project: String,
    pub modules: Vec<AndroidModuleModel>,
}

impl GradleModel {
    pub fn validate(&self, expected_adapter_id: &str, expected_digest: &str) -> Result<()> {
        if self.schema != "rn-apk.gradle-model/v1"
            || self.adapter.id != expected_adapter_id
            || !self
                .adapter
                .artifact_sha256
                .eq_ignore_ascii_case(expected_digest)
            || !is_sha256(&self.adapter.artifact_sha256)
            || self.adapter.agp_family.is_empty()
            || self.root_project.is_empty()
            || self.modules.is_empty()
        {
            return Err(invalid("Gradle model header or adapter binding is invalid"));
        }
        let mut modules = BTreeSet::new();
        for module in &self.modules {
            if !modules.insert((&module.name, &module.project_path))
                || module.name.is_empty()
                || !valid_gradle_path(&module.project_path)
                || module.variants.is_empty()
            {
                return Err(invalid(
                    "Gradle model contains an invalid or duplicate module",
                ));
            }
            // The Android root project is represented by an empty relative path.
            if !module.directory.as_os_str().is_empty() {
                validate_relative(&module.directory).map_err(|error| {
                    invalid("Gradle model module directory is not workspace-relative")
                        .caused_by(error)
                })?;
            }
            let mut variants = BTreeSet::new();
            for variant in &module.variants {
                if !variants.insert(&variant.name)
                    || variant.name.is_empty()
                    || !valid_task(&variant.assemble_task)
                    || variant
                        .bundle_task
                        .as_deref()
                        .is_some_and(|task| !valid_task(task))
                    || variant.compile_sdk == 0
                    || variant.min_sdk == 0
                    || variant.target_sdk == 0
                    || variant.min_sdk > variant.target_sdk
                    || variant.target_sdk > variant.compile_sdk
                    || variant.build_tools.is_empty()
                    || variant.outputs.is_empty()
                {
                    return Err(invalid("Gradle model contains an invalid Android variant"));
                }
                validate_abis(&variant.abi_filters)?;
                let mut outputs = BTreeSet::new();
                for output in &variant.outputs {
                    validate_relative(&output.path).map_err(|error| {
                        invalid("Gradle output path is not workspace-relative").caused_by(error)
                    })?;
                    if let Some(metadata) = &output.metadata_file {
                        validate_relative(metadata).map_err(|error| {
                            invalid("Gradle output metadata path is not workspace-relative")
                                .caused_by(error)
                        })?;
                    }
                    if !outputs.insert((&output.kind, &output.path)) {
                        return Err(invalid("Gradle model repeats an output path"));
                    }
                    let mut filters = BTreeSet::new();
                    for filter in &output.filters {
                        if filter.kind.is_empty()
                            || filter.value.is_empty()
                            || !filters.insert((&filter.kind, &filter.value))
                        {
                            return Err(invalid(
                                "Gradle output contains an empty or repeated filter",
                            ));
                        }
                    }
                    let inferred_universal = output.filters.is_empty()
                        || output
                            .filters
                            .iter()
                            .any(|filter| filter.value.eq_ignore_ascii_case("universal"));
                    if output.universal != inferred_universal {
                        return Err(invalid(
                            "Gradle output universal marker contradicts its filters",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn selected(
        &self,
        module: &str,
        variant: &str,
    ) -> Result<(&AndroidModuleModel, &AndroidVariantModel)> {
        let mut matches = self.modules.iter().filter_map(|candidate| {
            let module_matches = candidate.name == module
                || candidate.project_path.trim_start_matches(':') == module;
            module_matches.then(|| {
                candidate
                    .variants
                    .iter()
                    .find(|value| value.name.eq_ignore_ascii_case(variant))
                    .map(|value| (candidate, value))
            })?
        });
        let selected = matches.next().ok_or_else(|| {
            RnApkError::new(
                ErrorId::GradleOutputMissing,
                ErrorCategory::Android,
                format!("Gradle model has no application variant {module}:{variant}"),
            )
        })?;
        if matches.next().is_some() || selected.0.kind != AndroidModuleKind::Application {
            return Err(invalid(
                "Gradle module/variant selection is ambiguous or not an application",
            ));
        }
        Ok(selected)
    }

    pub fn probed_facts(&self, module: &str, variant: &str) -> Result<ProbedAndroidFacts> {
        let (module, variant) = self.selected(module, variant)?;
        let apks: Vec<_> = variant
            .outputs
            .iter()
            .filter(|output| output.kind == DeclaredOutputKind::Apk)
            .collect();
        Ok(ProbedAndroidFacts {
            module: module.name.clone(),
            variant: variant.name.clone(),
            android_gradle_plugin: self.adapter.agp_family.clone(),
            compile_sdk: variant.compile_sdk,
            min_sdk: variant.min_sdk,
            target_sdk: variant.target_sdk,
            build_tools: variant.build_tools.clone(),
            ndk: variant.ndk.clone(),
            cmake: variant.cmake.clone(),
            hermes_enabled: variant.hermes_enabled,
            abi_filters: variant.abi_filters.clone(),
            assemble_task: variant.assemble_task.clone(),
            bundle_task: variant.bundle_task.clone(),
            has_single_apk: apks.len() == 1 && apks[0].filters.is_empty(),
            has_universal_apk: apks.iter().any(|output| output.universal),
            bundle_available: variant
                .outputs
                .iter()
                .any(|output| output.kind == DeclaredOutputKind::Bundle)
                || variant.bundle_task.is_some(),
            native_build: variant.native_build,
            new_architecture: variant.new_architecture,
        })
    }

    pub fn digest(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|error| {
            RnApkError::new(
                ErrorId::Serialization,
                ErrorCategory::Internal,
                "cannot serialize Gradle model",
            )
            .caused_by(error)
        })?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }
}

fn valid_task(value: &str) -> bool {
    value.starts_with(':')
        && value.len() > 1
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_' | b'.'))
}

fn valid_gradle_path(value: &str) -> bool {
    value == ":" || (valid_task(value) && !value.ends_with(':'))
}

fn validate_abis(abis: &[String]) -> Result<()> {
    let mut unique = BTreeSet::new();
    for abi in abis {
        if !matches!(abi.as_str(), "arm64-v8a" | "armeabi-v7a" | "x86" | "x86_64")
            || !unique.insert(abi)
        {
            return Err(invalid(
                "Gradle model contains an invalid or duplicate ABI filter",
            ));
        }
    }
    Ok(())
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn invalid(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(ErrorId::GradleModelInvalid, ErrorCategory::Android, summary)
}

pub(crate) fn safe_relative(path: &Path) -> Result<()> {
    validate_relative(path).map_err(|error| invalid("unsafe relative path").caused_by(error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_model() -> GradleModel {
        GradleModel {
            schema: "rn-apk.gradle-model/v1".into(),
            adapter: ProbeAdapter {
                id: "agp8-adapter".into(),
                agp_family: "8.7.2".into(),
                artifact_sha256: "a".repeat(64),
            },
            root_project: "fixture".into(),
            modules: vec![AndroidModuleModel {
                name: "app".into(),
                project_path: ":app".into(),
                directory: "app".into(),
                kind: AndroidModuleKind::Application,
                variants: vec![AndroidVariantModel {
                    name: "demoRelease".into(),
                    debuggable: false,
                    application_id: Some("dev.rnapk.fixture.demo".into()),
                    assemble_task: ":app:assembleDemoRelease".into(),
                    bundle_task: Some(":app:bundleDemoRelease".into()),
                    compile_sdk: 35,
                    min_sdk: 24,
                    target_sdk: 35,
                    build_tools: "35.0.0".into(),
                    ndk: Some("27.1.12297006".into()),
                    cmake: Some("3.22.1".into()),
                    abi_filters: vec!["arm64-v8a".into()],
                    hermes_enabled: Some(true),
                    native_build: true,
                    new_architecture: true,
                    outputs: vec![DeclaredOutput {
                        kind: DeclaredOutputKind::Apk,
                        path: "app/build/outputs/apk/demo/release/app-demo-release.apk".into(),
                        metadata_file: Some(
                            "app/build/outputs/apk/demo/release/output-metadata.json".into(),
                        ),
                        filters: Vec::new(),
                        universal: true,
                    }],
                }],
            }],
        }
    }

    #[test]
    fn flavor_model_returns_stable_probed_facts() {
        let model = fixture_model();
        model.validate("agp8-adapter", &"a".repeat(64)).unwrap();
        let facts = model.probed_facts("app", "DEMORELEASE").unwrap();
        assert_eq!(facts.assemble_task, ":app:assembleDemoRelease");
        assert_eq!(facts.compile_sdk, 35);
        assert_eq!(facts.abi_filters, ["arm64-v8a"]);
        assert!(facts.has_universal_apk);
        assert!(facts.new_architecture);
    }

    #[test]
    fn root_application_module_uses_empty_directory_and_colon_path() {
        let mut model = fixture_model();
        model.modules[0].project_path = ":".into();
        model.modules[0].directory = PathBuf::new();
        model.modules[0].variants[0].assemble_task = ":assembleDemoRelease".into();
        model.validate("agp8-adapter", &"a".repeat(64)).unwrap();
    }

    #[test]
    fn adapter_binding_and_output_paths_are_enforced() {
        let model = fixture_model();
        assert_eq!(
            model
                .validate("other-adapter", &"a".repeat(64))
                .unwrap_err()
                .id,
            ErrorId::GradleModelInvalid
        );
        let mut escaped = model;
        escaped.modules[0].variants[0].outputs[0].path = "../outside.apk".into();
        assert_eq!(
            escaped
                .validate("agp8-adapter", &"a".repeat(64))
                .unwrap_err()
                .id,
            ErrorId::GradleModelInvalid
        );
    }
}
