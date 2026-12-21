use super::{
    BuildArgs, StopAfter, WorkdirGuard, atomic_json, cancellation_token, fetch_policy, now_unix,
};
use crate::isolation::{build_runner, signing_identity_runner, signing_runner};
use rn_apk_android::{
    BundletoolRunner, CompatBuildSpec, CompatGradle, GradleProbe, GradleProbeSpec, NativePlan,
    OutputCollector, OutputSelector, WorkspaceGraphAnalyzer,
};
use rn_apk_core::config::{Engine, InstallPolicy, NetworkPolicy, SandboxPolicy};
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::{ExecutablePath, safe_join};
use rn_apk_core::process::{CancellationToken, CommandSpec, ProcessRunner};
use rn_apk_core::sandbox::{SandboxNetwork, SandboxPhase};
use rn_apk_project::Planner;
use rn_apk_project::js::{DependencyInstaller, JsToolchain, MetroBundler};
use rn_apk_project::model::{
    DraftPlan, FinalPlan, JsPlan, PackageManagerKind, ProjectFacts, ResolvedTool,
};
use rn_apk_project::snapshot::{SnapshotPolicy, SourceSnapshot};
use rn_apk_release::{BuildIndex, BuildRecord};
use rn_apk_shell::{CapabilityInput, ShellBuildSpec, ShellEngine};
use rn_apk_signing::{
    IdentityStore, PublishedArtifact, ResolvedIdentityMaterial, SignedArtifact, SigningBroker,
    SigningTools, VerifyPolicy, publish_verified,
};
use rn_apk_store::archive::ExtractionLimits;
use rn_apk_store::catalog::{Catalog, LayerKind};
use rn_apk_store::download::Downloader;
use rn_apk_store::store::ContentStore;
use rn_apk_store::toolchain::{
    LicenseReceiptStore, ResolvedToolchain, SyntheticSdkView, ToolchainResolver,
};
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn execute_android_build(
    facts: &ProjectFacts,
    draft: &DraftPlan,
    planner: &Planner<'_>,
    catalog: &Catalog,
    args: &BuildArgs,
) -> Result<u8> {
    if draft.body.engine != Engine::Compat {
        return Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "compat pipeline received a non-compat plan",
        ));
    }
    eprintln!(
        "[build] {} / {} / {} (compat)",
        facts.name,
        draft.body.variant,
        draft.body.abis.join(",")
    );
    let bootstrap = planner.bootstrap(draft, catalog)?;
    eprintln!(
        "[build] resolving {} toolchain layers",
        bootstrap.body.tools.len()
    );
    bootstrap.verify_for_catalog(catalog)?;
    let xdg = rn_apk_core::paths::XdgPaths::discover()?;
    let store = ContentStore::open(&xdg.cache)?;
    let receipts = LicenseReceiptStore::open(&xdg.data)?;
    let offline = args.offline || draft.body.network == NetworkPolicy::None;
    let downloader = Downloader::new(fetch_policy(catalog, args.allow_local_artifacts, offline)?);
    let resolver = ToolchainResolver {
        catalog,
        store: &store,
        downloader: &downloader,
        licenses: &receipts,
        runner: Default::default(),
        strict_smoke: draft.body.sandbox == SandboxPolicy::Strict,
        extraction_limits: ExtractionLimits::default(),
    };
    let cancellation = cancellation_token()?;
    let bootstrap_ids: Vec<_> = bootstrap
        .body
        .tools
        .iter()
        .map(|tool| tool.layer_id.clone())
        .collect();
    let bootstrap_toolchain = resolver.resolve(&bootstrap_ids, &bootstrap.digest, &cancellation)?;

    let attempt = format!(
        "{}-{}-{}",
        &bootstrap.digest[..12],
        std::process::id(),
        now_unix()
    );
    let work = store.root().join("work").join(&attempt);
    fs::create_dir_all(&work)
        .map_err(|error| RnApkError::io("cannot create Android build workspace", error))?;
    let mut work_guard = WorkdirGuard::new(work.clone(), &args.keep_workdir);
    let immutable_snapshot = SourceSnapshot::create(
        &draft.body.workspace_root,
        &draft.body.project_root,
        &work.join("source-base"),
        &SnapshotPolicy {
            include_node_modules: matches!(draft.body.js.install_policy, InstallPolicy::Never),
            ..SnapshotPolicy::default()
        },
    )?;
    let snapshot = immutable_snapshot.writable_clone(&work.join("build-overlay"))?;
    let workspace_graph = WorkspaceGraphAnalyzer.analyze(&snapshot.root, &snapshot.project_root)?;

    let bootstrap_js_toolchain = js_toolchain(
        &bootstrap.body.tools,
        &bootstrap_toolchain,
        catalog,
        &draft.body.js,
    )?;
    let project_cache = store
        .root()
        .join("project-caches")
        .join(&draft.body.project_digest);
    eprintln!("[build] preparing JS dependencies in isolated snapshot");
    let js_cache = project_cache.join("js");
    let gradle_home = project_cache.join("gradle");
    fs::create_dir_all(&gradle_home)
        .map_err(|error| RnApkError::io("cannot create private Gradle home", error))?;
    let dependency_runner = build_runner(
        draft.body.sandbox,
        SandboxPhase::Dependencies,
        if offline {
            SandboxNetwork::Deny
        } else {
            SandboxNetwork::Allow
        },
        &immutable_snapshot,
        &bootstrap_toolchain,
        &work,
        [],
        [js_cache.clone()],
    )?;
    DependencyInstaller {
        runner: dependency_runner,
    }
    .prepare(
        &snapshot,
        &draft.body.js,
        &bootstrap_js_toolchain,
        &js_cache,
        offline,
        &cancellation,
    )?;
    let gradle = executable_entrypoint(
        &bootstrap.body.tools,
        &bootstrap_toolchain,
        catalog,
        LayerKind::Gradle,
        "gradle",
    )?;
    let java = executable_entrypoint(
        &bootstrap.body.tools,
        &bootstrap_toolchain,
        catalog,
        LayerKind::Jdk,
        "java",
    )?;
    let node = executable_entrypoint(
        &bootstrap.body.tools,
        &bootstrap_toolchain,
        catalog,
        LayerKind::Node,
        "node",
    )?;
    let java_home = java_home(java.as_path())?;
    let (probe_script, probe_manifest, probe_digest, probe_id) =
        probe_entrypoint(&bootstrap.body.tools, &bootstrap_toolchain, catalog)?;
    let wrapper = facts.gradle_wrapper.value.as_ref().ok_or_else(|| {
        RnApkError::new(
            ErrorId::GradleWrapperInvalid,
            ErrorCategory::Project,
            "Gradle Wrapper facts disappeared before the probe",
        )
    })?;
    let wrapper_relative = wrapper
        .wrapper_jar
        .strip_prefix(&facts.workspace_root)
        .map_err(|_| {
            RnApkError::new(
                ErrorId::PathEscapesRoot,
                ErrorCategory::Project,
                "Gradle Wrapper JAR is outside the source workspace",
            )
        })?;
    let wrapper_jar = safe_join(&snapshot.root, wrapper_relative)?;
    let wrapper_digest = wrapper.wrapper_jar_sha256.clone().ok_or_else(|| {
        RnApkError::new(
            ErrorId::GradleWrapperInvalid,
            ErrorCategory::Project,
            "Gradle Wrapper JAR has no authenticated digest",
        )
    })?;
    let android_relative = facts
        .android_root
        .strip_prefix(&facts.workspace_root)
        .map_err(|_| {
            RnApkError::new(
                ErrorId::PathEscapesRoot,
                ErrorCategory::Project,
                "Android root is outside the source workspace",
            )
        })?;
    let android_root = safe_join(&snapshot.root, android_relative)?;
    let (bootstrap_compile_sdk, bootstrap_build_tools) = sdk_versions(&draft.body.tools)?;
    let bootstrap_sdk = SyntheticSdkView::inspect(
        &bootstrap_toolchain.view,
        bootstrap_compile_sdk,
        &bootstrap_build_tools,
    )?;
    let probe_output = gradle_home
        .join("rn-apk/models")
        .join(format!("{attempt}.json"));
    fs::create_dir_all(probe_output.parent().expect("probe output has a parent"))
        .map_err(|error| RnApkError::io("cannot create Gradle model directory", error))?;
    let project_network = if draft.body.network == NetworkPolicy::Build {
        SandboxNetwork::Allow
    } else {
        SandboxNetwork::Deny
    };
    eprintln!("[build] Gradle model probe");
    let probe = GradleProbe {
        runner: build_runner(
            draft.body.sandbox,
            SandboxPhase::Build,
            project_network,
            &immutable_snapshot,
            &bootstrap_toolchain,
            &work,
            [],
            [gradle_home.clone()],
        )?,
    }
    .run(
        &GradleProbeSpec {
            gradle,
            node,
            java_home: java_home.clone(),
            snapshot_root: snapshot.root.clone(),
            android_root: android_root.clone(),
            wrapper_jar,
            expected_wrapper_sha256: wrapper_digest,
            probe_root: probe_manifest,
            init_script: probe_script,
            expected_init_sha256: probe_digest,
            adapter_id: probe_id,
            gradle_user_home: gradle_home.clone(),
            sdk_root: bootstrap_sdk.root.clone(),
            output: probe_output,
            offline,
        },
        &cancellation,
    )?;
    let probed_facts = probe
        .model
        .probed_facts(&draft.body.module, &draft.body.variant)?;
    let revised = planner.revise_from_probe(draft, &probed_facts, catalog)?;
    if !revised.body.unresolved.is_empty() {
        return Err(RnApkError::new(
            ErrorId::PlanIncomplete,
            ErrorCategory::Project,
            format!(
                "probe revision left {} unresolved requirement(s)",
                revised.body.unresolved.len()
            ),
        ));
    }
    let final_plan = planner.finalize(&revised, catalog)?;
    final_plan.verify_for_catalog(catalog)?;
    if matches!(args.stop_after, Some(StopAfter::Probe)) {
        let destination = stage_destination(
            &facts.project_root,
            args.output.as_deref(),
            &format!("probe-{}", &final_plan.digest[..12]),
        );
        publish_probe(&destination, &probe, &final_plan)?;
        work_guard.succeed();
        if args.json_events {
            println!(
                "{}",
                json!({"schema":"rn-apk.event/v1","seq":1,"stage":"probe","kind":"artifact","path":destination,"planDigest":final_plan.digest})
            );
        } else {
            println!("Gradle model probe completed: {}", destination.display());
        }
        return Ok(0);
    }

    let final_ids: Vec<_> = final_plan
        .body
        .tools
        .iter()
        .map(|tool| tool.layer_id.clone())
        .collect();
    let final_toolchain = resolver.resolve(&final_ids, &final_plan.digest, &cancellation)?;
    let (compile_sdk, build_tools) = sdk_versions(&final_plan.body.plan.tools)?;
    let sdk = SyntheticSdkView::inspect(&final_toolchain.view, compile_sdk, &build_tools)?;
    eprintln!("[build] preparing final toolchain and Metro bundle");
    let final_js_toolchain = js_toolchain(
        &final_plan.body.tools,
        &final_toolchain,
        catalog,
        &revised.body.js,
    )?;
    let final_runner = build_runner(
        final_plan.body.plan.sandbox,
        SandboxPhase::Build,
        project_network,
        &immutable_snapshot,
        &final_toolchain,
        &work,
        [],
        [gradle_home.clone()],
    )?;
    if args.signing == "dev" {
        let keytool = executable_entrypoint(
            &final_plan.body.tools,
            &final_toolchain,
            catalog,
            LayerKind::Jdk,
            "keytool",
        )?;
        let (module, _) = probe
            .model
            .selected(&final_plan.body.plan.module, &final_plan.body.plan.variant)?;
        let module_root = if module.directory.as_os_str().is_empty() {
            android_root.clone()
        } else {
            safe_join(&android_root, &module.directory)?
        };
        ensure_project_debug_keystore(&module_root, keytool, &final_runner, &cancellation)?;
    }
    let metro = MetroBundler {
        runner: final_runner.clone(),
    }
    .bundle(
        &snapshot,
        &final_plan.body.plan.js,
        &final_js_toolchain,
        &cancellation,
    )?;
    let node = executable_entrypoint(
        &final_plan.body.tools,
        &final_toolchain,
        catalog,
        LayerKind::Node,
        "node",
    )?;
    let gradle = executable_entrypoint(
        &final_plan.body.tools,
        &final_toolchain,
        catalog,
        LayerKind::Gradle,
        "gradle",
    )?;
    let assemble_task = final_plan
        .body
        .plan
        .facts
        .get("assembleTask")
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                "FinalPlan has no probed assemble task",
            )
        })?
        .clone();
    let node_env = if final_plan
        .body
        .plan
        .variant
        .to_ascii_lowercase()
        .ends_with("debug")
    {
        "development"
    } else {
        "production"
    }
    .to_string();
    let gradle_engine = CompatGradle {
        runner: final_runner.clone(),
    };
    eprintln!("[build] Gradle {assemble_task}");
    let build_log = gradle_engine.assemble(
        &CompatBuildSpec {
            gradle: gradle.clone(),
            node: node.clone(),
            java_home: java_home.clone(),
            android_root: android_root.clone(),
            gradle_user_home: gradle_home.clone(),
            sdk_root: sdk.root.clone(),
            task: assemble_task,
            abis: final_plan.body.plan.abis.clone(),
            offline,
            node_env: node_env.clone(),
        },
        &cancellation,
    )?;
    if final_plan
        .body
        .tools
        .iter()
        .any(|tool| tool.requirement.kind == LayerKind::Bundletool)
        && let Some(bundle_task) = final_plan.body.plan.facts.get("bundleTask")
    {
        gradle_engine.assemble(
            &CompatBuildSpec {
                gradle,
                node,
                java_home: java_home.clone(),
                android_root: android_root.clone(),
                gradle_user_home: gradle_home.clone(),
                sdk_root: sdk.root.clone(),
                task: bundle_task.clone(),
                abis: final_plan.body.plan.abis.clone(),
                offline,
                node_env: node_env.clone(),
            },
            &cancellation,
        )?;
    }

    eprintln!("[build] collecting and checking Android outputs");
    let collector = OutputCollector;
    let collected = collector.collect(
        &probe.model,
        &final_plan.body.plan.module,
        &final_plan.body.plan.variant,
        &android_root,
    )?;
    let selector = OutputSelector::parse(
        args.apk_selector.as_deref().unwrap_or(""),
        &final_plan.body.plan.module,
        &final_plan.body.plan.variant,
    )?;
    let normalize_dir = work.join("normalized");
    fs::create_dir(&normalize_dir)
        .map_err(|error| RnApkError::io("cannot create APK normalization directory", error))?;
    let bundletool = bundletool_runner(
        &final_plan.body.tools,
        &final_toolchain,
        catalog,
        &java,
        &work,
        final_runner,
    )?;
    let normalized = collector.normalize(
        &collected,
        &selector,
        final_plan
            .body
            .plan
            .facts
            .get("universalApkRequired")
            .is_some_and(|value| value == "true"),
        bundletool.as_ref(),
        &normalize_dir,
        &final_plan.body.plan.project_name,
        &cancellation,
    )?;
    let (_, selected_variant) = probe
        .model
        .selected(&final_plan.body.plan.module, &final_plan.body.plan.variant)?;
    let native = NativePlan::from_variant(selected_variant, &final_plan.body.plan.abis)?;
    native.verify_apk(&normalized.path)?;

    let signing_tools = SigningTools {
        java: java.clone(),
        zipalign: sdk.zipalign.clone(),
        apksigner: sdk.apksigner.clone(),
    };
    eprintln!("[build] signing and verifying APK ({})", args.signing);
    let signed = sign_or_verify_project(
        &normalized.path,
        &work,
        args,
        &xdg.data,
        &final_plan.body.tools,
        &final_toolchain,
        catalog,
        &signing_tools,
        final_plan.body.plan.sandbox,
        &cancellation,
    )?;
    let build_id = format!(
        "b-{}-{}-{}",
        &final_plan.digest[..12],
        &probe.model_sha256[..12],
        now_unix()
    );
    let report = json!({
        "schema": "rn-apk.build-report/v1",
        "buildId": build_id,
        "bootstrapPlanDigest": bootstrap.digest,
        "finalPlanDigest": final_plan.digest,
        "sourceDigest": final_plan.body.plan.project_digest,
        "snapshotDigest": immutable_snapshot.manifest.digest,
        "gradleModelSha256": probe.model_sha256,
        "workspaceGraph": workspace_graph,
        "metro": metro,
        "androidBuild": build_log,
        "collectedOutputs": collected,
        "normalizedApk": normalized,
        "nativePlan": native,
        "verification": signed.verification,
        "distributionClass": if args.signing == "dev" { "development" } else { "publishable" },
        "reproducibility": args.reproducible,
    });
    let tool_objects: Vec<_> = final_plan
        .body
        .tools
        .iter()
        .map(|tool| {
            json!({
                "id": tool.layer_id,
                "kind": tool.requirement.kind,
                "version": tool.requirement.version,
                "sha256": tool.archive_sha256,
            })
        })
        .collect();
    let locks: Vec<_> = final_plan
        .body
        .plan
        .js
        .package_manager
        .iter()
        .map(|manager| {
            json!({
                "path": manager.lockfile,
                "sha256": manager.lock_sha256,
            })
        })
        .collect();
    let provenance = json!({
        "schema": "rn-apk.provenance/v1",
        "buildId": build_id,
        "sourceDigest": final_plan.body.plan.project_digest,
        "planDigest": final_plan.digest,
        "toolObjects": tool_objects,
        "dependencyLocks": locks,
        "networkPolicy": final_plan.body.plan.network,
        "sandbox": final_plan.body.plan.sandbox,
        "signingCertificateSha256": signed.verification.certificate_sha256,
        "apkSha256": signed.verification.apk_sha256,
        "conversionPath": normalized.conversion,
        "workspaceGraphDigest": workspace_graph.digest,
    });
    let output_root = output_root(&facts.project_root, args.output.as_deref());
    let published = publish_verified(
        &signed,
        &output_root,
        &build_id,
        &final_plan.body.plan.project_name,
        &final_plan.body.plan.variant,
        &normalized.qualifier,
        &report,
        &provenance,
    )?;
    record_published_build(&xdg.data, &published, Engine::Compat, &final_plan.digest)?;
    work_guard.succeed();
    if args.json_events {
        println!(
            "{}",
            json!({
                "schema": "rn-apk.event/v1",
                "seq": 1,
                "stage": "publish",
                "kind": "artifact",
                "path": published.apk,
                "sha256": published.apk_sha256,
            })
        );
    } else {
        println!("APK published: {}", published.apk.display());
        println!("SHA-256: {}", published.apk_sha256);
        println!(
            "certificate SHA-256: {}",
            signed.verification.certificate_sha256
        );
    }
    Ok(0)
}

fn ensure_project_debug_keystore(
    module_root: &Path,
    keytool: ExecutablePath,
    runner: &ProcessRunner,
    cancellation: &CancellationToken,
) -> Result<()> {
    let destination = module_root.join("debug.keystore");
    match fs::symlink_metadata(&destination) {
        Ok(metadata) if metadata.file_type().is_file() => return Ok(()),
        Ok(_) => {
            return Err(RnApkError::new(
                ErrorId::PathInvalid,
                ErrorCategory::Android,
                "project debug.keystore exists but is not a regular file",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(RnApkError::io(
                "cannot inspect project debug keystore",
                error,
            ));
        }
    }
    let staging = tempfile::Builder::new()
        .prefix(".rn-apk-debug-keystore-")
        .tempdir_in(module_root)
        .map_err(|error| RnApkError::io("cannot stage project debug keystore", error))?;
    let generated = staging.path().join("debug.keystore");
    let spec = CommandSpec::new(keytool, staging.path(), "project-debug-keystore")
        .args([
            "-genkeypair",
            "-keystore",
            generated.to_str().ok_or_else(|| {
                RnApkError::new(
                    ErrorId::PathInvalid,
                    ErrorCategory::Android,
                    "project debug keystore path is not UTF-8",
                )
            })?,
            "-storepass",
            "android",
            "-alias",
            "androiddebugkey",
            "-keypass",
            "android",
            "-dname",
            "CN=Android Debug,O=Android,C=US",
            "-keyalg",
            "RSA",
            "-keysize",
            "2048",
            "-validity",
            "10000",
            "-storetype",
            "JKS",
        ])
        .timeout(Duration::from_secs(60));
    runner.run_checked(
        &spec,
        cancellation,
        ErrorCategory::Android,
        ErrorId::ProcessFailed,
    )?;
    let metadata = fs::symlink_metadata(&generated)
        .map_err(|error| RnApkError::io("keytool did not create debug.keystore", error))?;
    if !metadata.file_type().is_file() {
        return Err(RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Android,
            "keytool debug.keystore output is not a regular file",
        ));
    }
    fs::set_permissions(&generated, fs::Permissions::from_mode(0o600))
        .map_err(|error| RnApkError::io("cannot protect project debug keystore", error))?;
    fs::rename(&generated, &destination)
        .map_err(|error| RnApkError::io("cannot publish project debug keystore", error))?;
    Ok(())
}

pub(super) fn execute_shell_build(
    facts: &ProjectFacts,
    final_plan: &FinalPlan,
    catalog: &Catalog,
    args: &BuildArgs,
) -> Result<u8> {
    final_plan.verify_for_catalog(catalog)?;
    if final_plan.body.plan.engine != Engine::Shell {
        return Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "shell pipeline received a non-shell plan",
        ));
    }
    let shell = final_plan.body.plan.shell.as_ref().ok_or_else(|| {
        RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "shell FinalPlan has no HostPack contract",
        )
    })?;
    let xdg = rn_apk_core::paths::XdgPaths::discover()?;
    let store = ContentStore::open(&xdg.cache)?;
    let receipts = LicenseReceiptStore::open(&xdg.data)?;
    let offline = args.offline || final_plan.body.plan.network == NetworkPolicy::None;
    let downloader = Downloader::new(fetch_policy(catalog, args.allow_local_artifacts, offline)?);
    let resolver = ToolchainResolver {
        catalog,
        store: &store,
        downloader: &downloader,
        licenses: &receipts,
        runner: Default::default(),
        strict_smoke: final_plan.body.plan.sandbox == SandboxPolicy::Strict,
        extraction_limits: ExtractionLimits::default(),
    };
    let cancellation = cancellation_token()?;
    let layer_ids: Vec<_> = final_plan
        .body
        .tools
        .iter()
        .map(|tool| tool.layer_id.clone())
        .collect();
    let toolchain = resolver.resolve(&layer_ids, &final_plan.digest, &cancellation)?;
    let attempt = format!(
        "shell-{}-{}-{}",
        &final_plan.digest[..12],
        std::process::id(),
        now_unix()
    );
    let work = store.root().join("work").join(attempt);
    fs::create_dir_all(&work)
        .map_err(|error| RnApkError::io("cannot create shell build workspace", error))?;
    let mut work_guard = WorkdirGuard::new(work.clone(), &args.keep_workdir);
    let immutable_snapshot = SourceSnapshot::create(
        &final_plan.body.plan.workspace_root,
        &final_plan.body.plan.project_root,
        &work.join("source-base"),
        &SnapshotPolicy {
            include_node_modules: matches!(
                final_plan.body.plan.js.install_policy,
                InstallPolicy::Never
            ),
            ..SnapshotPolicy::default()
        },
    )?;
    let snapshot = immutable_snapshot.writable_clone(&work.join("build-overlay"))?;
    let workspace_graph = WorkspaceGraphAnalyzer.analyze(&snapshot.root, &snapshot.project_root)?;
    let js = js_toolchain(
        &final_plan.body.tools,
        &toolchain,
        catalog,
        &final_plan.body.plan.js,
    )?;
    let js_cache = store
        .root()
        .join("project-caches")
        .join(&final_plan.body.plan.project_digest)
        .join("js");
    DependencyInstaller {
        runner: build_runner(
            final_plan.body.plan.sandbox,
            SandboxPhase::Dependencies,
            if offline {
                SandboxNetwork::Deny
            } else {
                SandboxNetwork::Allow
            },
            &immutable_snapshot,
            &toolchain,
            &work,
            [],
            [js_cache.clone()],
        )?,
    }
    .prepare(
        &snapshot,
        &final_plan.body.plan.js,
        &js,
        &js_cache,
        offline,
        &cancellation,
    )?;
    let project_network = if final_plan.body.plan.network == NetworkPolicy::Build {
        SandboxNetwork::Allow
    } else {
        SandboxNetwork::Deny
    };
    let runner = build_runner(
        final_plan.body.plan.sandbox,
        SandboxPhase::Build,
        project_network,
        &immutable_snapshot,
        &toolchain,
        &work,
        [],
        [],
    )?;
    let metro = MetroBundler {
        runner: runner.clone(),
    }
    .bundle(&snapshot, &final_plan.body.plan.js, &js, &cancellation)?;
    let sdk = SyntheticSdkView::inspect(&toolchain.view, shell.compile_sdk, &shell.build_tools)?;
    let (host_manifest, host_root, host_manifest_sha256) = entrypoint_with_inventory_by_id(
        &final_plan.body.tools,
        &toolchain,
        catalog,
        &shell.host_pack_layer_id,
        LayerKind::HostPack,
        "manifest",
    )?;
    let mut capabilities = Vec::with_capacity(shell.capabilities.len());
    for capability in &shell.capabilities {
        let (manifest, root, expected_manifest_sha256) = entrypoint_with_inventory_by_id(
            &final_plan.body.tools,
            &toolchain,
            catalog,
            &capability.layer_id,
            LayerKind::CapabilityPack,
            "manifest",
        )?;
        capabilities.push(CapabilityInput {
            root,
            manifest,
            expected_manifest_sha256,
        });
    }
    let normalized_dir = work.join("normalized");
    fs::create_dir_all(&normalized_dir)
        .map_err(|error| RnApkError::io("cannot create shell APK directory", error))?;
    let unsigned_apk = normalized_dir.join(format!(
        "{}-{}-shell-unsigned.apk",
        final_plan.body.plan.project_name, final_plan.body.plan.variant
    ));
    let metro_bundle = safe_join(&snapshot.project_root, &metro.bundle.path)?;
    let metro_assets = safe_join(
        &snapshot.project_root,
        &final_plan.body.plan.js.assets_output,
    )?;
    let shell_result = ShellEngine { runner }.build(
        &ShellBuildSpec {
            aapt2: sdk.aapt2.clone(),
            android_jar: sdk.android_jar.clone(),
            host_pack_root: host_root,
            host_pack_manifest: host_manifest,
            expected_host_pack_manifest_sha256: host_manifest_sha256,
            capabilities,
            metro_bundle,
            metro_assets,
            staging: work.join("shell-assembly"),
            output: unsigned_apk.clone(),
            plan: shell.clone(),
            abis: final_plan.body.plan.abis.clone(),
        },
        &cancellation,
    )?;
    let java = executable_entrypoint(
        &final_plan.body.tools,
        &toolchain,
        catalog,
        LayerKind::SigningRuntime,
        "java",
    )?;
    let signing_tools = SigningTools {
        java,
        zipalign: sdk.zipalign.clone(),
        apksigner: sdk.apksigner.clone(),
    };
    let signed = sign_or_verify_project(
        &unsigned_apk,
        &work,
        args,
        &xdg.data,
        &final_plan.body.tools,
        &toolchain,
        catalog,
        &signing_tools,
        final_plan.body.plan.sandbox,
        &cancellation,
    )?;
    let build_id = format!(
        "s-{}-{}-{}",
        &final_plan.digest[..12],
        &shell_result.runtime_inventory_sha256[..12],
        now_unix()
    );
    let report = json!({
        "schema": "rn-apk.build-report/v1",
        "buildId": build_id,
        "engine": "shell",
        "finalPlanDigest": final_plan.digest,
        "sourceDigest": final_plan.body.plan.project_digest,
        "snapshotDigest": immutable_snapshot.manifest.digest,
        "workspaceGraph": workspace_graph,
        "metro": metro,
        "shellBuild": shell_result,
        "verification": signed.verification,
        "distributionClass": if args.signing == "dev" { "development" } else { "publishable" },
        "reproducibility": args.reproducible,
    });
    let tool_objects: Vec<_> = final_plan
        .body
        .tools
        .iter()
        .map(|tool| {
            json!({
                "id": tool.layer_id,
                "kind": tool.requirement.kind,
                "version": tool.requirement.version,
                "sha256": tool.archive_sha256,
            })
        })
        .collect();
    let locks: Vec<_> = final_plan
        .body
        .plan
        .js
        .package_manager
        .iter()
        .map(|manager| {
            json!({
                "path": manager.lockfile,
                "sha256": manager.lock_sha256,
            })
        })
        .collect();
    let provenance = json!({
        "schema": "rn-apk.provenance/v1",
        "buildId": build_id,
        "sourceDigest": final_plan.body.plan.project_digest,
        "planDigest": final_plan.digest,
        "toolObjects": tool_objects,
        "dependencyLocks": locks,
        "networkPolicy": final_plan.body.plan.network,
        "sandbox": final_plan.body.plan.sandbox,
        "signingCertificateSha256": signed.verification.certificate_sha256,
        "apkSha256": signed.verification.apk_sha256,
        "conversionPath": "shell-direct-aapt2",
        "runtimeInventorySha256": shell_result.runtime_inventory_sha256,
        "workspaceGraphDigest": workspace_graph.digest,
    });
    let output_root = output_root(&facts.project_root, args.output.as_deref());
    let published = publish_verified(
        &signed,
        &output_root,
        &build_id,
        &final_plan.body.plan.project_name,
        &final_plan.body.plan.variant,
        "universal-shell",
        &report,
        &provenance,
    )?;
    record_published_build(&xdg.data, &published, Engine::Shell, &final_plan.digest)?;
    work_guard.succeed();
    if args.json_events {
        println!(
            "{}",
            json!({
                "schema": "rn-apk.event/v1",
                "seq": 1,
                "stage": "publish",
                "kind": "artifact",
                "engine": "shell",
                "path": published.apk,
                "sha256": published.apk_sha256,
            })
        );
    } else {
        println!("APK published: {}", published.apk.display());
        println!("SHA-256: {}", published.apk_sha256);
        println!(
            "certificate SHA-256: {}",
            signed.verification.certificate_sha256
        );
    }
    Ok(0)
}

fn record_published_build(
    data_root: &Path,
    published: &PublishedArtifact,
    engine: Engine,
    plan_digest: &str,
) -> Result<()> {
    BuildIndex::open(data_root)?.record(&BuildRecord {
        schema: "rn-apk.build-record/v1".into(),
        build_id: published.build_id.clone(),
        created_at_unix: now_unix(),
        engine,
        plan_digest: plan_digest.into(),
        output_directory: published.directory.clone(),
        apk: published.apk.clone(),
        apk_sha256: published.apk_sha256.clone(),
        build_report: published.directory.join("build-report.json"),
        provenance: published.directory.join("provenance.json"),
    })?;
    Ok(())
}

fn js_toolchain(
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
    plan: &JsPlan,
) -> Result<JsToolchain> {
    let manager = plan.package_manager.as_ref().ok_or_else(|| {
        RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "plan has no package manager facts",
        )
    })?;
    let node = executable_entrypoint(tools, resolved, catalog, LayerKind::Node, "node")?;
    let manager_key = match manager.kind {
        PackageManagerKind::Npm => "npm",
        PackageManagerKind::Pnpm => "pnpm",
        PackageManagerKind::Yarn => "yarn",
    };
    let manager_cli = entrypoint(
        tools,
        resolved,
        catalog,
        manager.kind.layer_kind(),
        manager_key,
    )
    .or_else(|_| entrypoint(tools, resolved, catalog, manager.kind.layer_kind(), "cli"))?;
    let node_version = requirement(tools, LayerKind::Node)?
        .requirement
        .version
        .clone();
    let manager_tool = requirement(tools, manager.kind.layer_kind())?;
    JsToolchain::new(
        node.as_path(),
        &node_version,
        manager_cli,
        manager.kind,
        &manager_tool.requirement.version,
        &manager_tool.requirement.platform,
    )
}

#[allow(clippy::too_many_arguments)]
fn sign_or_verify_project(
    apk: &Path,
    work: &Path,
    args: &BuildArgs,
    data_root: &Path,
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
    signing_tools: &SigningTools,
    sandbox: SandboxPolicy,
    cancellation: &rn_apk_core::process::CancellationToken,
) -> Result<SignedArtifact> {
    let signing_dir = work.join("signing");
    fs::create_dir(&signing_dir)
        .map_err(|error| RnApkError::io("cannot create signing workspace", error))?;
    let mut signing_reads: Vec<_> = resolved
        .layers
        .iter()
        .map(|layer| layer.payload.clone())
        .collect();
    signing_reads.push(apk.to_path_buf());
    if args.signing == "project" {
        let expected = args
            .expect_cert_sha256
            .clone()
            .or_else(|| args.identity.clone())
            .ok_or_else(|| {
                RnApkError::new(
                    ErrorId::InvalidArguments,
                    ErrorCategory::Cli,
                    "--signing project requires --expect-cert-sha256 <sha256>",
                )
            })?;
        let broker = SigningBroker {
            runner: signing_runner(sandbox, signing_reads, &signing_dir)?,
        };
        let verification = broker.verify(
            apk,
            signing_tools,
            &VerifyPolicy {
                require_v2: true,
                expected_certificate_sha256: Some(expected),
            },
            cancellation,
        )?;
        return Ok(SignedArtifact {
            schema: "rn-apk.signed-artifact/v1".into(),
            aligned_apk: apk.into(),
            signed_apk: apk.into(),
            verification,
        });
    }
    let identities = IdentityStore::open(data_root)?;
    let identity_name = match args.signing.as_str() {
        "dev" => args.identity.as_deref().unwrap_or("__default_dev__"),
        "release" | "identity" => args.identity.as_deref().ok_or_else(|| {
            RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                "--signing release requires --identity <name>",
            )
        })?,
        value => {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                format!("unsupported signing policy {value}"),
            ));
        }
    };
    if args.signing == "dev" {
        let keytool_kind = if tools
            .iter()
            .any(|tool| tool.requirement.kind == LayerKind::SigningRuntime)
        {
            LayerKind::SigningRuntime
        } else {
            LayerKind::Jdk
        };
        let keytool = executable_entrypoint(tools, resolved, catalog, keytool_kind, "keytool")?;
        let identity_runner = signing_identity_runner(
            sandbox,
            signing_reads.clone(),
            &signing_dir,
            identities.root(),
        )?;
        identities.init_development_with_runner(
            identity_name,
            keytool,
            &identity_runner,
            cancellation,
        )?;
    }
    let identity = identities.resolve(identity_name)?;
    match &identity.material {
        ResolvedIdentityMaterial::Keystore { keystore, .. } => {
            signing_reads.push(keystore.clone());
        }
        ResolvedIdentityMaterial::Pkcs8X509 {
            private_key,
            certificate,
            ..
        } => {
            signing_reads.push(private_key.clone());
            signing_reads.push(certificate.clone());
        }
    }
    let broker = SigningBroker {
        runner: signing_runner(sandbox, signing_reads, &signing_dir)?,
    };
    broker.sign(
        apk,
        &signing_dir,
        &identity,
        signing_tools,
        &VerifyPolicy {
            require_v2: true,
            expected_certificate_sha256: args.expect_cert_sha256.clone(),
        },
        cancellation,
    )
}

fn bundletool_runner(
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
    java: &ExecutablePath,
    work: &Path,
    runner: ProcessRunner,
) -> Result<Option<BundletoolRunner>> {
    if !tools
        .iter()
        .any(|tool| tool.requirement.kind == LayerKind::Bundletool)
    {
        return Ok(None);
    }
    let (jar, manifest, expected) = entrypoint_with_inventory(
        tools,
        resolved,
        catalog,
        LayerKind::Bundletool,
        "bundletool",
    )?;
    let home = work.join("bundletool-home");
    fs::create_dir(&home)
        .map_err(|error| RnApkError::io("cannot create bundletool home", error))?;
    let _ = manifest;
    Ok(Some(BundletoolRunner {
        runner,
        java: java.clone(),
        jar,
        expected_jar_sha256: expected,
        home,
    }))
}

fn probe_entrypoint(
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
) -> Result<(PathBuf, PathBuf, String, String)> {
    let (path, root, digest) = entrypoint_with_inventory(
        tools,
        resolved,
        catalog,
        LayerKind::GradleProbe,
        "init-script",
    )?;
    let id = requirement(tools, LayerKind::GradleProbe)?.layer_id.clone();
    Ok((path, root, digest, id))
}

fn entrypoint_with_inventory(
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
    kind: LayerKind,
    key: &str,
) -> Result<(PathBuf, PathBuf, String)> {
    let tool = requirement(tools, kind)?;
    let manifest = catalog.layer(&tool.layer_id).ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogLayerMissing,
            ErrorCategory::Toolchain,
            format!("catalog lost resolved layer {}", tool.layer_id),
        )
    })?;
    let relative = manifest.entrypoints.get(key).ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            format!("layer {} has no {key} entrypoint", manifest.id),
        )
    })?;
    let file = manifest
        .files
        .iter()
        .find(|file| &file.path == relative)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("layer {} entrypoint is absent from inventory", manifest.id),
            )
        })?;
    let root = layer_payload(resolved, &tool.layer_id)?;
    Ok((
        safe_join(&root, Path::new(relative))?,
        root,
        file.sha256.clone(),
    ))
}

fn entrypoint_with_inventory_by_id(
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
    layer_id: &str,
    expected_kind: LayerKind,
    key: &str,
) -> Result<(PathBuf, PathBuf, String)> {
    let tool = tools
        .iter()
        .find(|tool| tool.layer_id == layer_id)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Toolchain,
                format!("plan lost explicitly selected layer {layer_id}"),
            )
        })?;
    if tool.requirement.kind != expected_kind {
        return Err(RnApkError::new(
            ErrorId::HostPackInvalid,
            ErrorCategory::Toolchain,
            format!("selected layer {layer_id} has the wrong kind"),
        ));
    }
    let manifest = catalog.layer(layer_id).ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogLayerMissing,
            ErrorCategory::Toolchain,
            format!("catalog lost explicitly selected layer {layer_id}"),
        )
    })?;
    let relative = manifest.entrypoints.get(key).ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            format!("layer {layer_id} has no {key} entrypoint"),
        )
    })?;
    let file = manifest
        .files
        .iter()
        .find(|file| &file.path == relative)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("layer {layer_id} entrypoint is absent from inventory"),
            )
        })?;
    let root = layer_payload(resolved, layer_id)?;
    Ok((
        safe_join(&root, Path::new(relative))?,
        root,
        file.sha256.clone(),
    ))
}

fn executable_entrypoint(
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
    kind: LayerKind,
    key: &str,
) -> Result<ExecutablePath> {
    ExecutablePath::new(entrypoint(tools, resolved, catalog, kind, key)?)
}

fn entrypoint(
    tools: &[ResolvedTool],
    resolved: &ResolvedToolchain,
    catalog: &Catalog,
    kind: LayerKind,
    key: &str,
) -> Result<PathBuf> {
    let tool = requirement(tools, kind)?;
    let manifest = catalog.layer(&tool.layer_id).ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogLayerMissing,
            ErrorCategory::Toolchain,
            format!("catalog lost layer {}", tool.layer_id),
        )
    })?;
    let relative = manifest.entrypoints.get(key).ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            format!("layer {} has no {key} entrypoint", manifest.id),
        )
    })?;
    safe_join(
        &layer_payload(resolved, &tool.layer_id)?,
        Path::new(relative),
    )
}

fn layer_payload(resolved: &ResolvedToolchain, id: &str) -> Result<PathBuf> {
    resolved
        .layers
        .iter()
        .find(|layer| layer.id == id)
        .map(|layer| layer.payload.clone())
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::ObjectCorrupt,
                ErrorCategory::Toolchain,
                format!("resolved toolchain lost layer {id}"),
            )
        })
}

fn requirement(tools: &[ResolvedTool], kind: LayerKind) -> Result<&ResolvedTool> {
    let mut matches = tools.iter().filter(|tool| tool.requirement.kind == kind);
    let tool = matches.next().ok_or_else(|| {
        RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Toolchain,
            format!("plan has no {kind:?} tool"),
        )
    })?;
    if matches.next().is_some() {
        return Err(RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Toolchain,
            format!("plan has multiple {kind:?} tools"),
        ));
    }
    Ok(tool)
}

fn sdk_versions(tools: &[rn_apk_store::toolchain::ToolRequirement]) -> Result<(u32, String)> {
    let platform = tools
        .iter()
        .find(|tool| tool.kind == LayerKind::AndroidPlatform)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::PlanIncomplete,
                ErrorCategory::Toolchain,
                "plan has no Android platform layer",
            )
        })?;
    let compile_sdk = platform.version.parse::<u32>().map_err(|error| {
        RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Toolchain,
            "Android platform layer version is not an API level",
        )
        .caused_by(error)
    })?;
    let build_tools = tools
        .iter()
        .find(|tool| tool.kind == LayerKind::AndroidBuildTools)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::PlanIncomplete,
                ErrorCategory::Toolchain,
                "plan has no Android Build Tools layer",
            )
        })?
        .version
        .clone();
    Ok((compile_sdk, build_tools))
}

fn java_home(java: &Path) -> Result<PathBuf> {
    let home = java
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::SyntheticViewInvalid,
                ErrorCategory::Toolchain,
                "portable java entrypoint is not under JAVA_HOME/bin",
            )
        })?
        .to_path_buf();
    if !home.is_dir() {
        return Err(RnApkError::new(
            ErrorId::SyntheticViewInvalid,
            ErrorCategory::Toolchain,
            "portable JAVA_HOME does not exist",
        ));
    }
    Ok(home)
}

fn publish_probe(
    destination: &Path,
    probe: &rn_apk_android::ProbeResult,
    plan: &rn_apk_project::FinalPlan,
) -> Result<()> {
    if destination.exists() {
        return Err(RnApkError::new(
            ErrorId::OutputPublishFailed,
            ErrorCategory::Artifact,
            format!("probe output already exists: {}", destination.display()),
        ));
    }
    let parent = destination.parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Artifact,
            "probe output has no parent",
        )
    })?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create probe output parent", error))?;
    let staging = tempfile::Builder::new()
        .prefix(".probe-output-")
        .tempdir_in(parent)
        .map_err(|error| RnApkError::io("cannot create probe output staging", error))?;
    atomic_json(&staging.path().join("gradle-model.json"), &probe.model)?;
    atomic_json(&staging.path().join("build-plan.json"), plan)?;
    atomic_json(&staging.path().join("probe-result.json"), probe)?;
    let staging_path = staging.keep();
    fs::rename(&staging_path, destination)
        .map_err(|error| RnApkError::io("cannot publish Gradle probe output", error))?;
    Ok(())
}

fn output_root(project_root: &Path, configured: Option<&Path>) -> PathBuf {
    configured
        .map(|path| {
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                project_root.join(path)
            }
        })
        .unwrap_or_else(|| project_root.join("dist/rn-apk"))
}

fn stage_destination(project_root: &Path, configured: Option<&Path>, name: &str) -> PathBuf {
    configured
        .map(|path| {
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                project_root.join(path)
            }
        })
        .unwrap_or_else(|| project_root.join("dist/rn-apk").join(name))
}
