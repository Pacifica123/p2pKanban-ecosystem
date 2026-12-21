use clap::{Args, Parser, Subcommand, ValueEnum};
use rn_apk_core::config::{
    CliOverrides, EffectiveConfig, Engine, InstallPolicy, NetworkPolicy, RnApkConfig, SandboxPolicy,
};
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::{ExecutablePath, XdgPaths};
use rn_apk_core::process::CancellationToken;
use rn_apk_core::sandbox::{SandboxNetwork, SandboxPhase};
use rn_apk_project::js::{DependencyInstaller, JsToolchain, MetroBundler};
use rn_apk_project::model::{FinalPlan, PackageManagerKind};
use rn_apk_project::snapshot::{SnapshotPolicy, SourceSnapshot};
use rn_apk_project::{PlanOptions, Planner, ProjectAnalyzer};
use rn_apk_release::{
    BuildIndex, LauncherReleaseVerifier, LauncherSequenceStore, LauncherTrustRoot, ReleaseBudgets,
    ReleaseMeasurements, SignedLauncherRelease, check_budgets, generate_spdx_sbom,
};
use rn_apk_signing::{IdentityStore, KeystoreType, SigningBroker, SigningTools, VerifyPolicy};
use rn_apk_store::archive::ExtractionLimits;
use rn_apk_store::bootstrap::{BootstrapOptions, bootstrap_with_progress};
use rn_apk_store::catalog::{
    Catalog, CatalogSequenceStore, CatalogVerifier, LayerKind, SignedCatalog, SignedTrustRotation,
    TrustRoot,
};
use rn_apk_store::download::{Downloader, FetchPolicy};
use rn_apk_store::store::ContentStore;
use rn_apk_store::toolchain::{LicenseReceiptStore, ToolchainResolver};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

mod isolation;
mod pipeline;

#[derive(Debug, Parser)]
#[command(
    name = "rn-apk",
    version,
    about = "Zero Local Dependency React Native APK builder"
)]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    #[command(name = "__sandbox-exec", hide = true)]
    SandboxExec,
    /// Download, verify, index, and locally sign the default linux-x86_64 toolchain catalog.
    Bootstrap(BootstrapArgs),
    /// Analyze a project without downloading or executing project code.
    Doctor(DoctorArgs),
    /// Produce an immutable DraftPlan or catalog-bound FinalPlan.
    Plan(PlanArgs),
    /// Build, normalize, sign, verify, and atomically publish an APK.
    Build(Box<BuildArgs>),
    /// Verify a signed APK with resolved official Android tools.
    Verify(VerifyArgs),
    /// Explain a build using the durable P13 build index.
    Explain(ExplainArgs),
    /// Manage private signing identities.
    #[command(subcommand)]
    Key(KeyCommand),
    /// Resolve and manage private toolchain capsules.
    #[command(subcommand)]
    Capsule(CapsuleCommand),
    /// Manage offline kits (available at P11).
    #[command(subcommand)]
    Kit(KitCommand),
    /// Verify release metadata, rotate catalog trust, create SBOMs, and check budgets.
    #[command(subcommand)]
    Release(ReleaseCommand),
    /// Remove private rn-apk state; exported results and keys are separate.
    Purge(PurgeArgs),
}

#[derive(Debug, Args)]
struct BootstrapArgs {
    /// Re-index and re-sign the pinned toolchain even when a valid bootstrap catalog exists.
    #[arg(long)]
    force: bool,
    /// Directory with pre-downloaded bootstrap archives. Files are accepted only after pinned SHA-256 verification.
    #[arg(long)]
    artifact_dir: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct DoctorArgs {
    #[arg(default_value = ".")]
    project: PathBuf,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    catalog: Option<PathBuf>,
    #[arg(long)]
    trust_root: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct PlanArgs {
    #[arg(default_value = ".")]
    project: PathBuf,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    catalog: Option<PathBuf>,
    #[arg(long)]
    trust_root: Option<PathBuf>,
    #[arg(long)]
    output: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    /// Emit a catalog-bound bootstrap plan for the trusted Gradle probe.
    #[arg(long)]
    probe: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliEngine {
    Auto,
    Compat,
    Shell,
}

impl From<CliEngine> for Engine {
    fn from(value: CliEngine) -> Self {
        match value {
            CliEngine::Auto => Self::Auto,
            CliEngine::Compat => Self::Compat,
            CliEngine::Shell => Self::Shell,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliNetwork {
    None,
    Resolve,
    Build,
}

impl From<CliNetwork> for NetworkPolicy {
    fn from(value: CliNetwork) -> Self {
        match value {
            CliNetwork::None => Self::None,
            CliNetwork::Resolve => Self::Resolve,
            CliNetwork::Build => Self::Build,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliSandbox {
    Strict,
    Standard,
    Off,
}

impl From<CliSandbox> for SandboxPolicy {
    fn from(value: CliSandbox) -> Self {
        match value {
            CliSandbox::Strict => Self::Strict,
            CliSandbox::Standard => Self::Standard,
            CliSandbox::Off => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliInstall {
    Auto,
    Always,
    Never,
}

impl From<CliInstall> for InstallPolicy {
    fn from(value: CliInstall) -> Self {
        match value {
            CliInstall::Auto => Self::Auto,
            CliInstall::Always => Self::Always,
            CliInstall::Never => Self::Never,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum StopAfter {
    Plan,
    Metro,
    Probe,
}

#[derive(Debug, Args)]
struct BuildArgs {
    /// Prepare or reuse the pinned local toolchain before planning. May download archives.
    #[arg(long, conflicts_with_all = ["catalog", "trust_root", "offline"])]
    bootstrap: bool,
    /// Import verified bootstrap archives from this directory; requires --bootstrap.
    #[arg(long, requires = "bootstrap")]
    artifact_dir: Option<PathBuf>,
    #[arg(default_value = ".")]
    project: PathBuf,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    catalog: Option<PathBuf>,
    #[arg(long)]
    trust_root: Option<PathBuf>,
    #[arg(long, value_enum)]
    engine: Option<CliEngine>,
    #[arg(long)]
    module: Option<String>,
    #[arg(long)]
    variant: Option<String>,
    #[arg(long, value_delimiter = ',')]
    abi: Option<Vec<String>>,
    #[arg(long, value_enum)]
    network: Option<CliNetwork>,
    #[arg(long, value_enum)]
    sandbox: Option<CliSandbox>,
    #[arg(long, value_enum)]
    install_deps: Option<CliInstall>,
    #[arg(long)]
    node: Option<String>,
    #[arg(long)]
    jdk: Option<String>,
    #[arg(long)]
    compile_sdk: Option<u32>,
    #[arg(long)]
    build_tools: Option<String>,
    #[arg(long)]
    ndk: Option<String>,
    #[arg(long)]
    cmake: Option<String>,
    #[arg(long)]
    offline: bool,
    #[arg(long)]
    output: Option<PathBuf>,
    #[arg(long, value_enum)]
    stop_after: Option<StopAfter>,
    #[arg(long)]
    allow_local_artifacts: bool,
    #[arg(long)]
    json_events: bool,
    /// Signing policy: dev, release (identity alias), or project.
    #[arg(long, default_value = "dev", value_parser = ["dev", "release", "identity", "project"])]
    signing: String,
    #[arg(long)]
    identity: Option<String>,
    #[arg(long)]
    expect_cert_sha256: Option<String>,
    #[arg(long, default_value = "best-effort")]
    reproducible: String,
    #[arg(long, default_value = "on-failure")]
    keep_workdir: String,
    #[arg(long)]
    apk_selector: Option<String>,
    #[arg(long)]
    host_pack: Option<String>,
    #[arg(long)]
    runtime_abi_sha256: Option<String>,
    #[arg(long)]
    hermes_bytecode_abi: Option<String>,
    #[arg(long, value_delimiter = ',')]
    capability: Option<Vec<String>>,
    #[arg(long)]
    application_id: Option<String>,
    #[arg(long)]
    version_code: Option<u32>,
    #[arg(long)]
    version_name: Option<String>,
    #[arg(long)]
    label: Option<String>,
}

#[derive(Debug, Args)]
struct VerifyArgs {
    apk: PathBuf,
    #[arg(long)]
    expect_cert_sha256: Option<String>,
    #[arg(long)]
    zipalign: PathBuf,
    #[arg(long)]
    apksigner: PathBuf,
    #[arg(long)]
    java: PathBuf,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum KeyCommand {
    Init {
        name: String,
        #[arg(long)]
        keytool: PathBuf,
    },
    Import {
        name: String,
        #[arg(long)]
        keystore: Option<PathBuf>,
        #[arg(long)]
        key: Option<PathBuf>,
        #[arg(long)]
        cert: Option<PathBuf>,
        #[arg(long)]
        alias: Option<String>,
        #[arg(long, value_enum, default_value = "pkcs12")]
        store_type: CliKeystoreType,
        #[arg(long)]
        password_env: Option<String>,
    },
    List,
    Fingerprint {
        name: String,
        #[arg(long)]
        keytool: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliKeystoreType {
    Jks,
    Pkcs12,
}

impl From<CliKeystoreType> for KeystoreType {
    fn from(value: CliKeystoreType) -> Self {
        match value {
            CliKeystoreType::Jks => Self::Jks,
            CliKeystoreType::Pkcs12 => Self::Pkcs12,
        }
    }
}

#[derive(Debug, Subcommand)]
enum CapsuleCommand {
    Fetch(CapsuleFetchArgs),
    List {
        #[arg(long)]
        json: bool,
    },
    Gc {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    #[command(subcommand)]
    License(LicenseCommand),
}

#[derive(Debug, Args)]
struct CapsuleFetchArgs {
    #[arg(long)]
    from_plan: PathBuf,
    #[arg(long)]
    catalog: PathBuf,
    #[arg(long)]
    trust_root: PathBuf,
    #[arg(long)]
    allow_local_artifacts: bool,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum LicenseCommand {
    Accept {
        id: String,
        #[arg(long)]
        digest: String,
    },
    ImportAndroid {
        #[arg(long)]
        from: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum KitCommand {
    Create {
        #[arg(long)]
        from_plan: PathBuf,
        #[arg(long)]
        catalog: PathBuf,
        #[arg(long)]
        trust_root: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Import {
        kit: PathBuf,
        #[arg(long)]
        trust_root: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args)]
struct ExplainArgs {
    build_id: String,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum ReleaseCommand {
    Verify {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        trust_root: PathBuf,
        #[arg(long, requires = "artifact")]
        platform: Option<String>,
        #[arg(long, requires = "platform")]
        artifact: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    RotateCatalogTrust {
        #[arg(long)]
        current: PathBuf,
        #[arg(long)]
        rotation: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Sbom {
        #[arg(long, default_value = "Cargo.lock")]
        cargo_lock: PathBuf,
        #[arg(long)]
        from_plan: PathBuf,
        #[arg(long)]
        catalog: PathBuf,
        #[arg(long)]
        trust_root: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Check {
        #[arg(long)]
        budgets: PathBuf,
        #[arg(long)]
        measurements: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Args)]
struct PurgeArgs {
    #[arg(long, conflicts_with = "project")]
    all: bool,
    #[arg(long, conflicts_with = "all")]
    project: bool,
}

pub fn main_entry() -> ExitCode {
    let cli = Cli::parse();
    match execute(cli) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{error}");
            for cause in &error.cause_chain {
                eprintln!("  caused by: {cause}");
            }
            for hint in &error.hints {
                eprintln!("  hint: {hint}");
            }
            ExitCode::from(error.exit_code)
        }
    }
}

fn execute(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::SandboxExec => sandbox_executor(),
        Command::Bootstrap(args) => bootstrap(args),
        Command::Doctor(args) => doctor(args),
        Command::Plan(args) => plan(args),
        Command::Build(args) => build(*args),
        Command::Capsule(command) => capsule(command),
        Command::Purge(args) => purge(args),
        Command::Verify(args) => verify(args),
        Command::Explain(args) => explain(args),
        Command::Key(command) => key(command),
        Command::Kit(command) => kit(command),
        Command::Release(command) => release(command),
    }
}

fn bootstrap(args: BootstrapArgs) -> Result<u8> {
    let xdg = XdgPaths::discover()?;
    let store = ContentStore::open(&xdg.cache)?;
    let report = bootstrap_with_progress(
        &store,
        &xdg.data,
        &BootstrapOptions {
            force: args.force,
            artifact_dir: args.artifact_dir,
        },
        |step| eprintln!("[bootstrap] {step}"),
    )?;
    if args.json {
        print_json(&report)?;
    } else if report.reused {
        println!(
            "bootstrap catalog already valid: {}",
            report.catalog.display()
        );
        println!(
            "packageManager for the SDK 57 acceptance project: {}",
            report.package_manager
        );
    } else {
        println!("bootstrap complete");
        println!("catalog: {}", report.catalog.display());
        println!("trust root: {}", report.trust_root.display());
        println!("layers: {}", report.layers.len());
        println!(
            "packageManager for the SDK 57 acceptance project: {}",
            report.package_manager
        );
    }
    Ok(0)
}

fn kit(command: KitCommand) -> Result<u8> {
    let xdg = XdgPaths::discover()?;
    let store = ContentStore::open(&xdg.cache)?;
    let licenses = LicenseReceiptStore::open(&xdg.data)?;
    match command {
        KitCommand::Create {
            from_plan,
            catalog,
            trust_root,
            output,
            json,
        } => {
            let plan: FinalPlan = read_json(&from_plan)?;
            let signed: SignedCatalog = read_json(&catalog)?;
            let trust: TrustRoot = read_json(&trust_root)?;
            let report = rn_apk_kit::KitCreator {
                store: &store,
                licenses: &licenses,
            }
            .create(&plan, &signed, &trust, &output, now_unix())?;
            if json {
                print_json(&report)?;
            } else {
                println!("offline kit created: {}", report.output.display());
                println!("kit digest: {}", report.kit_digest);
                println!("archives: {}", report.archives);
            }
        }
        KitCommand::Import {
            kit,
            trust_root,
            json,
        } => {
            let trust: TrustRoot = read_json(&trust_root)?;
            let sequences = CatalogSequenceStore::open(&xdg.data)?;
            let report = rn_apk_kit::KitImporter {
                store: &store,
                licenses: &licenses,
                catalog_sequences: &sequences,
            }
            .import(&kit, &trust, now_unix())?;
            if json {
                print_json(&report)?;
            } else {
                println!("offline kit imported: {}", report.kit_digest);
                println!("objects: {}", report.installed_objects.len());
            }
        }
    }
    Ok(0)
}

fn explain(args: ExplainArgs) -> Result<u8> {
    let xdg = XdgPaths::discover()?;
    let record = BuildIndex::open(&xdg.data)?.load(&args.build_id)?;
    let artifact_status = if !record.apk.is_file() {
        "missing"
    } else if rn_apk_store::archive::sha256_file(&record.apk)? == record.apk_sha256 {
        "verified"
    } else {
        "digest-mismatch"
    };
    if args.json {
        print_json(&serde_json::json!({
            "schema": "rn-apk.explain/v1",
            "record": record,
            "artifactStatus": artifact_status,
        }))?;
    } else {
        println!("build: {}", record.build_id);
        println!("engine: {:?}", record.engine);
        println!("plan: {}", record.plan_digest);
        println!("APK: {}", record.apk.display());
        println!("artifact status: {artifact_status}");
        println!("report: {}", record.build_report.display());
        println!("provenance: {}", record.provenance.display());
    }
    Ok(if artifact_status == "digest-mismatch" {
        ErrorCategory::Verification.exit_code()
    } else {
        0
    })
}

fn release(command: ReleaseCommand) -> Result<u8> {
    match command {
        ReleaseCommand::Verify {
            manifest,
            trust_root,
            platform,
            artifact,
            json,
        } => {
            let signed: SignedLauncherRelease = read_json(&manifest)?;
            let trust: LauncherTrustRoot = read_json(&trust_root)?;
            let verifier = LauncherReleaseVerifier::new(trust)?;
            let xdg = XdgPaths::discover()?;
            let verified = LauncherSequenceStore::open(&xdg.data)?.verify_and_record(
                &verifier,
                &signed,
                now_unix(),
            )?;
            let artifact_report = match (platform, artifact) {
                (Some(platform), Some(artifact)) => {
                    Some(verifier.verify_artifact(&verified, &platform, &artifact)?)
                }
                (None, None) => None,
                _ => {
                    return Err(RnApkError::new(
                        ErrorId::InvalidArguments,
                        ErrorCategory::Cli,
                        "--platform and --artifact must be provided together",
                    ));
                }
            };
            if json {
                print_json(&serde_json::json!({
                    "schema": "rn-apk.release-verification/v1",
                    "release": verified,
                    "artifact": artifact_report,
                }))?;
            } else {
                println!("launcher release verified: {}", verified.version);
                println!("release sequence: {}", verified.sequence);
                if let Some(artifact) = artifact_report {
                    println!("artifact verified: {}", artifact.filename);
                    println!("SHA-256: {}", artifact.sha256);
                }
            }
        }
        ReleaseCommand::RotateCatalogTrust {
            current,
            rotation,
            output,
            json,
        } => {
            let current: TrustRoot = read_json(&current)?;
            let rotation: SignedTrustRotation = read_json(&rotation)?;
            let rotated = CatalogVerifier::new(current)?.apply_rotation(&rotation, now_unix())?;
            atomic_json(&output, &rotated)?;
            if json {
                print_json(&rotated)?;
            } else {
                println!("catalog trust root rotated: {}", output.display());
                println!("root sequence: {}", rotated.sequence);
                println!("minimum catalog sequence: {}", rotated.minimum_sequence);
            }
        }
        ReleaseCommand::Sbom {
            cargo_lock,
            from_plan,
            catalog,
            trust_root,
            output,
            json,
        } => {
            let plan: FinalPlan = read_json(&from_plan)?;
            let catalog = load_verified_catalog(&catalog, &trust_root)?;
            let sbom = generate_spdx_sbom(&cargo_lock, &plan, &catalog, now_unix())?;
            atomic_json(&output, &sbom)?;
            if json {
                print_json(&sbom)?;
            } else {
                println!("SPDX SBOM written: {}", output.display());
                println!("SHA-256: {}", rn_apk_store::archive::sha256_file(&output)?);
            }
        }
        ReleaseCommand::Check {
            budgets,
            measurements,
            json,
        } => {
            let budgets: ReleaseBudgets = read_json(&budgets)?;
            let measurements: ReleaseMeasurements = read_json(&measurements)?;
            let report = check_budgets(&budgets, &measurements)?;
            if json {
                print_json(&report)?;
            } else if report.passed {
                println!("release budgets passed for {}", report.host_id);
            } else {
                for violation in &report.violations {
                    println!(
                        "budget exceeded: {}={}{} (max {}{})",
                        violation.metric,
                        violation.actual,
                        violation.unit,
                        violation.maximum,
                        violation.unit
                    );
                }
            }
            if !report.passed {
                return Err(RnApkError::new(
                    ErrorId::ReleaseBudgetExceeded,
                    ErrorCategory::Verification,
                    format!("{} release budget(s) exceeded", report.violations.len()),
                ));
            }
        }
    }
    Ok(0)
}

fn sandbox_executor() -> Result<u8> {
    match rn_apk_core::sandbox::executor_from_stdin() {
        Ok(code) => Ok(code),
        Err(error) => {
            let encoded = serde_json::to_string(&error).unwrap_or_else(|_| {
                "{\"id\":\"SANDBOX_SETUP_FAILED\",\"summary\":\"sandbox setup failed\"}".into()
            });
            eprintln!("{}{encoded}", rn_apk_core::sandbox::SANDBOX_ERROR_MARKER);
            Ok(rn_apk_core::sandbox::SANDBOX_SETUP_EXIT)
        }
    }
}

fn doctor(args: DoctorArgs) -> Result<u8> {
    let (config, facts) = analyze_request(&args.project, args.config.as_deref())?;
    let effective = EffectiveConfig::resolve(config.as_ref(), &CliOverrides::default());
    let catalog = load_optional_catalog(args.catalog.as_deref(), args.trust_root.as_deref())?;
    let mut report = Planner::new(catalog.as_ref()).doctor(&facts, &PlanOptions::new(effective))?;
    if catalog.is_none() {
        report.ok = false;
        report.blockers.insert(0,rn_apk_project::model::UnresolvedRequirement {
            id:"BOOTSTRAP_REQUIRED".into(),
            reason:"no signed toolchain catalog; versions normally supplied by it are unresolved".into(),
            resolution:"complete rn-apk bootstrap or use build --bootstrap; alternatively supply --catalog and --trust-root".into(),
        });
    }
    if args.json {
        print_json(&report)?;
    } else {
        println!("project: {}", report.project.display());
        if let Some(catalog) = &catalog {
            println!(
                "catalog: verified (sequence {}, {} layers)",
                catalog.sequence,
                catalog.layers.len()
            );
        } else {
            println!("catalog: missing");
        }
        println!(
            "status: {}",
            if report.ok {
                "static checks passed"
            } else {
                "incomplete"
            }
        );
        for blocker in &report.blockers {
            println!("- {}: {}", blocker.id, blocker.reason);
            println!("  resolution: {}", blocker.resolution);
        }
    }
    Ok(if report.ok {
        0
    } else {
        ErrorCategory::Project.exit_code()
    })
}

fn plan(args: PlanArgs) -> Result<u8> {
    let (config, facts) = analyze_request(&args.project, args.config.as_deref())?;
    let effective = EffectiveConfig::resolve(config.as_ref(), &CliOverrides::default());
    let catalog = load_optional_catalog(args.catalog.as_deref(), args.trust_root.as_deref())?;
    if args.probe && catalog.is_none() {
        return Err(RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            "--probe requires a trusted catalog",
        )
        .hint("run `rn-apk bootstrap` or pass --catalog and --trust-root"));
    }
    let planner = Planner::new(catalog.as_ref());
    let draft = planner.draft(&facts, &PlanOptions::new(effective).with_probe(args.probe))?;
    let value = if let Some(catalog) = &catalog {
        if args.probe {
            serde_json::to_value(planner.bootstrap(&draft, catalog)?)
        } else if draft.body.unresolved.is_empty() {
            serde_json::to_value(planner.finalize(&draft, catalog)?)
        } else {
            serde_json::to_value(&draft)
        }
    } else {
        serde_json::to_value(&draft)
    }
    .map_err(serialization_error)?;
    if let Some(path) = &args.output {
        atomic_json(path, &value)?;
    }
    if args.json {
        print_json(&value)?;
    } else if let Some(path) = &args.output {
        println!("plan written to {}", path.display());
    } else {
        print_json(&value)?;
    }
    Ok(if args.probe || draft.body.unresolved.is_empty() {
        0
    } else {
        ErrorCategory::Project.exit_code()
    })
}

fn build(args: BuildArgs) -> Result<u8> {
    if !matches!(
        args.keep_workdir.as_str(),
        "never" | "on-failure" | "always"
    ) {
        return Err(RnApkError::new(
            ErrorId::InvalidArguments,
            ErrorCategory::Cli,
            "--keep-workdir must be never, on-failure, or always",
        ));
    }
    if !matches!(args.reproducible.as_str(), "strict" | "best-effort" | "off") {
        return Err(RnApkError::new(
            ErrorId::InvalidArguments,
            ErrorCategory::Cli,
            "--reproducible must be strict, best-effort, or off",
        ));
    }
    let (config, facts) = analyze_request(&args.project, args.config.as_deref())?;
    let overrides = CliOverrides {
        engine: args.engine.map(Into::into),
        module: args.module.clone(),
        variant: args.variant.clone(),
        abis: args.abi.clone(),
        network: args.network.map(Into::into),
        sandbox: args.sandbox.map(Into::into),
        install: args.install_deps.map(Into::into),
        node: args.node.clone(),
        jdk: args.jdk.clone(),
        compile_sdk: args.compile_sdk,
        build_tools: args.build_tools.clone(),
        ndk: args.ndk.clone(),
        cmake: args.cmake.clone(),
        universal_apk: None,
        host_pack: args.host_pack.clone(),
        runtime_abi_sha256: args.runtime_abi_sha256.clone(),
        hermes_bytecode_abi: args.hermes_bytecode_abi.clone(),
        capabilities: args.capability.clone(),
        application_id: args.application_id.clone(),
        version_code: args.version_code,
        version_name: args.version_name.clone(),
        label: args.label.clone(),
    };
    let effective = EffectiveConfig::resolve(config.as_ref(), &overrides);
    if args.reproducible == "strict" && effective.sandbox != SandboxPolicy::Strict {
        return Err(RnApkError::new(
            ErrorId::SandboxPolicyInvalid,
            ErrorCategory::Cli,
            "--reproducible strict requires --sandbox strict",
        ));
    }
    if args.reproducible == "strict" && effective.network == NetworkPolicy::Build {
        return Err(RnApkError::new(
            ErrorId::SandboxPolicyInvalid,
            ErrorCategory::Cli,
            "--reproducible strict forbids build-phase network access",
        ));
    }
    if args.offline && effective.network == NetworkPolicy::Build {
        return Err(RnApkError::new(
            ErrorId::InvalidArguments,
            ErrorCategory::Cli,
            "--offline conflicts with --network build",
        ));
    }
    if args.bootstrap {
        if effective.network == NetworkPolicy::None
            || matches!(args.stop_after, Some(StopAfter::Plan))
        {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                "--bootstrap requires network resolve/build and cannot be used with --stop-after plan",
            ));
        }
        let xdg = XdgPaths::discover()?;
        let store = ContentStore::open(&xdg.cache)?;
        let report = bootstrap_with_progress(
            &store,
            &xdg.data,
            &BootstrapOptions {
                force: false,
                artifact_dir: args.artifact_dir.clone(),
            },
            |step| eprintln!("[bootstrap] {step}"),
        )?;
        eprintln!(
            "[bootstrap] {}: {} layers, {}",
            if report.reused { "reused" } else { "ready" },
            report.layers.len(),
            report.package_manager
        );
    }
    let catalog = load_optional_catalog(args.catalog.as_deref(), args.trust_root.as_deref())?;
    let planner = Planner::new(catalog.as_ref());
    let early_stage = args.stop_after;
    let needs_probe = !matches!(early_stage, Some(StopAfter::Plan | StopAfter::Metro));
    let draft = planner.draft(&facts, &PlanOptions::new(effective).with_probe(needs_probe))?;
    if matches!(early_stage, Some(StopAfter::Plan)) {
        print_json(&draft)?;
        return Ok(if draft.body.unresolved.is_empty() {
            0
        } else {
            ErrorCategory::Project.exit_code()
        });
    }
    let catalog = catalog.as_ref().ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            format!("bootstrap incomplete: no trusted catalog for {}. Changing --output does not install tools", facts.name),
        )
        .hint("run `rn-apk bootstrap` successfully first, use `build --bootstrap`, or pass --catalog and --trust-root")
    })?;
    if matches!(early_stage, Some(StopAfter::Metro)) {
        if !draft.body.unresolved.is_empty() {
            print_json(&draft)?;
            return Ok(ErrorCategory::Project.exit_code());
        }
        let final_plan = planner.finalize(&draft, catalog)?;
        return execute_metro_build(&facts.project_root, &final_plan, catalog, &args);
    }
    if draft.body.engine == Engine::Shell {
        if matches!(early_stage, Some(StopAfter::Probe)) {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                "--stop-after probe is only valid for the compat engine",
            ));
        }
        let final_plan = planner.finalize(&draft, catalog)?;
        return pipeline::execute_shell_build(&facts, &final_plan, catalog, &args);
    }
    pipeline::execute_android_build(&facts, &draft, &planner, catalog, &args)
}

fn execute_metro_build(
    original_project_root: &Path,
    plan: &FinalPlan,
    catalog: &Catalog,
    args: &BuildArgs,
) -> Result<u8> {
    plan.verify_for_catalog(catalog)?;
    let xdg = XdgPaths::discover()?;
    let store = ContentStore::open(&xdg.cache)?;
    let receipts = LicenseReceiptStore::open(&xdg.data)?;
    let offline = args.offline || plan.body.plan.network == NetworkPolicy::None;
    let downloader = Downloader::new(fetch_policy(catalog, args.allow_local_artifacts, offline)?);
    let resolver = ToolchainResolver {
        catalog,
        store: &store,
        downloader: &downloader,
        licenses: &receipts,
        runner: Default::default(),
        strict_smoke: plan.body.plan.sandbox == SandboxPolicy::Strict,
        extraction_limits: ExtractionLimits::default(),
    };
    let token = cancellation_token()?;
    let layer_ids: Vec<_> = plan
        .body
        .tools
        .iter()
        .map(|tool| tool.layer_id.clone())
        .collect();
    let resolved = resolver.resolve(&layer_ids, &plan.digest, &token)?;
    let node_tool = plan
        .body
        .tools
        .iter()
        .find(|tool| tool.requirement.kind == LayerKind::Node)
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Project,
                "FinalPlan has no Node layer",
            )
        })?;
    let manager = plan.body.plan.js.package_manager.as_ref().ok_or_else(|| {
        RnApkError::new(
            ErrorId::PlanInvalid,
            ErrorCategory::Project,
            "FinalPlan has no package manager facts",
        )
    })?;
    let manager_tool = plan
        .body
        .tools
        .iter()
        .find(|tool| tool.requirement.kind == manager.kind.layer_kind())
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::PlanInvalid,
                ErrorCategory::Project,
                "FinalPlan has no matching package manager layer",
            )
        })?;
    let payload = |id: &str| {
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
    };
    let node_manifest = catalog
        .layer(&node_tool.layer_id)
        .expect("FinalPlan layer was resolved from catalog");
    let manager_manifest = catalog
        .layer(&manager_tool.layer_id)
        .expect("FinalPlan layer was resolved from catalog");
    let node_relative = node_manifest.entrypoints.get("node").ok_or_else(|| {
        RnApkError::new(
            ErrorId::CatalogInvalid,
            ErrorCategory::Toolchain,
            "Node layer has no `node` entrypoint",
        )
    })?;
    let manager_key = match manager.kind {
        PackageManagerKind::Npm => "npm",
        PackageManagerKind::Pnpm => "pnpm",
        PackageManagerKind::Yarn => "yarn",
    };
    let manager_relative = manager_manifest
        .entrypoints
        .get(manager_key)
        .or_else(|| manager_manifest.entrypoints.get("cli"))
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("package manager layer has no `{manager_key}` or `cli` entrypoint"),
            )
        })?;
    let node =
        rn_apk_core::paths::safe_join(&payload(&node_tool.layer_id)?, Path::new(node_relative))?;
    let manager_cli = rn_apk_core::paths::safe_join(
        &payload(&manager_tool.layer_id)?,
        Path::new(manager_relative),
    )?;
    let toolchain = JsToolchain::new(
        node,
        &node_tool.requirement.version,
        manager_cli,
        manager.kind,
        &manager_tool.requirement.version,
        &manager_tool.requirement.platform,
    )?;
    let attempt = format!(
        "{}-{}-{}",
        &plan.digest[..12],
        std::process::id(),
        now_unix()
    );
    let work = store.root().join("work").join(attempt);
    fs::create_dir_all(&work)
        .map_err(|error| RnApkError::io("cannot create Metro build workspace", error))?;
    let mut work_guard = WorkdirGuard::new(work.clone(), &args.keep_workdir);
    let immutable_snapshot = SourceSnapshot::create(
        &plan.body.plan.workspace_root,
        &plan.body.plan.project_root,
        &work.join("source-base"),
        &SnapshotPolicy {
            include_node_modules: matches!(plan.body.plan.js.install_policy, InstallPolicy::Never),
            ..SnapshotPolicy::default()
        },
    )?;
    let snapshot = immutable_snapshot.writable_clone(&work.join("build-overlay"))?;
    let js_cache = store
        .root()
        .join("project-caches")
        .join(&plan.body.plan.project_digest)
        .join("js");
    DependencyInstaller {
        runner: isolation::build_runner(
            plan.body.plan.sandbox,
            SandboxPhase::Dependencies,
            if offline {
                SandboxNetwork::Deny
            } else {
                SandboxNetwork::Allow
            },
            &immutable_snapshot,
            &resolved,
            &work,
            [],
            [js_cache.clone()],
        )?,
    }
    .prepare(
        &snapshot,
        &plan.body.plan.js,
        &toolchain,
        &js_cache,
        offline,
        &token,
    )?;
    let result = MetroBundler {
        runner: isolation::build_runner(
            plan.body.plan.sandbox,
            SandboxPhase::Build,
            if plan.body.plan.network == NetworkPolicy::Build {
                SandboxNetwork::Allow
            } else {
                SandboxNetwork::Deny
            },
            &immutable_snapshot,
            &resolved,
            &work,
            [],
            [],
        )?,
    }
    .bundle(&snapshot, &plan.body.plan.js, &toolchain, &token)?;
    let output = args.output.clone().unwrap_or_else(|| {
        original_project_root
            .join("dist/rn-apk")
            .join(format!("metro-{}", &plan.digest[..12]))
    });
    publish_metro(&snapshot, &plan.body.plan.js, &result, &output)?;
    if args.json_events {
        println!(
            "{}",
            serde_json::json!({
                "schema": "rn-apk.event/v1",
                "seq": 1,
                "stage": "metro-bundle",
                "kind": "artifact",
                "path": output,
                "sha256": result.bundle.sha256
            })
        );
    } else {
        println!("Metro stage completed: {}", output.display());
        println!("bundle SHA-256: {}", result.bundle.sha256);
        println!("assets: {}", result.assets.len());
    }
    work_guard.succeed();
    Ok(0)
}

fn verify(args: VerifyArgs) -> Result<u8> {
    let apk = args.apk.canonicalize().map_err(|error| {
        RnApkError::new(
            ErrorId::ApkInvalid,
            ErrorCategory::Verification,
            format!("cannot resolve APK {}", args.apk.display()),
        )
        .caused_by(error)
    })?;
    let tools = SigningTools {
        java: ExecutablePath::new(&args.java)?,
        zipalign: ExecutablePath::new(&args.zipalign)?,
        apksigner: ExecutablePath::new(&args.apksigner)?,
    };
    let report = SigningBroker::default().verify(
        &apk,
        &tools,
        &VerifyPolicy {
            require_v2: true,
            expected_certificate_sha256: args.expect_cert_sha256,
        },
        &cancellation_token()?,
    )?;
    if args.json {
        print_json(&report)?;
    } else {
        println!("APK verified: {}", apk.display());
        println!("SHA-256: {}", report.apk_sha256);
        println!("certificate SHA-256: {}", report.certificate_sha256);
        println!(
            "schemes: v1={} v2={} v3={} v3.1={}",
            report.verified_v1, report.verified_v2, report.verified_v3, report.verified_v31
        );
    }
    Ok(0)
}

fn key(command: KeyCommand) -> Result<u8> {
    let xdg = XdgPaths::discover()?;
    let store = IdentityStore::open(&xdg.data)?;
    match command {
        KeyCommand::Init { name, keytool } => {
            let identity = store.init_development(
                &name,
                ExecutablePath::new(keytool)?,
                &cancellation_token()?,
            )?;
            println!("development signing identity ready: {}", identity.name);
        }
        KeyCommand::Import {
            name,
            keystore,
            key,
            cert,
            alias,
            store_type,
            password_env,
        } => match (keystore, key, cert) {
            (Some(keystore), None, None) => {
                let alias = alias.ok_or_else(|| {
                    RnApkError::new(
                        ErrorId::InvalidArguments,
                        ErrorCategory::Cli,
                        "keystore import requires --alias",
                    )
                })?;
                let password = import_password(password_env.as_deref(), true)?
                    .expect("required import password");
                store.import_keystore(&name, &keystore, store_type.into(), &alias, &password)?;
                println!("keystore identity imported: {name}");
            }
            (None, Some(key), Some(cert)) if alias.is_none() => {
                let password = import_password(password_env.as_deref(), false)?;
                store.import_pkcs8_x509(&name, &key, &cert, password.as_deref())?;
                println!("PKCS#8/X.509 identity imported: {name}");
            }
            _ => {
                return Err(RnApkError::new(
                    ErrorId::InvalidArguments,
                    ErrorCategory::Cli,
                    "import exactly one --keystore, or the pair --key and --cert",
                ));
            }
        },
        KeyCommand::List => {
            for identity in store.list()? {
                let kind = match identity.material {
                    rn_apk_signing::IdentityMaterial::Keystore { .. } => "keystore",
                    rn_apk_signing::IdentityMaterial::Pkcs8X509 { .. } => "pkcs8-x509",
                };
                println!(
                    "{}  {}  {}",
                    identity.name,
                    kind,
                    if identity.development_only {
                        "development"
                    } else {
                        "release-capable"
                    }
                );
            }
        }
        KeyCommand::Fingerprint { name, keytool } => {
            let fingerprint =
                store.fingerprint(&name, ExecutablePath::new(keytool)?, &cancellation_token()?)?;
            println!("{fingerprint}");
        }
    }
    Ok(0)
}

fn import_password(name: Option<&str>, required: bool) -> Result<Option<String>> {
    let Some(name) = name else {
        if required {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                "keystore import requires --password-env <variable>",
            ));
        }
        return Ok(None);
    };
    if !rn_apk_core::process::env_key_is_safe(std::ffi::OsStr::new(name)) {
        return Err(RnApkError::new(
            ErrorId::InvalidArguments,
            ErrorCategory::Cli,
            "--password-env is not a safe environment variable name",
        ));
    }
    let value = std::env::var(name).map_err(|_| {
        RnApkError::new(
            ErrorId::SigningIdentityInvalid,
            ErrorCategory::Signing,
            format!("password environment variable {name} is not set"),
        )
    })?;
    if value.is_empty() {
        return Err(RnApkError::new(
            ErrorId::SigningIdentityInvalid,
            ErrorCategory::Signing,
            "identity import password is empty",
        ));
    }
    Ok(Some(value))
}

struct WorkdirGuard {
    path: PathBuf,
    policy: String,
    succeeded: bool,
}

impl WorkdirGuard {
    fn new(path: PathBuf, policy: &str) -> Self {
        Self {
            path,
            policy: policy.into(),
            succeeded: false,
        }
    }

    fn succeed(&mut self) {
        self.succeeded = true;
    }
}

impl Drop for WorkdirGuard {
    fn drop(&mut self) {
        let keep = self.policy == "always" || (self.policy == "on-failure" && !self.succeeded);
        if !keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn capsule(command: CapsuleCommand) -> Result<u8> {
    let xdg = XdgPaths::discover()?;
    match command {
        CapsuleCommand::List { json } => {
            let objects = ContentStore::open(&xdg.cache)?.list_objects()?;
            if json {
                print_json(&objects)?;
            } else {
                for object in objects {
                    println!("{}  {}", object.digest, object.layer_id);
                }
            }
        }
        CapsuleCommand::Gc { dry_run, json } => {
            let report = ContentStore::open(&xdg.cache)?.gc(dry_run)?;
            if json {
                print_json(&report)?;
            } else {
                println!("reachable: {}", report.reachable);
                println!("removed: {}", report.removed.len());
                println!("would remove: {}", report.would_remove.len());
            }
        }
        CapsuleCommand::License(LicenseCommand::Accept { id, digest }) => {
            let path = LicenseReceiptStore::open(&xdg.data)?.accept(&id, &digest)?;
            println!("license receipt written: {}", path.display());
        }
        CapsuleCommand::License(LicenseCommand::ImportAndroid { from }) => {
            let licenses = LicenseReceiptStore::open(&xdg.data)?;
            let imported = licenses.import_android_sdk_licenses(&from)?;
            let removed_views = ContentStore::open(&xdg.cache)?.purge_views()?;
            println!("Android SDK licenses imported: {imported}");
            println!("synthetic views invalidated: {removed_views}");
        }
        CapsuleCommand::Fetch(args) => {
            let plan: FinalPlan = read_json(&args.from_plan)?;
            let catalog = load_verified_catalog(&args.catalog, &args.trust_root)?;
            plan.verify_for_catalog(&catalog)?;
            let store = ContentStore::open(&xdg.cache)?;
            let downloader =
                Downloader::new(fetch_policy(&catalog, args.allow_local_artifacts, false)?);
            let receipts = LicenseReceiptStore::open(&xdg.data)?;
            let resolver = ToolchainResolver {
                catalog: &catalog,
                store: &store,
                downloader: &downloader,
                licenses: &receipts,
                runner: Default::default(),
                strict_smoke: plan.body.plan.sandbox == SandboxPolicy::Strict,
                extraction_limits: ExtractionLimits::default(),
            };
            let token = cancellation_token()?;
            let ids: Vec<_> = plan
                .body
                .tools
                .iter()
                .map(|tool| tool.layer_id.clone())
                .collect();
            let resolved = resolver.resolve(&ids, &plan.digest, &token)?;
            if args.json {
                print_json(&resolved)?;
            } else {
                println!("toolchain view: {}", resolved.view.display());
                println!("layers: {}", resolved.layers.len());
            }
        }
    }
    Ok(0)
}

fn purge(args: PurgeArgs) -> Result<u8> {
    if !args.all && !args.project {
        return Err(RnApkError::new(
            ErrorId::InvalidArguments,
            ErrorCategory::Cli,
            "purge requires --all or --project",
        ));
    }
    if args.project {
        let (_, facts) = analyze_request(Path::new("."), None)?;
        let xdg = XdgPaths::discover()?;
        let removed = ContentStore::open(&xdg.cache)?.purge_project_cache(&facts.source_digest)?;
        println!(
            "project cache {}",
            if removed {
                "purged"
            } else {
                "was already empty"
            }
        );
        return Ok(0);
    }
    let xdg = XdgPaths::discover()?;
    ContentStore::open(&xdg.cache)?.purge_all()?;
    println!("private toolchain/cache state purged; signing data was not touched");
    Ok(0)
}

fn analyze_request(
    requested_project: &Path,
    explicit_config: Option<&Path>,
) -> Result<(Option<RnApkConfig>, rn_apk_project::ProjectFacts)> {
    let requested_root = requested_project.canonicalize().map_err(|error| {
        RnApkError::new(
            ErrorId::ProjectRootInvalid,
            ErrorCategory::Project,
            format!(
                "cannot resolve project path {}",
                requested_project.display()
            ),
        )
        .caused_by(error)
    })?;
    let config_path = explicit_config
        .map(PathBuf::from)
        .unwrap_or_else(|| requested_root.join("rn-apk.toml"));
    let config_path = if config_path.is_file() {
        config_path.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::ConfigInvalid,
                ErrorCategory::Cli,
                format!("cannot resolve config {}", config_path.display()),
            )
            .caused_by(error)
        })?
    } else {
        config_path
    };
    let config = if config_path.is_file() {
        Some(RnApkConfig::load(&config_path)?)
    } else if explicit_config.is_some() {
        return Err(RnApkError::new(
            ErrorId::ConfigInvalid,
            ErrorCategory::Cli,
            format!("explicit config does not exist: {}", config_path.display()),
        ));
    } else {
        None
    };
    let config_base = config_path.parent().unwrap_or(&requested_root);
    let project_root = config
        .as_ref()
        .and_then(|value| value.project.root.as_ref())
        .map(|path| {
            if path.is_absolute() {
                path.clone()
            } else {
                config_base.join(path)
            }
        })
        .unwrap_or_else(|| requested_root.clone());
    let mut analyzer = ProjectAnalyzer::new(&project_root);
    if let Some(path) = config
        .as_ref()
        .and_then(|value| value.project.android_root.as_ref())
    {
        analyzer = analyzer.android_root(if path.is_absolute() {
            path.clone()
        } else {
            config_base.join(path)
        });
    }
    if let Some(path) = config
        .as_ref()
        .and_then(|value| value.project.workspace_root.as_ref())
    {
        analyzer = analyzer.workspace_root(if path.is_absolute() {
            path.clone()
        } else {
            config_base.join(path)
        });
    }
    Ok((config, analyzer.analyze()?))
}

fn load_optional_catalog(catalog: Option<&Path>, trust: Option<&Path>) -> Result<Option<Catalog>> {
    match (catalog, trust) {
        (None, None) => {
            let xdg = XdgPaths::discover()?;
            let catalog = xdg.data.join("catalog.json");
            let trust = xdg.data.join("trust-root.json");
            match (catalog.is_file(), trust.is_file()) {
                (false, false) => Ok(None),
                (true, true) => load_verified_catalog(&catalog, &trust).map(Some),
                _ => Err(RnApkError::new(
                    ErrorId::CatalogInvalid,
                    ErrorCategory::Toolchain,
                    "default bootstrap catalog state is incomplete",
                )
                .hint("inspect the existing files; restore catalog.json and trust-root.json together or use a fresh XDG_DATA_HOME")),
            }
        }
        (Some(catalog), Some(trust)) => load_verified_catalog(catalog, trust).map(Some),
        _ => Err(RnApkError::new(
            ErrorId::InvalidArguments,
            ErrorCategory::Cli,
            "--catalog and --trust-root must be provided together",
        )),
    }
}

fn load_verified_catalog(catalog: &Path, trust: &Path) -> Result<Catalog> {
    let signed: SignedCatalog = read_json(catalog)?;
    let trust: TrustRoot = read_json(trust)?;
    let verifier = CatalogVerifier::new(trust)?;
    let xdg = XdgPaths::discover()?;
    CatalogSequenceStore::open(&xdg.data)?.verify_and_record(&verifier, &signed, now_unix())
}

fn fetch_policy(
    catalog: &Catalog,
    allow_local_artifacts: bool,
    offline: bool,
) -> Result<FetchPolicy> {
    let mut allowed_hosts = BTreeSet::new();
    for layer in &catalog.layers {
        let url = url::Url::parse(&layer.archive.url).map_err(|error| {
            RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                format!("layer {} has an invalid URL", layer.id),
            )
            .caused_by(error)
        })?;
        if let Some(host) = url.host_str() {
            allowed_hosts.insert(host.to_ascii_lowercase());
        }
        allowed_hosts.extend(
            layer
                .archive
                .allowed_redirect_hosts
                .iter()
                .map(|host| host.to_ascii_lowercase()),
        );
    }
    Ok(FetchPolicy {
        allowed_hosts,
        allow_file_urls: allow_local_artifacts,
        allow_http_loopback: allow_local_artifacts,
        offline,
        ..FetchPolicy::default()
    })
}

fn publish_metro(
    snapshot: &SourceSnapshot,
    js_plan: &rn_apk_project::model::JsPlan,
    result: &rn_apk_project::js::MetroResult,
    destination: &Path,
) -> Result<()> {
    if destination.exists() {
        return Err(RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Artifact,
            format!("Metro output already exists: {}", destination.display()),
        ));
    }
    let parent = destination.parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Artifact,
            "Metro output has no parent",
        )
    })?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create Metro output parent", error))?;
    let staging = tempfile::Builder::new()
        .prefix(".metro-output-")
        .tempdir_in(parent)
        .map_err(|error| RnApkError::io("cannot create Metro output staging directory", error))?;
    let bundle_source = snapshot.project_root.join(&result.bundle.path);
    fs::copy(&bundle_source, staging.path().join("index.android.bundle"))
        .map_err(|error| RnApkError::io("cannot stage Metro bundle", error))?;
    for asset in &result.assets {
        let source = snapshot.project_root.join(&asset.path);
        let asset_relative = asset
            .path
            .strip_prefix(&js_plan.assets_output)
            .unwrap_or(&asset.path);
        let destination = staging.path().join("assets").join(asset_relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| RnApkError::io("cannot stage Metro asset directory", error))?;
        }
        fs::copy(source, destination)
            .map_err(|error| RnApkError::io("cannot stage Metro asset", error))?;
    }
    atomic_json(&staging.path().join("metro-result.json"), result)?;
    let staging_path = staging.keep();
    fs::rename(staging_path, destination)
        .map_err(|error| RnApkError::io("cannot publish Metro output", error))?;
    Ok(())
}

fn cancellation_token() -> Result<CancellationToken> {
    let token = CancellationToken::default();
    let signal_token = token.clone();
    ctrlc::set_handler(move || signal_token.cancel()).map_err(|error| {
        RnApkError::new(
            ErrorId::InternalInvariant,
            ErrorCategory::Internal,
            "cannot install cancellation handler",
        )
        .caused_by(error)
    })?;
    Ok(token)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(
        &fs::read(path)
            .map_err(|error| RnApkError::io(format!("cannot read {}", path.display()), error))?,
    )
    .map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Cli,
            format!("{} is not valid JSON for this command", path.display()),
        )
        .caused_by(error)
    })
}

fn print_json(value: &impl Serialize) -> Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(serialization_error)?;
    println!("{text}");
    Ok(())
}

fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create JSON output parent", error))?;
    let temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create JSON output staging file", error))?;
    serde_json::to_writer_pretty(temporary.as_file(), value).map_err(serialization_error)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync JSON output", error))?;
    temporary
        .persist(path)
        .map_err(|error| RnApkError::io("cannot publish JSON output", error.error))?;
    Ok(())
}

fn serialization_error(error: impl std::fmt::Display) -> RnApkError {
    RnApkError::new(
        ErrorId::Serialization,
        ErrorCategory::Internal,
        "JSON serialization failed",
    )
    .caused_by(error)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn bootstrap_is_explicit_and_never_combines_with_offline_or_external_catalogs() {
        assert!(
            Cli::try_parse_from([
                "rn-apk",
                "build",
                "--bootstrap",
                "--artifact-dir",
                "archives"
            ])
            .is_ok()
        );
        for args in [
            vec!["--artifact-dir", "archives"],
            vec!["--bootstrap", "--offline"],
            vec!["--bootstrap", "--catalog", "custom"],
            vec!["--bootstrap", "--trust-root", "custom"],
        ] {
            assert!(Cli::try_parse_from(["rn-apk", "build"].into_iter().chain(args)).is_err());
        }
    }

    #[test]
    fn cli_contract_is_internally_consistent() {
        Cli::command().debug_assert();
        let help = Cli::command().render_long_help().to_string();
        for command in [
            "bootstrap",
            "doctor",
            "plan",
            "build",
            "verify",
            "explain",
            "capsule",
            "kit",
            "key",
            "release",
        ] {
            assert!(help.contains(command));
        }
    }
}
