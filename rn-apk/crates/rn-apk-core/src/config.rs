use crate::error::{ErrorCategory, ErrorId, Result, RnApkError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Engine {
    #[default]
    Auto,
    Compat,
    Shell,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkPolicy {
    None,
    #[default]
    Resolve,
    Build,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxPolicy {
    Strict,
    #[default]
    Standard,
    Off,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallPolicy {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub root: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub android_root: Option<PathBuf>,
    pub module: Option<String>,
    #[serde(default)]
    pub source_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildConfig {
    pub engine: Option<Engine>,
    pub variant: Option<String>,
    pub abis: Option<Vec<String>>,
    pub universal_apk: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolchainConfig {
    pub node: Option<String>,
    pub jdk: Option<String>,
    pub compile_sdk: Option<u32>,
    pub build_tools: Option<String>,
    pub ndk: Option<String>,
    pub cmake: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependenciesConfig {
    pub install: Option<InstallPolicy>,
    pub require_lockfile: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    pub network: Option<NetworkPolicy>,
    pub sandbox: Option<SandboxPolicy>,
    pub allowed_repositories: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentConfig {
    #[serde(default)]
    pub pass: Vec<String>,
    #[serde(default)]
    pub secret: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellConfig {
    pub host_pack: Option<String>,
    pub runtime_abi_sha256: Option<String>,
    pub hermes_bytecode_abi: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub application_id: Option<String>,
    pub version_code: Option<u32>,
    pub version_name: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RnApkConfig {
    pub schema: u32,
    #[serde(default)]
    pub project: ProjectConfig,
    #[serde(default)]
    pub build: BuildConfig,
    #[serde(default)]
    pub toolchain: ToolchainConfig,
    #[serde(default)]
    pub dependencies: DependenciesConfig,
    #[serde(default)]
    pub policy: PolicyConfig,
    #[serde(default)]
    pub environment: EnvironmentConfig,
    #[serde(default)]
    pub shell: ShellConfig,
}

impl RnApkConfig {
    pub fn parse(source: &str) -> Result<Self> {
        let config: Self = toml::from_str(source).map_err(|error| {
            RnApkError::new(
                ErrorId::ConfigInvalid,
                ErrorCategory::Cli,
                "rn-apk.toml is invalid",
            )
            .caused_by(error)
        })?;
        if config.schema != 1 {
            return Err(RnApkError::new(
                ErrorId::ConfigUnsupportedSchema,
                ErrorCategory::Cli,
                format!(
                    "unsupported rn-apk.toml schema {}; expected 1",
                    config.schema
                ),
            ));
        }
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let source = std::fs::read_to_string(path).map_err(|error| {
            RnApkError::new(
                ErrorId::ConfigInvalid,
                ErrorCategory::Cli,
                format!("cannot read {}", path.display()),
            )
            .caused_by(error)
        })?;
        Self::parse(&source)
    }
}

#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub engine: Option<Engine>,
    pub module: Option<String>,
    pub variant: Option<String>,
    pub abis: Option<Vec<String>>,
    pub network: Option<NetworkPolicy>,
    pub sandbox: Option<SandboxPolicy>,
    pub install: Option<InstallPolicy>,
    pub node: Option<String>,
    pub jdk: Option<String>,
    pub compile_sdk: Option<u32>,
    pub build_tools: Option<String>,
    pub ndk: Option<String>,
    pub cmake: Option<String>,
    pub universal_apk: Option<bool>,
    pub host_pack: Option<String>,
    pub runtime_abi_sha256: Option<String>,
    pub hermes_bytecode_abi: Option<String>,
    pub capabilities: Option<Vec<String>>,
    pub application_id: Option<String>,
    pub version_code: Option<u32>,
    pub version_name: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveConfig {
    pub engine: Engine,
    pub module: String,
    pub variant: String,
    pub abis: Vec<String>,
    pub network: NetworkPolicy,
    pub sandbox: SandboxPolicy,
    pub install: InstallPolicy,
    pub require_lockfile: bool,
    pub node: Option<String>,
    pub jdk: Option<String>,
    pub compile_sdk: Option<u32>,
    pub build_tools: Option<String>,
    pub ndk: Option<String>,
    pub cmake: Option<String>,
    pub universal_apk: bool,
    pub host_pack: Option<String>,
    pub runtime_abi_sha256: Option<String>,
    pub hermes_bytecode_abi: Option<String>,
    pub capabilities: Vec<String>,
    pub application_id: Option<String>,
    pub version_code: u32,
    pub version_name: String,
    pub label: Option<String>,
}

impl EffectiveConfig {
    pub fn resolve(file: Option<&RnApkConfig>, cli: &CliOverrides) -> Self {
        let build = file.map(|value| &value.build);
        let project = file.map(|value| &value.project);
        let dependencies = file.map(|value| &value.dependencies);
        let policy = file.map(|value| &value.policy);
        let toolchain = file.map(|value| &value.toolchain);
        let shell = file.map(|value| &value.shell);
        Self {
            engine: cli
                .engine
                .or_else(|| build.and_then(|v| v.engine))
                .unwrap_or_default(),
            module: cli
                .module
                .clone()
                .or_else(|| project.and_then(|v| v.module.clone()))
                .unwrap_or_else(|| "app".to_string()),
            variant: cli
                .variant
                .clone()
                .or_else(|| build.and_then(|v| v.variant.clone()))
                .unwrap_or_else(|| "release".to_string()),
            abis: cli
                .abis
                .clone()
                .or_else(|| build.and_then(|v| v.abis.clone()))
                .unwrap_or_else(|| vec!["arm64-v8a".into(), "armeabi-v7a".into(), "x86_64".into()]),
            network: cli
                .network
                .or_else(|| policy.and_then(|v| v.network))
                .unwrap_or_default(),
            sandbox: cli
                .sandbox
                .or_else(|| policy.and_then(|v| v.sandbox))
                .unwrap_or_default(),
            install: cli
                .install
                .or_else(|| dependencies.and_then(|v| v.install))
                .unwrap_or_default(),
            require_lockfile: dependencies
                .and_then(|v| v.require_lockfile)
                .unwrap_or(true),
            node: cli
                .node
                .clone()
                .or_else(|| toolchain.and_then(|v| v.node.clone())),
            jdk: cli
                .jdk
                .clone()
                .or_else(|| toolchain.and_then(|v| v.jdk.clone())),
            compile_sdk: cli
                .compile_sdk
                .or_else(|| toolchain.and_then(|v| v.compile_sdk)),
            build_tools: cli
                .build_tools
                .clone()
                .or_else(|| toolchain.and_then(|v| v.build_tools.clone())),
            ndk: cli
                .ndk
                .clone()
                .or_else(|| toolchain.and_then(|v| v.ndk.clone())),
            cmake: cli
                .cmake
                .clone()
                .or_else(|| toolchain.and_then(|v| v.cmake.clone())),
            universal_apk: cli
                .universal_apk
                .or_else(|| build.and_then(|v| v.universal_apk))
                .unwrap_or(true),
            host_pack: cli
                .host_pack
                .clone()
                .or_else(|| shell.and_then(|value| value.host_pack.clone())),
            runtime_abi_sha256: cli
                .runtime_abi_sha256
                .clone()
                .or_else(|| shell.and_then(|value| value.runtime_abi_sha256.clone())),
            hermes_bytecode_abi: cli
                .hermes_bytecode_abi
                .clone()
                .or_else(|| shell.and_then(|value| value.hermes_bytecode_abi.clone())),
            capabilities: cli.capabilities.clone().unwrap_or_else(|| {
                shell
                    .map(|value| value.capabilities.clone())
                    .unwrap_or_default()
            }),
            application_id: cli
                .application_id
                .clone()
                .or_else(|| shell.and_then(|value| value.application_id.clone())),
            version_code: cli
                .version_code
                .or_else(|| shell.and_then(|value| value.version_code))
                .unwrap_or(1),
            version_name: cli
                .version_name
                .clone()
                .or_else(|| shell.and_then(|value| value.version_name.clone()))
                .unwrap_or_else(|| "1.0".into()),
            label: cli
                .label
                .clone()
                .or_else(|| shell.and_then(|value| value.label.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_wins_over_file_and_defaults_fill_the_rest() {
        let config = RnApkConfig::parse(
            r#"
                schema = 1
                [project]
                module = "mobile"
                [build]
                engine = "shell"
                variant = "debug"
                [policy]
                network = "none"
            "#,
        )
        .unwrap();
        let effective = EffectiveConfig::resolve(
            Some(&config),
            &CliOverrides {
                engine: Some(Engine::Compat),
                variant: Some("release".into()),
                ..CliOverrides::default()
            },
        );
        assert_eq!(effective.engine, Engine::Compat);
        assert_eq!(effective.variant, "release");
        assert_eq!(effective.module, "mobile");
        assert_eq!(effective.network, NetworkPolicy::None);
        assert!(effective.require_lockfile);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let error = RnApkConfig::parse("schema=1\nmagic=true").unwrap_err();
        assert_eq!(error.id, ErrorId::ConfigInvalid);
    }
}
