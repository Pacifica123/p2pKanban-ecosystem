use crate::model::{
    BootstrapPlan, BootstrapPlanBody, DoctorReport, DraftPlan, FinalPlan, FinalPlanBody, JsPlan,
    PlanBody, ProbedAndroidFacts, ProjectFacts, ResolvedTool, ShellAppConfig, ShellCapabilityPlan,
    ShellPlan, UnresolvedRequirement, canonical_digest, probe_resolvable_requirement,
    validate_exact_version,
};
use rn_apk_core::config::{EffectiveConfig, Engine, SandboxPolicy};
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::sandbox::{SandboxCapabilities, SandboxNetwork};
use rn_apk_store::catalog::{
    Catalog, CompatibilityProfile, HostArchitecture, HostCapability, HostJsEngine, HostPackProfile,
    LayerKind,
};
use rn_apk_store::toolchain::ToolRequirement;
use semver::{Version, VersionReq};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct PlanOptions {
    pub effective: EffectiveConfig,
    pub host_platform: String,
    pub entry_file: Option<PathBuf>,
    pub probe: bool,
}

impl PlanOptions {
    pub fn new(effective: EffectiveConfig) -> Self {
        Self {
            effective,
            host_platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            entry_file: None,
            probe: false,
        }
    }

    pub fn with_probe(mut self, enabled: bool) -> Self {
        self.probe = enabled;
        self
    }
}

pub struct Planner<'a> {
    compatibility_catalog: Option<&'a Catalog>,
}

struct ShellSelection<'a> {
    profile: &'a HostPackProfile,
    capabilities: Vec<HostCapability>,
}

impl<'a> Planner<'a> {
    pub fn new(compatibility_catalog: Option<&'a Catalog>) -> Self {
        Self {
            compatibility_catalog,
        }
    }

    pub fn draft(&self, facts: &ProjectFacts, options: &PlanOptions) -> Result<DraftPlan> {
        if let Some(catalog) = self.compatibility_catalog {
            catalog.validate()?;
        }
        validate_abis(&options.effective.abis)?;
        if options.effective.engine != Engine::Compat
            && let Some(selection) = self.shell_selection(facts, options)?
        {
            return self.draft_shell(facts, options, selection);
        }
        let profile = self.compatibility_profile(facts)?;
        let mut unresolved = Vec::new();
        let mut tools = Vec::new();
        let platform = &options.host_platform;

        let node = options
            .effective
            .node
            .clone()
            .or_else(|| profile.map(|profile| profile.node.clone()));
        if let (Some(node), Some(constraint)) = (&node, &facts.node_constraint.value) {
            match node_satisfies_constraint(node, constraint) {
                Ok(true) => {}
                Ok(false) => unresolved.push(UnresolvedRequirement {
                    id: "NODE_ENGINE_MISMATCH".into(),
                    reason: format!(
                        "selected Node {node} does not satisfy package.json engines.node {constraint}"
                    ),
                    resolution: "select an exact compatible Node layer or update the project constraint".into(),
                }),
                Err(_) => unresolved.push(UnresolvedRequirement {
                    id: "NODE_ENGINE_CONSTRAINT_INVALID".into(),
                    reason: format!(
                        "cannot compare selected Node {node} with engines.node {constraint}"
                    ),
                    resolution: "use semantic versions for the selected Node layer and engines.node".into(),
                }),
            }
        }
        add_tool(
            &mut tools,
            &mut unresolved,
            LayerKind::Node,
            node,
            platform,
            if options.effective.node.is_some() {
                "explicit rn-apk toolchain.node override"
            } else {
                "React Native compatibility profile"
            },
            "NODE_VERSION_UNKNOWN",
            "set toolchain.node or install a signed compatibility profile for the exact RN version",
        )?;

        let mut package_manager = facts.package_manager.value.clone();
        if let Some(manager) = &mut package_manager
            && manager.version.is_none()
            && let Some(version) = profile.and_then(|profile| {
                profile
                    .package_managers
                    .get(package_manager_name(manager.kind))
            })
        {
            manager.version = Some(version.clone());
            manager.reason = format!(
                "{} lockfile with exact {} version from signed compatibility profile",
                package_manager_name(manager.kind),
                version
            );
        }
        if options.effective.require_lockfile && package_manager.is_none() {
            unresolved.push(UnresolvedRequirement {
                id: "JS_LOCKFILE_MISSING".into(),
                reason: facts.package_manager.reason.clone(),
                resolution: "add exactly one package-manager lockfile or explicitly change dependencies policy".into(),
            });
        }
        if let Some(manager) = &package_manager {
            add_tool(
                &mut tools,
                &mut unresolved,
                manager.kind.layer_kind(),
                manager.version.clone(),
                platform,
                &manager.reason,
                "PACKAGE_MANAGER_VERSION_UNKNOWN",
                "select a signed compatibility profile with an exact package manager or declare packageManager in package.json",
            )?;
        }

        if let Some(manager) = &package_manager
            && manager.version.is_none()
            && let Some(problem) = unresolved
                .iter_mut()
                .find(|item| item.id == "PACKAGE_MANAGER_VERSION_UNKNOWN")
        {
            let name = package_manager_name(manager.kind);
            let rn = facts.react_native.value.as_deref().unwrap_or("unknown");
            let source = match (self.compatibility_catalog, profile) {
                (None, _) => "no trusted catalog is installed".to_string(),
                (Some(_), None) => format!("no compatibility profile matches React Native {rn}"),
                (_, Some(profile)) => format!("profile '{}' does not pin {name}", profile.id),
            };
            problem.reason = format!("{source}; lockfile identifies {name}, not its exact version");
            problem.resolution = if name == "npm" && rn == "0.86.0" {
                "complete rn-apk bootstrap successfully, then retry with the same XDG directories (or use build --bootstrap); for an external catalog supply a matching profile with packageManagers.npm".into()
            } else {
                format!(
                    "select a signed profile for RN {rn} with packageManagers.{name} or declare packageManager with an exact {name} version"
                )
            };
        }

        let jdk = options
            .effective
            .jdk
            .clone()
            .or_else(|| profile.map(|profile| profile.jdk.clone()));
        add_tool(
            &mut tools,
            &mut unresolved,
            LayerKind::Jdk,
            jdk,
            platform,
            if options.effective.jdk.is_some() {
                "explicit rn-apk toolchain.jdk override"
            } else {
                "React Native compatibility profile"
            },
            "JDK_VERSION_UNKNOWN",
            "set toolchain.jdk or add a signed RN/JDK compatibility profile",
        )?;

        if let Some(wrapper) = &facts.gradle_wrapper.value {
            add_tool(
                &mut tools,
                &mut unresolved,
                LayerKind::Gradle,
                Some(wrapper.version.clone()),
                platform,
                "project Gradle Wrapper distributionUrl",
                "GRADLE_VERSION_UNKNOWN",
                "repair gradle-wrapper.properties",
            )?;
            match &wrapper.wrapper_jar_sha256 {
                None => unresolved.push(UnresolvedRequirement {
                    id: "GRADLE_WRAPPER_JAR_MISSING".into(),
                    reason: format!("{} is missing", wrapper.wrapper_jar.display()),
                    resolution: "restore android/gradle/wrapper/gradle-wrapper.jar from a trusted Gradle Wrapper distribution".into(),
                }),
                Some(digest) => match self.compatibility_catalog {
                    Some(catalog)
                        if catalog
                            .gradle_wrapper_jars
                            .get(&wrapper.version)
                            .is_some_and(|trusted| {
                                trusted
                                    .iter()
                                    .any(|candidate| candidate.eq_ignore_ascii_case(digest))
                            }) => {}
                    Some(_) => unresolved.push(UnresolvedRequirement {
                        id: "GRADLE_WRAPPER_JAR_UNTRUSTED".into(),
                        reason: format!(
                            "Gradle Wrapper JAR digest {digest} is not trusted for Gradle {}",
                            wrapper.version
                        ),
                        resolution: "restore a catalog-approved gradle-wrapper.jar or update the signed catalog".into(),
                    }),
                    None => unresolved.push(UnresolvedRequirement {
                        id: "GRADLE_WRAPPER_JAR_TRUST_UNKNOWN".into(),
                        reason: "no verified catalog is available to authenticate gradle-wrapper.jar".into(),
                        resolution: "supply a verified signed catalog containing the Wrapper JAR digest".into(),
                    }),
                },
            }
        } else {
            unresolved.push(UnresolvedRequirement {
                id: "GRADLE_WRAPPER_UNKNOWN".into(),
                reason: facts.gradle_wrapper.reason.clone(),
                resolution: "restore android/gradle/wrapper/gradle-wrapper.properties".into(),
            });
        }

        let exact_compile_sdk = options.effective.compile_sdk.or(facts.compile_sdk.value);
        let compile_sdk = exact_compile_sdk.or_else(|| {
            options
                .probe
                .then(|| profile.and_then(|value| value.default_compile_sdk))
                .flatten()
        });
        add_tool(
            &mut tools,
            &mut unresolved,
            LayerKind::AndroidPlatform,
            compile_sdk.map(|value| value.to_string()),
            platform,
            if options.effective.compile_sdk.is_some() {
                "explicit rn-apk toolchain.compile_sdk override"
            } else {
                &facts.compile_sdk.reason
            },
            "COMPILE_SDK_UNKNOWN",
            "set toolchain.compile_sdk or run a trusted Gradle model probe",
        )?;
        if options.probe && exact_compile_sdk.is_none() && compile_sdk.is_some() {
            unresolved.push(UnresolvedRequirement {
                id: "COMPILE_SDK_AWAITING_PROBE".into(),
                reason: "bootstrap platform comes from the compatibility profile".into(),
                resolution: "run the trusted Gradle model probe before finalizing the plan".into(),
            });
        }

        let exact_build_tools = options
            .effective
            .build_tools
            .clone()
            .or_else(|| facts.build_tools.value.clone());
        let build_tools = exact_build_tools.clone().or_else(|| {
            options
                .probe
                .then(|| profile.and_then(|value| value.default_build_tools.clone()))
                .flatten()
        });
        add_tool(
            &mut tools,
            &mut unresolved,
            LayerKind::AndroidBuildTools,
            build_tools.clone(),
            platform,
            if options.effective.build_tools.is_some() {
                "explicit rn-apk toolchain.build_tools override"
            } else {
                &facts.build_tools.reason
            },
            "BUILD_TOOLS_UNKNOWN",
            "set toolchain.build_tools or run a trusted Gradle model probe",
        )?;
        if options.probe && exact_build_tools.is_none() && build_tools.is_some() {
            unresolved.push(UnresolvedRequirement {
                id: "BUILD_TOOLS_AWAITING_PROBE".into(),
                reason: "bootstrap Build Tools come from the compatibility profile".into(),
                resolution: "run the trusted Gradle model probe before finalizing the plan".into(),
            });
        }
        if options.probe {
            for version in profile
                .into_iter()
                .flat_map(|profile| &profile.additional_build_tools)
            {
                push_exact_tool(
                    &mut tools,
                    LayerKind::AndroidBuildTools,
                    version.clone(),
                    platform,
                    "supplemental Build Tools from signed compatibility profile",
                )?;
            }
        }

        if options.probe {
            add_tool(
                &mut tools,
                &mut unresolved,
                LayerKind::GradleProbe,
                profile.and_then(|value| value.gradle_probe.clone()),
                platform,
                "signed AGP-family model adapter from the React Native compatibility profile",
                "GRADLE_PROBE_VERSION_UNKNOWN",
                "add an exact gradle_probe version to the signed compatibility profile",
            )?;
        }

        let exact_ndk = options
            .effective
            .ndk
            .clone()
            .or_else(|| facts.ndk.value.clone());
        let ndk = exact_ndk.clone().or_else(|| {
            options
                .probe
                .then(|| profile.and_then(|profile| profile.default_ndk.clone()))
                .flatten()
        });
        if facts.native.native_source || options.probe {
            add_tool(
                &mut tools,
                &mut unresolved,
                LayerKind::Ndk,
                ndk.clone(),
                platform,
                &facts.ndk.reason,
                "NDK_VERSION_UNKNOWN",
                "declare ndkVersion, set toolchain.ndk, or run the model probe",
            )?;
            if options.probe && exact_ndk.is_none() && ndk.is_some() {
                unresolved.push(UnresolvedRequirement {
                    id: "NDK_AWAITING_PROBE".into(),
                    reason: "bootstrap NDK comes from the compatibility profile".into(),
                    resolution: "run the trusted Gradle model probe before finalizing the plan"
                        .into(),
                });
            }
        }
        let exact_cmake = options
            .effective
            .cmake
            .clone()
            .or_else(|| facts.cmake.value.clone());
        let cmake = exact_cmake.clone().or_else(|| {
            options
                .probe
                .then(|| profile.and_then(|profile| profile.default_cmake.clone()))
                .flatten()
        });
        if facts.native.cmake || options.probe {
            add_tool(
                &mut tools,
                &mut unresolved,
                LayerKind::Cmake,
                cmake.clone(),
                platform,
                &facts.cmake.reason,
                "CMAKE_VERSION_UNKNOWN",
                "declare CMake version, set toolchain.cmake, or run the model probe",
            )?;
            if options.probe && exact_cmake.is_none() && cmake.is_some() {
                unresolved.push(UnresolvedRequirement {
                    id: "CMAKE_AWAITING_PROBE".into(),
                    reason: "bootstrap CMake comes from the compatibility profile".into(),
                    resolution: "run the trusted Gradle model probe before finalizing the plan"
                        .into(),
                });
            }
        }

        if facts.react_native.value.is_none() {
            unresolved.push(UnresolvedRequirement {
                id: "RN_VERSION_UNKNOWN".into(),
                reason: facts.react_native.reason.clone(),
                resolution:
                    "use a supported immutable lockfile containing an exact react-native resolution"
                        .into(),
            });
        }
        if facts.android_gradle_plugin.value.is_none() {
            unresolved.push(UnresolvedRequirement {
                id: "ANDROID_GRADLE_PLUGIN_UNKNOWN".into(),
                reason: facts.android_gradle_plugin.reason.clone(),
                resolution: "run the trusted Gradle model probe".into(),
            });
        }
        if facts.min_sdk.value.is_none() {
            unresolved.push(UnresolvedRequirement {
                id: "MIN_SDK_UNKNOWN".into(),
                reason: facts.min_sdk.reason.clone(),
                resolution: "run the trusted Gradle model probe".into(),
            });
        }
        if facts.target_sdk.value.is_none() {
            unresolved.push(UnresolvedRequirement {
                id: "TARGET_SDK_UNKNOWN".into(),
                reason: facts.target_sdk.reason.clone(),
                resolution: "run the trusted Gradle model probe".into(),
            });
        }
        let hermes_enabled = facts.hermes_enabled.value;
        if hermes_enabled.is_none() {
            unresolved.push(UnresolvedRequirement {
                id: "HERMES_MODE_UNKNOWN".into(),
                reason: facts.hermes_enabled.reason.clone(),
                resolution:
                    "declare hermesEnabled in android/gradle.properties or run the model probe"
                        .into(),
            });
        }
        if options.effective.sandbox == SandboxPolicy::Strict {
            let network = if matches!(
                options.effective.network,
                rn_apk_core::config::NetworkPolicy::Build
            ) {
                SandboxNetwork::Allow
            } else {
                SandboxNetwork::Deny
            };
            if let Err(error) = SandboxCapabilities::detect().require_strict(network) {
                unresolved.push(UnresolvedRequirement {
                    id: "STRICT_SANDBOX_UNAVAILABLE".into(),
                    reason: error.summary,
                    resolution: "enable unprivileged user namespaces and Landlock/seccomp, or explicitly select sandbox=standard".into(),
                });
            }
        }

        let (engine, engine_reason) = match options.effective.engine {
            Engine::Auto => (
                Engine::Compat,
                "auto selected compat because no exact signed HostPack matches all project facts"
                    .into(),
            ),
            Engine::Compat => (
                Engine::Compat,
                "compat engine was explicitly requested".into(),
            ),
            Engine::Shell => {
                unresolved.push(UnresolvedRequirement {
                    id: "SHELL_HOSTPACK_UNAVAILABLE".into(),
                    reason: "no signed HostPack matches the exact runtime ABI, architecture, JS engine, SDK, ABI and capability request".into(),
                    resolution: "select an exact catalog HostPack or use engine=compat".into(),
                });
                (
                    Engine::Shell,
                    "shell engine was explicitly requested".into(),
                )
            }
        };

        let entry_file = options
            .entry_file
            .clone()
            .or_else(|| detect_entry_file(&facts.project_root))
            .unwrap_or_else(|| PathBuf::from("index.js"));
        let mut fact_map = BTreeMap::new();
        insert_fact(&mut fact_map, "reactNative", &facts.react_native);
        insert_fact(&mut fact_map, "nodeConstraint", &facts.node_constraint);
        insert_fact(
            &mut fact_map,
            "androidGradlePlugin",
            &facts.android_gradle_plugin,
        );
        insert_fact(&mut fact_map, "buildTools", &facts.build_tools);
        insert_fact(&mut fact_map, "compileSdk", &facts.compile_sdk);
        insert_fact(&mut fact_map, "minSdk", &facts.min_sdk);
        insert_fact(&mut fact_map, "targetSdk", &facts.target_sdk);
        insert_fact(&mut fact_map, "ndk", &facts.ndk);
        insert_fact(&mut fact_map, "cmake", &facts.cmake);
        insert_fact(&mut fact_map, "hermesEnabled", &facts.hermes_enabled);
        if let Some(wrapper) = &facts.gradle_wrapper.value {
            fact_map.insert(
                "gradleDistributionUrl".into(),
                wrapper.distribution_url.clone(),
            );
            if let Some(checksum) = &wrapper.distribution_sha256 {
                fact_map.insert("gradleDistributionSha256".into(), checksum.clone());
            }
            if let Some(checksum) = &wrapper.wrapper_jar_sha256 {
                fact_map.insert("gradleWrapperJarSha256".into(), checksum.clone());
            }
        }
        if let Some(profile) = profile {
            fact_map.insert("compatibilityProfile".into(), profile.id.clone());
        }
        fact_map.insert(
            "universalApkRequired".into(),
            options.effective.universal_apk.to_string(),
        );

        let body = PlanBody {
            project_digest: facts.source_digest.clone(),
            project_name: facts.name.clone(),
            project_root: facts.project_root.clone(),
            workspace_root: facts.workspace_root.clone(),
            android_root: facts.android_root.clone(),
            engine,
            engine_reason,
            module: options.effective.module.clone(),
            variant: options.effective.variant.clone(),
            abis: options.effective.abis.clone(),
            network: options.effective.network,
            sandbox: options.effective.sandbox,
            js: JsPlan {
                package_manager,
                install_policy: options.effective.install,
                entry_file,
                bundle_output: PathBuf::from("generated/assets/index.android.bundle"),
                assets_output: PathBuf::from("generated/res"),
                hermes_enabled,
            },
            shell: None,
            tools,
            unresolved,
            facts: fact_map,
        };
        DraftPlan::new(body)
    }

    fn shell_selection(
        &self,
        facts: &ProjectFacts,
        options: &PlanOptions,
    ) -> Result<Option<ShellSelection<'a>>> {
        let Some(catalog) = self.compatibility_catalog else {
            return Ok(None);
        };
        let Some(react_native) = facts.react_native.value.as_deref() else {
            return Ok(None);
        };
        let Some(runtime_abi) = options.effective.runtime_abi_sha256.as_deref() else {
            return Ok(None);
        };
        if runtime_abi.len() != 64 || !runtime_abi.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                "shell.runtime_abi_sha256 must contain 64 hexadecimal characters",
            ));
        }
        let Some(min_sdk) = facts.min_sdk.value else {
            return Ok(None);
        };
        let Some(target_sdk) = facts.target_sdk.value else {
            return Ok(None);
        };
        let Some(hermes) = facts.hermes_enabled.value else {
            return Ok(None);
        };
        let architecture = if facts.native.new_architecture {
            HostArchitecture::New
        } else {
            HostArchitecture::Legacy
        };
        let js_engine = if hermes {
            HostJsEngine::Hermes
        } else {
            HostJsEngine::Jsc
        };
        let requested_capabilities = parse_capabilities(&options.effective.capabilities)?;
        if facts.native.native_source && requested_capabilities.is_empty() {
            return Ok(None);
        }
        let mut matches = Vec::new();
        for host_pack in &catalog.host_packs {
            if options
                .effective
                .host_pack
                .as_deref()
                .is_some_and(|id| id != host_pack.id)
                || host_pack.platform != options.host_platform
                || host_pack.react_native != react_native
                || !host_pack
                    .runtime_abi_sha256
                    .eq_ignore_ascii_case(runtime_abi)
                || host_pack.architecture != architecture
                || host_pack.js_engine != js_engine
                || host_pack.min_sdk != min_sdk
                || target_sdk > host_pack.max_target_sdk
                || options
                    .effective
                    .abis
                    .iter()
                    .any(|abi| !host_pack.abis.contains(abi))
                || (hermes
                    && options.effective.hermes_bytecode_abi.as_deref()
                        != host_pack.bytecode_abi.as_deref())
            {
                continue;
            }
            let mut selected_capabilities = Vec::new();
            let mut compatible = true;
            for (id, version) in &requested_capabilities {
                if let Some(capability) = host_pack
                    .capabilities
                    .iter()
                    .find(|item| item.id == id.as_str() && item.version == version.as_str())
                {
                    selected_capabilities.push(capability.clone());
                } else {
                    compatible = false;
                    break;
                }
            }
            if compatible {
                matches.push(ShellSelection {
                    profile: host_pack,
                    capabilities: selected_capabilities,
                });
            }
        }
        match matches.len() {
            0 => Ok(None),
            1 => Ok(matches.pop()),
            _ => Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                "multiple signed HostPacks match the exact shell request",
            )),
        }
    }

    fn draft_shell(
        &self,
        facts: &ProjectFacts,
        options: &PlanOptions,
        selection: ShellSelection<'a>,
    ) -> Result<DraftPlan> {
        let catalog = self.compatibility_catalog.ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                "shell planning requires a signed catalog",
            )
        })?;
        let profile = self.compatibility_profile(facts)?;
        let mut tools = Vec::new();
        let mut unresolved = Vec::new();
        let platform = &options.host_platform;
        add_tool(
            &mut tools,
            &mut unresolved,
            LayerKind::Node,
            options
                .effective
                .node
                .clone()
                .or_else(|| profile.map(|value| value.node.clone())),
            platform,
            "portable Node selected for the shell Metro stage",
            "NODE_VERSION_UNKNOWN",
            "select an exact Node layer",
        )?;
        let package_manager = facts.package_manager.value.clone();
        if let Some(manager) = &package_manager {
            add_tool(
                &mut tools,
                &mut unresolved,
                manager.kind.layer_kind(),
                manager.version.clone(),
                platform,
                &manager.reason,
                "PACKAGE_MANAGER_VERSION_UNKNOWN",
                "declare packageManager with an exact version",
            )?;
        } else {
            unresolved.push(UnresolvedRequirement {
                id: "JS_LOCKFILE_MISSING".into(),
                reason: facts.package_manager.reason.clone(),
                resolution: "add exactly one immutable package-manager lockfile".into(),
            });
        }
        add_catalog_layer_tool(
            &mut tools,
            catalog,
            &selection.profile.layer_id,
            "exact signed HostPack runtime/profile match",
        )?;
        for capability in &selection.capabilities {
            add_catalog_layer_tool(
                &mut tools,
                catalog,
                &capability.layer_id,
                "exact signed shell capability match",
            )?;
        }
        if let Some(layer_id) = &selection.profile.signing_runtime_layer_id {
            add_catalog_layer_tool(
                &mut tools,
                catalog,
                layer_id,
                "minimal hermetic signing runtime selected by HostPack",
            )?;
        } else {
            unresolved.push(UnresolvedRequirement {
                id: "SHELL_SIGNING_RUNTIME_UNKNOWN".into(),
                reason: "HostPack does not bind a hermetic signing runtime".into(),
                resolution: "publish a HostPack with an exact signing-runtime layer".into(),
            });
        }
        add_tool(
            &mut tools,
            &mut unresolved,
            LayerKind::AndroidPlatform,
            Some(selection.profile.compile_sdk.to_string()),
            platform,
            "HostPack compile SDK",
            "COMPILE_SDK_UNKNOWN",
            "repair the HostPack profile",
        )?;
        add_tool(
            &mut tools,
            &mut unresolved,
            LayerKind::AndroidBuildTools,
            Some(selection.profile.build_tools.clone()),
            platform,
            "HostPack direct AAPT2/signing tools",
            "BUILD_TOOLS_UNKNOWN",
            "repair the HostPack profile",
        )?;
        let application_id = options.effective.application_id.clone().unwrap_or_default();
        if !valid_application_id(&application_id) {
            unresolved.push(UnresolvedRequirement {
                id: "SHELL_APPLICATION_ID_INVALID".into(),
                reason: "shell.application_id is absent or not a valid Android application ID"
                    .into(),
                resolution: "set shell.application_id to a dotted Java-style identifier".into(),
            });
        }
        if options.effective.version_code == 0 || options.effective.version_name.is_empty() {
            unresolved.push(UnresolvedRequirement {
                id: "SHELL_VERSION_INVALID".into(),
                reason: "shell versionCode/versionName must be non-zero and non-empty".into(),
                resolution: "set shell.version_code and shell.version_name".into(),
            });
        }
        if options.effective.sandbox == SandboxPolicy::Strict {
            let network = if matches!(
                options.effective.network,
                rn_apk_core::config::NetworkPolicy::Build
            ) {
                SandboxNetwork::Allow
            } else {
                SandboxNetwork::Deny
            };
            if let Err(error) = SandboxCapabilities::detect().require_strict(network) {
                unresolved.push(UnresolvedRequirement {
                    id: "STRICT_SANDBOX_UNAVAILABLE".into(),
                    reason: error.summary,
                    resolution: "enable strict Linux kernel primitives or select sandbox=standard"
                        .into(),
                });
            }
        }
        let target_sdk = facts
            .target_sdk
            .value
            .unwrap_or(selection.profile.max_target_sdk);
        let entry_file = options
            .entry_file
            .clone()
            .or_else(|| detect_entry_file(&facts.project_root))
            .unwrap_or_else(|| PathBuf::from("index.js"));
        let shell = ShellPlan {
            host_pack_id: selection.profile.id.clone(),
            host_pack_layer_id: selection.profile.layer_id.clone(),
            runtime_abi_sha256: selection.profile.runtime_abi_sha256.clone(),
            schema_version: selection.profile.schema_version,
            application_class: selection.profile.application_class.clone(),
            activity_class: selection.profile.activity_class.clone(),
            component_metadata_key: selection.profile.component_metadata_key.clone(),
            component_name: facts.name.clone(),
            compile_sdk: selection.profile.compile_sdk,
            build_tools: selection.profile.build_tools.clone(),
            min_sdk: selection.profile.min_sdk,
            target_sdk,
            capabilities: selection
                .capabilities
                .iter()
                .map(|item| ShellCapabilityPlan {
                    id: item.id.clone(),
                    version: item.version.clone(),
                    layer_id: item.layer_id.clone(),
                })
                .collect(),
            signing_runtime_layer_id: selection.profile.signing_runtime_layer_id.clone(),
            reference_inventory_sha256: selection.profile.reference_inventory_sha256.clone(),
            app: ShellAppConfig {
                application_id,
                version_code: options.effective.version_code,
                version_name: options.effective.version_name.clone(),
                label: options
                    .effective
                    .label
                    .clone()
                    .unwrap_or_else(|| facts.name.clone()),
            },
        };
        let mut fact_map = BTreeMap::new();
        fact_map.insert("reactNative".into(), selection.profile.react_native.clone());
        fact_map.insert("hostPack".into(), selection.profile.id.clone());
        fact_map.insert(
            "runtimeAbiSha256".into(),
            selection.profile.runtime_abi_sha256.clone(),
        );
        fact_map.insert(
            "compileSdk".into(),
            selection.profile.compile_sdk.to_string(),
        );
        fact_map.insert("buildTools".into(), selection.profile.build_tools.clone());
        fact_map.insert("minSdk".into(), selection.profile.min_sdk.to_string());
        fact_map.insert("targetSdk".into(), target_sdk.to_string());
        DraftPlan::new(PlanBody {
            project_digest: facts.source_digest.clone(),
            project_name: facts.name.clone(),
            project_root: facts.project_root.clone(),
            workspace_root: facts.workspace_root.clone(),
            android_root: facts.android_root.clone(),
            engine: Engine::Shell,
            engine_reason: "exact signed HostPack/capability match".into(),
            module: options.effective.module.clone(),
            variant: options.effective.variant.clone(),
            abis: options.effective.abis.clone(),
            network: options.effective.network,
            sandbox: options.effective.sandbox,
            js: JsPlan {
                package_manager,
                install_policy: options.effective.install,
                entry_file,
                bundle_output: PathBuf::from("generated/assets/index.android.bundle"),
                assets_output: PathBuf::from("generated/res"),
                hermes_enabled: facts.hermes_enabled.value,
            },
            shell: Some(shell),
            tools,
            unresolved,
            facts: fact_map,
        })
    }

    pub fn finalize(&self, draft: &DraftPlan, catalog: &Catalog) -> Result<FinalPlan> {
        draft.verify_digest()?;
        catalog.validate()?;
        if !draft.body.unresolved.is_empty() {
            return Err(RnApkError::new(
                ErrorId::PlanIncomplete,
                ErrorCategory::Project,
                format!(
                    "DraftPlan has {} unresolved requirement(s)",
                    draft.body.unresolved.len()
                ),
            ));
        }
        let tools = self.resolve_draft_tools(draft, catalog)?;
        let catalog_digest = canonical_digest(catalog)?;
        FinalPlan::new(FinalPlanBody {
            draft_digest: draft.digest.clone(),
            plan: draft.body.clone(),
            catalog_sequence: catalog.sequence,
            catalog_digest,
            tools,
        })
    }

    pub fn bootstrap(&self, draft: &DraftPlan, catalog: &Catalog) -> Result<BootstrapPlan> {
        draft.verify_digest()?;
        catalog.validate()?;
        if let Some(blocker) = draft
            .body
            .unresolved
            .iter()
            .find(|item| !probe_resolvable_requirement(&item.id))
        {
            return Err(RnApkError::new(
                ErrorId::PlanIncomplete,
                ErrorCategory::Project,
                format!("{} before Gradle probe: {}", blocker.id, blocker.reason),
            )
            .hint(blocker.resolution.clone()));
        }
        for required in [
            LayerKind::Jdk,
            LayerKind::Gradle,
            LayerKind::AndroidPlatform,
            LayerKind::AndroidBuildTools,
            LayerKind::GradleProbe,
        ] {
            if !draft.body.tools.iter().any(|tool| tool.kind == required) {
                return Err(RnApkError::new(
                    ErrorId::PlanIncomplete,
                    ErrorCategory::Toolchain,
                    format!("Gradle probe bootstrap has no {required:?} layer"),
                ));
            }
        }
        let bootstrap_requirements: Vec<_> = draft
            .body
            .tools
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
        let tools =
            self.resolve_tool_requirements(&draft.body, &bootstrap_requirements, catalog)?;
        BootstrapPlan::new(BootstrapPlanBody {
            draft: draft.clone(),
            catalog_sequence: catalog.sequence,
            catalog_digest: canonical_digest(catalog)?,
            tools,
        })
    }

    pub fn revise_from_probe(
        &self,
        draft: &DraftPlan,
        probed: &ProbedAndroidFacts,
        catalog: &Catalog,
    ) -> Result<DraftPlan> {
        draft.verify_digest()?;
        catalog.validate()?;
        if probed.module != draft.body.module || probed.variant != draft.body.variant {
            return Err(RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                "Gradle model selection differs from the requested module or variant",
            ));
        }
        if probed.compile_sdk == 0
            || probed.min_sdk == 0
            || probed.target_sdk == 0
            || probed.build_tools.is_empty()
            || probed.android_gradle_plugin.is_empty()
            || !probed.assemble_task.starts_with(':')
        {
            return Err(RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                "Gradle model omitted a required exact Android fact",
            ));
        }
        for abi in &probed.abi_filters {
            validate_abis(std::slice::from_ref(abi))?;
        }

        let mut body = draft.body.clone();
        let bootstrap_ndk = body
            .tools
            .iter()
            .find(|tool| tool.kind == LayerKind::Ndk)
            .map(|tool| tool.version.clone());
        let bootstrap_cmake = body
            .tools
            .iter()
            .find(|tool| tool.kind == LayerKind::Cmake)
            .map(|tool| tool.version.clone());
        body.tools.retain(|tool| {
            matches!(
                tool.kind,
                LayerKind::Node
                    | LayerKind::Npm
                    | LayerKind::Pnpm
                    | LayerKind::Yarn
                    | LayerKind::Jdk
                    | LayerKind::Gradle
                    | LayerKind::GradleProbe
            )
        });
        body.unresolved
            .retain(|item| !probe_resolvable_requirement(&item.id));
        let platform = body
            .tools
            .first()
            .map(|tool| tool.platform.clone())
            .ok_or_else(|| {
                RnApkError::new(
                    ErrorId::PlanInvalid,
                    ErrorCategory::Project,
                    "probe revision has no bootstrap platform",
                )
            })?;
        push_exact_tool(
            &mut body.tools,
            LayerKind::AndroidPlatform,
            probed.compile_sdk.to_string(),
            &platform,
            "exact compileSdk from trusted Gradle model",
        )?;
        push_exact_tool(
            &mut body.tools,
            LayerKind::AndroidBuildTools,
            probed.build_tools.clone(),
            &platform,
            "exact Build Tools version from trusted Gradle model",
        )?;
        let profile = body.facts.get("compatibilityProfile").and_then(|id| {
            catalog
                .compatibility
                .iter()
                .find(|profile| &profile.id == id)
        });
        for version in profile
            .into_iter()
            .flat_map(|profile| &profile.additional_build_tools)
        {
            if version != &probed.build_tools {
                push_exact_tool(
                    &mut body.tools,
                    LayerKind::AndroidBuildTools,
                    version.clone(),
                    &platform,
                    "supplemental Build Tools from signed compatibility profile",
                )?;
            }
        }

        let selected_ndk = probed.ndk.clone().or(bootstrap_ndk);
        if probed.native_build || probed.new_architecture {
            if let Some(version) = selected_ndk.clone() {
                push_exact_tool(
                    &mut body.tools,
                    LayerKind::Ndk,
                    version,
                    &platform,
                    "exact NDK version from trusted Gradle model",
                )?;
            } else {
                body.unresolved.push(UnresolvedRequirement {
                    id: "NDK_VERSION_UNKNOWN".into(),
                    reason: "native build is enabled but the Gradle model has no exact NDK version"
                        .into(),
                    resolution: "declare android.ndkVersion or select an exact toolchain override"
                        .into(),
                });
            }
        }
        let selected_cmake = probed.cmake.clone().or(bootstrap_cmake);
        if let Some(version) = selected_cmake.clone() {
            push_exact_tool(
                &mut body.tools,
                LayerKind::Cmake,
                version,
                &platform,
                "exact CMake version from trusted Gradle model",
            )?;
        }

        if !probed.abi_filters.is_empty()
            && body
                .abis
                .iter()
                .any(|abi| !probed.abi_filters.contains(abi))
        {
            body.unresolved.push(UnresolvedRequirement {
                id: "ABI_FILTER_MISMATCH".into(),
                reason: format!(
                    "requested ABIs {:?} are not covered by model filters {:?}",
                    body.abis, probed.abi_filters
                ),
                resolution: "choose ABIs emitted by the selected variant".into(),
            });
        }

        let universal_required = body
            .facts
            .get("universalApkRequired")
            .is_some_and(|value| value == "true");
        if universal_required
            && !probed.has_single_apk
            && !probed.has_universal_apk
            && probed.bundle_available
        {
            let profile = body
                .facts
                .get("compatibilityProfile")
                .and_then(|id| catalog.compatibility.iter().find(|value| &value.id == id));
            add_tool(
                &mut body.tools,
                &mut body.unresolved,
                LayerKind::Bundletool,
                profile.and_then(|value| value.bundletool.clone()),
                &platform,
                "split-only variant requires a universal bundletool conversion",
                "BUNDLETOOL_VERSION_UNKNOWN",
                "add an exact bundletool version to the signed compatibility profile",
            )?;
        }

        body.js.hermes_enabled = probed.hermes_enabled;
        body.facts.insert(
            "androidGradlePlugin".into(),
            probed.android_gradle_plugin.clone(),
        );
        body.facts
            .insert("compileSdk".into(), probed.compile_sdk.to_string());
        body.facts
            .insert("minSdk".into(), probed.min_sdk.to_string());
        body.facts
            .insert("targetSdk".into(), probed.target_sdk.to_string());
        body.facts
            .insert("buildTools".into(), probed.build_tools.clone());
        body.facts
            .insert("assembleTask".into(), probed.assemble_task.clone());
        if let Some(task) = &probed.bundle_task {
            body.facts.insert("bundleTask".into(), task.clone());
        }
        if let Some(version) = &selected_ndk {
            body.facts.insert("ndk".into(), version.clone());
        }
        if let Some(version) = &selected_cmake {
            body.facts.insert("cmake".into(), version.clone());
        }
        body.facts.insert(
            "newArchitecture".into(),
            probed.new_architecture.to_string(),
        );
        body.facts
            .insert("nativeBuild".into(), probed.native_build.to_string());
        DraftPlan::new(body)
    }

    fn resolve_draft_tools(
        &self,
        draft: &DraftPlan,
        catalog: &Catalog,
    ) -> Result<Vec<ResolvedTool>> {
        self.resolve_tool_requirements(&draft.body, &draft.body.tools, catalog)
    }

    fn resolve_tool_requirements(
        &self,
        plan: &crate::model::PlanBody,
        requirements: &[ToolRequirement],
        catalog: &Catalog,
    ) -> Result<Vec<ResolvedTool>> {
        let mut tools = Vec::with_capacity(requirements.len());
        for requirement in requirements {
            let layer = if let Some(layer_id) = &requirement.layer_id {
                let layer = catalog.layer(layer_id).ok_or_else(|| {
                    RnApkError::new(
                        ErrorId::CatalogLayerMissing,
                        ErrorCategory::Toolchain,
                        format!("catalog has no explicitly selected layer {layer_id}"),
                    )
                })?;
                if layer.kind != requirement.kind
                    || layer.version != requirement.version
                    || layer.platform != requirement.platform
                {
                    return Err(RnApkError::new(
                        ErrorId::PlanInvalid,
                        ErrorCategory::Toolchain,
                        format!("selected layer {layer_id} differs from its requirement"),
                    ));
                }
                layer
            } else {
                catalog.resolve(
                    requirement.kind.clone(),
                    &requirement.version,
                    &requirement.platform,
                )?
            };
            if requirement.kind == LayerKind::Gradle {
                // The compat engine executes the catalog Gradle binary, not the project's
                // distributionUrl. Mirrors/aliases are therefore allowed; trust is bound by
                // exact Gradle version, catalog archive digest, optional Wrapper distribution
                // checksum, and the authenticated gradle-wrapper.jar digest below.
                if let Some(checksum) = plan.facts.get("gradleDistributionSha256")
                    && !layer.archive.sha256.eq_ignore_ascii_case(checksum)
                {
                    return Err(RnApkError::new(
                        ErrorId::DigestMismatch,
                        ErrorCategory::Toolchain,
                        "catalog Gradle digest differs from distributionSha256Sum",
                    ));
                }
                let wrapper_jar_sha256 =
                    plan.facts.get("gradleWrapperJarSha256").ok_or_else(|| {
                        RnApkError::new(
                            ErrorId::PlanInvalid,
                            ErrorCategory::Toolchain,
                            "DraftPlan does not contain an authenticated Gradle Wrapper JAR digest",
                        )
                    })?;
                let wrapper_jar_is_trusted = catalog
                    .gradle_wrapper_jars
                    .get(&requirement.version)
                    .is_some_and(|trusted| {
                        trusted
                            .iter()
                            .any(|candidate| candidate.eq_ignore_ascii_case(wrapper_jar_sha256))
                    });
                if !wrapper_jar_is_trusted {
                    return Err(RnApkError::new(
                        ErrorId::PlanInvalid,
                        ErrorCategory::Toolchain,
                        "Gradle Wrapper JAR digest is not trusted by the catalog",
                    ));
                }
            }
            let mut requirement = requirement.clone();
            requirement.layer_id = Some(layer.id.clone());
            tools.push(ResolvedTool {
                requirement,
                layer_id: layer.id.clone(),
                archive_sha256: layer.archive.sha256.clone(),
            });
        }
        Ok(tools)
    }

    pub fn doctor(&self, facts: &ProjectFacts, options: &PlanOptions) -> Result<DoctorReport> {
        let draft = self.draft(facts, options)?;
        Ok(DoctorReport {
            schema: "rn-apk.doctor/v1".into(),
            ok: draft.body.unresolved.is_empty(),
            project: facts.project_root.clone(),
            facts: facts.clone(),
            sandbox_capabilities: SandboxCapabilities::detect(),
            blockers: draft.body.unresolved,
        })
    }

    fn compatibility_profile(&self, facts: &ProjectFacts) -> Result<Option<&CompatibilityProfile>> {
        let (Some(catalog), Some(rn)) = (
            self.compatibility_catalog,
            facts.react_native.value.as_deref(),
        ) else {
            return Ok(None);
        };
        let version = Version::parse(rn).map_err(|error| {
            RnApkError::new(
                ErrorId::LockfileInvalid,
                ErrorCategory::Project,
                format!("locked React Native version {rn} is not semantic-version compatible"),
            )
            .caused_by(error)
        })?;
        let mut matches = Vec::new();
        for profile in &catalog.compatibility {
            let requirement = VersionReq::parse(&profile.react_native).map_err(|error| {
                RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    format!(
                        "compatibility profile {} has an invalid RN range",
                        profile.id
                    ),
                )
                .caused_by(error)
            })?;
            if requirement.matches(&version) {
                matches.push(profile);
            }
        }
        match matches.as_slice() {
            [] => Ok(None),
            [profile] => Ok(Some(*profile)),
            _ => Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("multiple compatibility profiles match React Native {rn}"),
            )),
        }
    }
}

fn push_exact_tool(
    tools: &mut Vec<ToolRequirement>,
    kind: LayerKind,
    version: String,
    platform: &str,
    reason: &str,
) -> Result<()> {
    validate_exact_version(&version)?;
    tools.push(ToolRequirement {
        kind,
        version,
        platform: platform.into(),
        reason: reason.into(),
        layer_id: None,
    });
    Ok(())
}

fn package_manager_name(kind: crate::model::PackageManagerKind) -> &'static str {
    match kind {
        crate::model::PackageManagerKind::Npm => "npm",
        crate::model::PackageManagerKind::Pnpm => "pnpm",
        crate::model::PackageManagerKind::Yarn => "yarn",
    }
}

fn add_catalog_layer_tool(
    tools: &mut Vec<ToolRequirement>,
    catalog: &Catalog,
    layer_id: &str,
    reason: &str,
) -> Result<()> {
    let layer = catalog.layer(layer_id).ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogLayerMissing,
            ErrorCategory::Toolchain,
            format!("catalog has no selected shell layer {layer_id}"),
        )
    })?;
    tools.push(ToolRequirement {
        kind: layer.kind.clone(),
        version: layer.version.clone(),
        platform: layer.platform.clone(),
        reason: reason.into(),
        layer_id: Some(layer.id.clone()),
    });
    Ok(())
}

fn parse_capabilities(values: &[String]) -> Result<BTreeMap<String, String>> {
    let mut parsed = BTreeMap::new();
    for value in values {
        let (id, version) = value.rsplit_once('@').ok_or_else(|| {
            RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                format!("shell capability must use id@version: {value}"),
            )
        })?;
        if id.is_empty()
            || !id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/')
            })
        {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                format!("shell capability has an invalid ID: {id}"),
            ));
        }
        validate_exact_version(version)?;
        if parsed.insert(id.into(), version.into()).is_some() {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                format!("shell capability is repeated: {id}"),
            ));
        }
    }
    Ok(parsed)
}

fn valid_application_id(value: &str) -> bool {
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

#[allow(clippy::too_many_arguments)]
fn add_tool(
    tools: &mut Vec<ToolRequirement>,
    unresolved: &mut Vec<UnresolvedRequirement>,
    kind: LayerKind,
    version: Option<String>,
    platform: &str,
    reason: &str,
    unknown_id: &str,
    resolution: &str,
) -> Result<()> {
    if let Some(version) = version {
        validate_exact_version(&version)?;
        tools.push(ToolRequirement {
            kind,
            version,
            platform: platform.into(),
            reason: reason.into(),
            layer_id: None,
        });
    } else {
        unresolved.push(UnresolvedRequirement {
            id: unknown_id.into(),
            reason: reason.into(),
            resolution: resolution.into(),
        });
    }
    Ok(())
}

fn validate_abis(abis: &[String]) -> Result<()> {
    if abis.is_empty() {
        return Err(RnApkError::new(
            ErrorId::InvalidArguments,
            ErrorCategory::Cli,
            "ABI list cannot be empty",
        ));
    }
    for abi in abis {
        if !matches!(abi.as_str(), "arm64-v8a" | "armeabi-v7a" | "x86" | "x86_64") {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                format!("unsupported Android ABI {abi}"),
            ));
        }
    }
    Ok(())
}

fn node_satisfies_constraint(version: &str, constraint: &str) -> std::result::Result<bool, ()> {
    let version = Version::parse(version).map_err(|_| ())?;
    let mut found = false;
    let mut matches = false;
    for alternative in constraint
        .split("||")
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        found = true;
        let requirement = VersionReq::parse(alternative).map_err(|_| ())?;
        matches |= requirement.matches(&version);
    }
    found.then_some(matches).ok_or(())
}

fn detect_entry_file(root: &Path) -> Option<PathBuf> {
    ["index.js", "index.ts", "index.tsx"]
        .into_iter()
        .map(PathBuf::from)
        .find(|relative| root.join(relative).is_file())
}

fn insert_fact<T: std::fmt::Display>(
    output: &mut BTreeMap<String, String>,
    name: &str,
    fact: &crate::model::Fact<T>,
) {
    output.insert(
        name.into(),
        fact.value
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("unknown: {}", fact.reason)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Fact, GradleWrapperFacts, NativeMarkers, PackageManagerFacts, PackageManagerKind,
        ProjectFacts,
    };
    use rn_apk_core::config::{CliOverrides, EffectiveConfig};
    use rn_apk_store::catalog::{
        ArchiveFormat, ArchiveSource, CompatibilityProfile, HostArchitecture, HostJsEngine,
        HostPackProfile, LayerManifest,
    };

    fn layer(id: &str, kind: LayerKind, version: &str, digest: &str, url: &str) -> LayerManifest {
        LayerManifest {
            id: id.into(),
            kind,
            version: version.into(),
            platform: "linux-x86_64".into(),
            archive: ArchiveSource {
                url: url.into(),
                sha256: digest.into(),
                size: 1,
                format: ArchiveFormat::Zip,
                allowed_redirect_hosts: Vec::new(),
            },
            files: Vec::new(),
            expose: Vec::new(),
            entrypoints: BTreeMap::new(),
            dependencies: Vec::new(),
            license: None,
            smoke: None,
        }
    }

    fn facts(root: &Path) -> ProjectFacts {
        ProjectFacts {
            schema: "rn-apk.project-facts/v1".into(),
            project_root: root.into(),
            workspace_root: root.into(),
            android_root: root.join("android"),
            name: "fixture".into(),
            source_digest: "a".repeat(64),
            package_manager: Fact::exact(
                PackageManagerFacts {
                    kind: PackageManagerKind::Npm,
                    version: Some("10.8.0".into()),
                    lockfile: root.join("package-lock.json"),
                    lock_sha256: "b".repeat(64),
                    reason: "lockfile".into(),
                },
                "lockfile",
                root.join("package-lock.json"),
            ),
            react_native: Fact::exact("0.76.1".into(), "lock", root.join("package-lock.json")),
            node_constraint: Fact::exact(">=20".into(), "engines", root.join("package.json")),
            gradle_wrapper: Fact::exact(
                GradleWrapperFacts {
                    properties: root.join("android/gradle-wrapper.properties"),
                    wrapper_jar: root.join("android/gradle-wrapper.jar"),
                    wrapper_jar_sha256: Some("d".repeat(64)),
                    distribution_url:
                        "https://services.gradle.org/distributions/gradle-8.10.2-bin.zip".into(),
                    version: "8.10.2".into(),
                    distribution_sha256: Some("c".repeat(64)),
                },
                "wrapper",
                root.join("android/gradle-wrapper.properties"),
            ),
            android_gradle_plugin: Fact::derived("8.7.2".into(), "script", None),
            compile_sdk: Fact::derived(35, "script", None),
            min_sdk: Fact::derived(24, "script", None),
            target_sdk: Fact::derived(35, "script", None),
            build_tools: Fact::derived("35.0.0".into(), "script", None),
            ndk: Fact::unknown("no native source"),
            cmake: Fact::unknown("no cmake"),
            hermes_enabled: Fact::exact(true, "property", root.join("android/gradle.properties")),
            native: NativeMarkers::default(),
            opaque_inputs: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn each_tool_has_a_reason_and_unknowns_are_explicit() {
        let root = tempfile::tempdir().unwrap();
        let mut facts = facts(root.path());
        facts
            .package_manager
            .value
            .as_mut()
            .expect("fixture package manager")
            .version = None;
        let catalog = Catalog {
            schema: "rn-apk.catalog/v1".into(),
            sequence: 1,
            valid_until_unix: u64::MAX,
            compatibility: vec![CompatibilityProfile {
                id: "rn-076".into(),
                react_native: ">=0.76.0, <0.77.0".into(),
                node: "22.11.0".into(),
                jdk: "17.0.13+11".into(),
                package_managers: BTreeMap::from([("npm".into(), "10.8.0".into())]),
                default_build_tools: None,
                additional_build_tools: Vec::new(),
                default_compile_sdk: None,
                default_ndk: None,
                default_cmake: None,
                gradle_probe: None,
                bundletool: None,
            }],
            gradle_wrapper_jars: BTreeMap::from([("8.10.2".into(), vec!["d".repeat(64)])]),
            host_packs: Vec::new(),
            layers: vec![
                layer(
                    "node",
                    LayerKind::Node,
                    "22.11.0",
                    &format!("{:064x}", 1),
                    "https://example.invalid/node.zip",
                ),
                layer(
                    "npm",
                    LayerKind::Npm,
                    "10.8.0",
                    &format!("{:064x}", 2),
                    "https://example.invalid/npm.zip",
                ),
                layer(
                    "jdk",
                    LayerKind::Jdk,
                    "17.0.13+11",
                    &format!("{:064x}", 3),
                    "https://example.invalid/jdk.zip",
                ),
                // Project facts intentionally use services.gradle.org. The catalog may use
                // an equivalent mirror because execution is bound to this trusted layer.
                layer(
                    "gradle",
                    LayerKind::Gradle,
                    "8.10.2",
                    &"c".repeat(64),
                    "https://downloads.gradle.org/distributions/gradle-8.10.2-bin.zip",
                ),
                layer(
                    "platform",
                    LayerKind::AndroidPlatform,
                    "35",
                    &format!("{:064x}", 5),
                    "https://example.invalid/platform.zip",
                ),
                layer(
                    "build-tools",
                    LayerKind::AndroidBuildTools,
                    "35.0.0",
                    &format!("{:064x}", 6),
                    "https://example.invalid/build-tools.zip",
                ),
            ],
        };
        let effective = EffectiveConfig::resolve(None, &CliOverrides::default());
        let draft = Planner::new(Some(&catalog))
            .draft(&facts, &PlanOptions::new(effective))
            .unwrap();
        assert!(draft.body.unresolved.is_empty());
        assert_eq!(
            draft
                .body
                .js
                .package_manager
                .as_ref()
                .and_then(|manager| manager.version.as_deref()),
            Some("10.8.0")
        );
        // A signed pre-P15 catalog may omit packageManagers entirely.
        let mut old = catalog.clone();
        old.compatibility[0].package_managers.clear();
        let old_planner = Planner::new(Some(&old));
        let blocked = old_planner
            .draft(
                &facts,
                &PlanOptions::new(EffectiveConfig::resolve(None, &CliOverrides::default())),
            )
            .unwrap();
        let error = old_planner.bootstrap(&blocked, &old).unwrap_err();
        assert_eq!(error.id, ErrorId::PlanIncomplete);
        assert!(error.summary.contains("profile 'rn-076' does not pin npm"));
        assert!(error.hints[0].contains("packageManagers.npm"));
        assert_eq!(draft.body.tools.len(), 6);
        assert!(draft.body.tools.iter().all(|tool| !tool.reason.is_empty()));
        draft.verify_digest().unwrap();
        let final_plan = Planner::new(Some(&catalog))
            .finalize(&draft, &catalog)
            .unwrap();
        final_plan.verify_for_catalog(&catalog).unwrap();
    }

    #[test]
    fn missing_profile_explains_node_and_jdk() {
        let root = tempfile::tempdir().unwrap();
        let draft = Planner::new(None)
            .draft(
                &facts(root.path()),
                &PlanOptions::new(EffectiveConfig::resolve(None, &CliOverrides::default())),
            )
            .unwrap();
        let ids: Vec<_> = draft
            .body
            .unresolved
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert!(ids.contains(&"NODE_VERSION_UNKNOWN"));
        assert!(ids.contains(&"JDK_VERSION_UNKNOWN"));
    }

    #[test]
    fn bootstrap_native_and_supplemental_tools_survive_probe_revision() {
        let root = tempfile::tempdir().unwrap();
        let mut facts = facts(root.path());
        facts.native.native_source = true;
        facts.ndk = Fact::derived("27.1.12297006".into(), "fixture", None);
        let catalog = Catalog {
            schema: "rn-apk.catalog/v1".into(),
            sequence: 1,
            valid_until_unix: u64::MAX,
            compatibility: vec![CompatibilityProfile {
                id: "rn-076".into(),
                react_native: ">=0.76.0, <0.77.0".into(),
                node: "22.11.0".into(),
                jdk: "17.0.13+11".into(),
                package_managers: BTreeMap::from([("npm".into(), "10.8.0".into())]),
                default_build_tools: Some("35.0.0".into()),
                additional_build_tools: vec!["34.0.0".into()],
                default_compile_sdk: Some(35),
                default_ndk: Some("27.1.12297006".into()),
                default_cmake: Some("3.22.1".into()),
                gradle_probe: Some("8.7.2-r1".into()),
                bundletool: Some("1.17.2".into()),
            }],
            gradle_wrapper_jars: BTreeMap::from([("8.10.2".into(), vec!["d".repeat(64)])]),
            host_packs: Vec::new(),
            layers: vec![
                layer(
                    "node",
                    LayerKind::Node,
                    "22.11.0",
                    &"1".repeat(64),
                    "https://example.invalid/node.zip",
                ),
                layer(
                    "npm",
                    LayerKind::Npm,
                    "10.8.0",
                    &"2".repeat(64),
                    "https://example.invalid/npm.zip",
                ),
                layer(
                    "jdk",
                    LayerKind::Jdk,
                    "17.0.13+11",
                    &"3".repeat(64),
                    "https://example.invalid/jdk.zip",
                ),
                layer(
                    "gradle",
                    LayerKind::Gradle,
                    "8.10.2",
                    &"c".repeat(64),
                    "https://services.gradle.org/distributions/gradle-8.10.2-bin.zip",
                ),
                layer(
                    "platform",
                    LayerKind::AndroidPlatform,
                    "35",
                    &"5".repeat(64),
                    "https://example.invalid/platform.zip",
                ),
                layer(
                    "build-tools",
                    LayerKind::AndroidBuildTools,
                    "35.0.0",
                    &"6".repeat(64),
                    "https://example.invalid/build-tools.zip",
                ),
                layer(
                    "build-tools-34",
                    LayerKind::AndroidBuildTools,
                    "34.0.0",
                    &"9".repeat(64),
                    "https://example.invalid/build-tools-34.zip",
                ),
                layer(
                    "probe",
                    LayerKind::GradleProbe,
                    "8.7.2-r1",
                    &"7".repeat(64),
                    "https://example.invalid/probe.zip",
                ),
                layer(
                    "ndk",
                    LayerKind::Ndk,
                    "27.1.12297006",
                    &"8".repeat(64),
                    "https://example.invalid/ndk.zip",
                ),
                layer(
                    "cmake",
                    LayerKind::Cmake,
                    "3.22.1",
                    &"a".repeat(64),
                    "https://example.invalid/cmake.zip",
                ),
            ],
        };
        let planner = Planner::new(Some(&catalog));
        let draft = planner
            .draft(
                &facts,
                &PlanOptions::new(EffectiveConfig::resolve(None, &CliOverrides::default()))
                    .with_probe(true),
            )
            .unwrap();
        assert!(
            draft
                .body
                .tools
                .iter()
                .any(|tool| tool.kind == LayerKind::Ndk)
        );
        let bootstrap = planner.bootstrap(&draft, &catalog).unwrap();
        assert!(
            bootstrap
                .body
                .tools
                .iter()
                .any(|tool| tool.requirement.kind == LayerKind::Ndk)
        );
        assert!(
            bootstrap
                .body
                .tools
                .iter()
                .any(|tool| tool.requirement.kind == LayerKind::Cmake)
        );
        assert_eq!(
            bootstrap
                .body
                .tools
                .iter()
                .filter(|tool| tool.requirement.kind == LayerKind::AndroidBuildTools)
                .count(),
            2
        );

        let revised = planner
            .revise_from_probe(
                &draft,
                &ProbedAndroidFacts {
                    module: "app".into(),
                    variant: "release".into(),
                    android_gradle_plugin: "8.7.2".into(),
                    compile_sdk: 35,
                    min_sdk: 24,
                    target_sdk: 35,
                    build_tools: "35.0.0".into(),
                    ndk: Some("27.1.12297006".into()),
                    cmake: None,
                    hermes_enabled: Some(true),
                    abi_filters: Vec::new(),
                    assemble_task: ":app:assembleRelease".into(),
                    bundle_task: Some(":app:bundleRelease".into()),
                    has_single_apk: true,
                    has_universal_apk: true,
                    bundle_available: true,
                    native_build: true,
                    new_architecture: true,
                },
                &catalog,
            )
            .unwrap();
        let final_plan = planner.finalize(&revised, &catalog).unwrap();
        assert!(
            final_plan
                .body
                .tools
                .iter()
                .any(|tool| tool.requirement.kind == LayerKind::Ndk)
        );
        assert!(
            final_plan
                .body
                .tools
                .iter()
                .any(|tool| tool.requirement.kind == LayerKind::Cmake)
        );
        assert!(final_plan.body.tools.iter().any(|tool| {
            tool.requirement.kind == LayerKind::AndroidBuildTools
                && tool.requirement.version == "34.0.0"
        }));
    }

    #[test]
    fn exact_hostpack_plan_contains_no_gradle_jdk_or_native_tool_layers() {
        let root = tempfile::tempdir().unwrap();
        let catalog = Catalog {
            schema: "rn-apk.catalog/v1".into(),
            sequence: 3,
            valid_until_unix: u64::MAX,
            compatibility: vec![CompatibilityProfile {
                id: "rn-076".into(),
                react_native: ">=0.76.0, <0.77.0".into(),
                node: "22.11.0".into(),
                jdk: "17.0.13+11".into(),
                package_managers: BTreeMap::from([("npm".into(), "10.8.0".into())]),
                default_build_tools: Some("35.0.0".into()),
                additional_build_tools: Vec::new(),
                default_compile_sdk: Some(35),
                default_ndk: None,
                default_cmake: None,
                gradle_probe: None,
                bundletool: None,
            }],
            gradle_wrapper_jars: BTreeMap::new(),
            host_packs: vec![HostPackProfile {
                id: "rn-076-hermes-legacy".into(),
                layer_id: "hostpack".into(),
                platform: "linux-x86_64".into(),
                react_native: "0.76.1".into(),
                runtime_abi_sha256: "9".repeat(64),
                architecture: HostArchitecture::Legacy,
                js_engine: HostJsEngine::Hermes,
                bytecode_abi: Some("hbc-96".into()),
                schema_version: 1,
                application_class: "dev.rnapk.host.MainApplication".into(),
                activity_class: "dev.rnapk.host.MainActivity".into(),
                component_metadata_key: "dev.rnapk.component".into(),
                compile_sdk: 35,
                build_tools: "35.0.0".into(),
                min_sdk: 24,
                max_target_sdk: 35,
                abis: vec!["arm64-v8a".into(), "armeabi-v7a".into(), "x86_64".into()],
                capabilities: Vec::new(),
                signing_runtime_layer_id: Some("signing-runtime".into()),
                reference_inventory_sha256: "8".repeat(64),
            }],
            layers: vec![
                layer(
                    "node",
                    LayerKind::Node,
                    "22.11.0",
                    &"1".repeat(64),
                    "https://example.invalid/node.zip",
                ),
                layer(
                    "npm",
                    LayerKind::Npm,
                    "10.8.0",
                    &"2".repeat(64),
                    "https://example.invalid/npm.zip",
                ),
                layer(
                    "hostpack",
                    LayerKind::HostPack,
                    "0.76.1-r1",
                    &"3".repeat(64),
                    "https://example.invalid/hostpack.zip",
                ),
                layer(
                    "signing-runtime",
                    LayerKind::SigningRuntime,
                    "21.0.5-r1",
                    &"4".repeat(64),
                    "https://example.invalid/signing.zip",
                ),
                layer(
                    "platform",
                    LayerKind::AndroidPlatform,
                    "35",
                    &"5".repeat(64),
                    "https://example.invalid/platform.zip",
                ),
                layer(
                    "build-tools",
                    LayerKind::AndroidBuildTools,
                    "35.0.0",
                    &"6".repeat(64),
                    "https://example.invalid/build-tools.zip",
                ),
            ],
        };
        let effective = EffectiveConfig::resolve(
            None,
            &CliOverrides {
                engine: Some(Engine::Shell),
                runtime_abi_sha256: Some("9".repeat(64)),
                hermes_bytecode_abi: Some("hbc-96".into()),
                application_id: Some("dev.rnapk.fixture".into()),
                ..CliOverrides::default()
            },
        );
        let planner = Planner::new(Some(&catalog));
        let draft = planner
            .draft(&facts(root.path()), &PlanOptions::new(effective))
            .unwrap();
        assert_eq!(draft.body.engine, Engine::Shell);
        assert!(draft.body.unresolved.is_empty());
        assert!(draft.body.shell.is_some());
        assert!(draft.body.tools.iter().all(|tool| !matches!(
            tool.kind,
            LayerKind::Gradle | LayerKind::Jdk | LayerKind::Ndk | LayerKind::Cmake
        )));
        assert_eq!(
            draft
                .body
                .tools
                .iter()
                .find(|tool| tool.kind == LayerKind::HostPack)
                .and_then(|tool| tool.layer_id.as_deref()),
            Some("hostpack")
        );
        planner
            .finalize(&draft, &catalog)
            .unwrap()
            .verify_for_catalog(&catalog)
            .unwrap();
    }
}
