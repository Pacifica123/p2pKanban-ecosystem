use crate::archive::{
    ExtractionLimits, extract_verified_shape, inventory_extracted_archive, sha256_file,
};
use crate::catalog::{
    ArchiveFormat, ArchiveSource, Catalog, CatalogVerifier, CompatibilityProfile, ExposePath,
    LayerKind, LayerManifest, SignedCatalog, SmokeCommand, TrustRoot, catalog_signing_bytes,
};
use crate::store::ContentStore;
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use fs2::FileExt;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

const PLATFORM: &str = "linux-x86_64";
const NODE_VERSION: &str = "22.23.1";
const NPM_VERSION: &str = "10.9.8";
const JDK_VERSION: &str = "17.0.19";
const GRADLE_VERSION: &str = "9.3.1";
const COMPILE_SDK: u32 = 36;
const BUILD_TOOLS_VERSION: &str = "36.0.0";
const ADDITIONAL_BUILD_TOOLS_VERSION: &str = "35.0.0";
const NDK_VERSION: &str = "27.1.12297006";
const CMAKE_VERSION: &str = "3.22.1";
const PROBE_VERSION: &str = "1.0.0";
const GRADLE_WRAPPER_931_SHA256: &str =
    "b3a875ddc1f044746e1b1a55f645584505f4a10438c1afea9f15e92a7c42ec13";
const BOOTSTRAP_REF: &str = "bootstrap-p15";
const LOCAL_KEY_ID: &str = "local-bootstrap-1";
const LOCAL_ROOT_ID: &str = "local-bootstrap";
const PROBE_SCRIPT: &[u8] =
    include_bytes!("../../../assets/gradle-probe/agp8/rn-apk-probe.init.gradle");

#[derive(Debug, Clone)]
pub struct BootstrapOptions {
    pub force: bool,
    pub artifact_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapReport {
    pub schema: String,
    pub reused: bool,
    pub platform: String,
    pub catalog: PathBuf,
    pub trust_root: PathBuf,
    pub catalog_sequence: u64,
    pub layers: Vec<String>,
    pub package_manager: String,
    pub compile_sdk: u32,
    pub build_tools: String,
    pub ndk: String,
    pub cmake: String,
}

#[derive(Debug, Clone)]
struct Seed {
    id: &'static str,
    kind: LayerKind,
    version: &'static str,
    url: &'static str,
    sha256: &'static str,
    format: ArchiveFormat,
    max_bytes: u64,
    redirect_hosts: &'static [&'static str],
}

const SEEDS: &[Seed] = &[
    Seed {
        id: "node-22.23.1-linux-x86_64",
        kind: LayerKind::Node,
        version: NODE_VERSION,
        url: "https://nodejs.org/dist/v22.23.1/node-v22.23.1-linux-x64.tar.xz",
        sha256: "9749e988f437343b7fa832c69ded82a312e41a03116d766797ac14f6f9eee578",
        format: ArchiveFormat::TarXz,
        max_bytes: 100 * 1024 * 1024,
        redirect_hosts: &[],
    },
    Seed {
        id: "jdk-temurin-17.0.19-linux-x86_64",
        kind: LayerKind::Jdk,
        version: JDK_VERSION,
        url: "https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.19%2B10/OpenJDK17U-jdk_x64_linux_hotspot_17.0.19_10.tar.gz",
        sha256: "d8afc263758141a66e0e3aafc321e783f7016696f4eaea067d340a269037d331",
        format: ArchiveFormat::TarGz,
        max_bytes: 300 * 1024 * 1024,
        redirect_hosts: &[
            "release-assets.githubusercontent.com",
            "objects.githubusercontent.com",
        ],
    },
    Seed {
        id: "gradle-9.3.1-linux-x86_64",
        kind: LayerKind::Gradle,
        version: GRADLE_VERSION,
        url: "https://downloads.gradle.org/distributions/gradle-9.3.1-bin.zip",
        sha256: "b266d5ff6b90eada6dc3b20cb090e3731302e553a27c5d3e4df1f0d76beaff06",
        format: ArchiveFormat::Zip,
        max_bytes: 200 * 1024 * 1024,
        redirect_hosts: &[
            "github.com",
            "release-assets.githubusercontent.com",
            "objects.githubusercontent.com",
        ],
    },
    Seed {
        id: "android-platform-36-linux-x86_64",
        kind: LayerKind::AndroidPlatform,
        version: "36",
        url: "https://dl.google.com/android/repository/platform-36_r02.zip",
        sha256: "37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e",
        format: ArchiveFormat::Zip,
        max_bytes: 300 * 1024 * 1024,
        redirect_hosts: &[],
    },
    Seed {
        id: "android-build-tools-35.0.0-linux-x86_64",
        kind: LayerKind::AndroidBuildTools,
        version: ADDITIONAL_BUILD_TOOLS_VERSION,
        url: "https://dl.google.com/android/repository/build-tools_r35_linux.zip",
        sha256: "bd3a4966912eb8b30ed0d00b0cda6b6543b949d5ffe00bea54c04c81e1561d88",
        format: ArchiveFormat::Zip,
        max_bytes: 500 * 1024 * 1024,
        redirect_hosts: &[],
    },
    Seed {
        id: "android-build-tools-36.0.0-linux-x86_64",
        kind: LayerKind::AndroidBuildTools,
        version: BUILD_TOOLS_VERSION,
        url: "https://dl.google.com/android/repository/build-tools_r36_linux.zip",
        sha256: "5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b",
        format: ArchiveFormat::Zip,
        max_bytes: 500 * 1024 * 1024,
        redirect_hosts: &[],
    },
    Seed {
        id: "android-ndk-27.1.12297006-linux-x86_64",
        kind: LayerKind::Ndk,
        version: NDK_VERSION,
        url: "https://dl.google.com/android/repository/android-ndk-r27b-linux.zip",
        sha256: "33e16af1a6bbabe12cad54b2117085c07eab7e4fa67cdd831805f0e94fd826c1",
        format: ArchiveFormat::Zip,
        max_bytes: 2 * 1024 * 1024 * 1024,
        redirect_hosts: &[],
    },
    Seed {
        id: "android-cmake-3.22.1-linux-x86_64",
        kind: LayerKind::Cmake,
        version: CMAKE_VERSION,
        url: "https://dl.google.com/android/repository/cmake-3.22.1-linux.zip",
        sha256: "9196644852a978012caf7a4067ba1898debf6cc204c3341562771e31080d6869",
        format: ArchiveFormat::Zip,
        max_bytes: 500 * 1024 * 1024,
        redirect_hosts: &[],
    },
];

pub fn bootstrap_default(
    store: &ContentStore,
    data_root: &Path,
    options: &BootstrapOptions,
) -> Result<BootstrapReport> {
    bootstrap_with_progress(store, data_root, options, |_| {})
}

pub fn bootstrap_with_progress(
    store: &ContentStore,
    data_root: &Path,
    options: &BootstrapOptions,
    progress: impl Fn(&str),
) -> Result<BootstrapReport> {
    ensure_supported_host()?;
    fs::create_dir_all(data_root)
        .map_err(|error| RnApkError::io("cannot create rn-apk data directory", error))?;
    set_dir_mode(data_root, 0o700)?;
    let bootstrap_lock_path = data_root.join("bootstrap.lock");
    let mut lock_options = OpenOptions::new();
    lock_options.read(true).write(true).create(true).mode(0o600);
    let bootstrap_lock = lock_options
        .open(&bootstrap_lock_path)
        .map_err(|error| RnApkError::io("cannot open bootstrap lock", error))?;
    progress("waiting for exclusive toolchain access");
    FileExt::lock_exclusive(&bootstrap_lock)
        .map_err(|error| RnApkError::io("cannot lock bootstrap state", error))?;

    if options.force {
        store.purge_views()?;
    }

    let catalog_path = data_root.join("catalog.json");
    let trust_path = data_root.join("trust-root.json");

    if !options.force
        && (catalog_path
            .try_exists()
            .map_err(|e| RnApkError::io("cannot check catalog", e))?
            || trust_path
                .try_exists()
                .map_err(|e| RnApkError::io("cannot check trust root", e))?)
        && !(catalog_path.is_file() && trust_path.is_file())
    {
        return Err(bootstrap_error("incomplete bootstrap catalog/trust pair")
            .hint("inspect XDG_DATA_HOME/rn-apk; restore the pair or use a fresh XDG_DATA_HOME"));
    }
    if !options.force && catalog_path.is_file() && trust_path.is_file() {
        progress("checking signed catalog and installed layers");
        let trust: TrustRoot = read_json(&trust_path, "bootstrap trust root")?;
        if trust.root_id != LOCAL_ROOT_ID {
            return Err(RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                "default catalog is controlled by a non-bootstrap trust root",
            )
            .hint("keep the external catalog and pass it explicitly, or use `rn-apk bootstrap --force` only if replacing it is intentional"));
        }
        let signed = verify_existing_catalog(&catalog_path, &trust_path).map_err(|error| {
            error.hint("the default signed catalog failed verification; inspect it, then run `rn-apk bootstrap --force` only if replacing it is intentional")
        })?;
        if bootstrap_objects_complete(store, &signed)? {
            store.write_ref(BOOTSTRAP_REF, &catalog_object_digests(&signed))?;
            return report_from_signed(&signed, catalog_path.clone(), trust_path.clone(), true);
        }
    }

    let downloads = store.downloads_dir().join("bootstrap-p15");
    fs::create_dir_all(&downloads)
        .map_err(|error| RnApkError::io("cannot create bootstrap download directory", error))?;

    let limits = ExtractionLimits::default();
    let mut layers = Vec::new();
    let mut pinned = BTreeSet::new();

    for (index, seed) in SEEDS.iter().enumerate() {
        let status = |phase: &str| {
            progress(&format!(
                "[{}/{}] {}: {phase}",
                index + 1,
                SEEDS.len(),
                seed.id
            ))
        };
        let archive = fetch_seed(seed, &downloads, options.artifact_dir.as_deref(), &status)
            .map_err(|error| error.hint(format!(
                "{}: {} (SHA-256 {}). Retry bootstrap to reuse verified files, or supply the archive via rn-apk bootstrap --artifact-dir DIR",
                seed.id, seed.url, seed.sha256
            )))?;
        status("indexing and installing");
        let source = ArchiveSource {
            url: seed.url.into(),
            sha256: seed.sha256.into(),
            size: fs::metadata(&archive)
                .map_err(|error| RnApkError::io("cannot inspect bootstrap artifact", error))?
                .len(),
            format: seed.format,
            allowed_redirect_hosts: seed
                .redirect_hosts
                .iter()
                .map(|value| (*value).into())
                .collect(),
        };
        let extracted = tempfile::Builder::new()
            .prefix("bootstrap-index-")
            .tempdir_in(store.root().join("work"))
            .map_err(|error| RnApkError::io("cannot create bootstrap indexing directory", error))?;
        extract_verified_shape(&archive, seed.format, extracted.path(), &limits)?;
        let files = inventory_extracted_archive(&archive, seed.format, extracted.path())?;
        let mut layer = manifest_for_seed(seed, source, files, extracted.path())?;
        layer
            .files
            .sort_by(|left, right| left.path.cmp(&right.path));
        let object = store.install_archive(&layer, &archive, &limits)?;
        pinned.insert(object.digest.clone());
        layers.push(layer.clone());

        if matches!(&seed.kind, LayerKind::Node) {
            let npm = npm_layer_from_node(&layer, extracted.path())?;
            let object = store.install_archive(&npm, &archive, &limits)?;
            pinned.insert(object.digest.clone());
            layers.push(npm);
        }
    }

    progress("installing Gradle probe and signing catalog");
    let probe_archive = build_probe_archive(&downloads)?;
    let probe_source = ArchiveSource {
        url: Url::from_file_path(&probe_archive)
            .map_err(|_| bootstrap_error("cannot convert Gradle probe path to file URL"))?
            .to_string(),
        sha256: sha256_file(&probe_archive)?,
        size: fs::metadata(&probe_archive)
            .map_err(|error| RnApkError::io("cannot inspect Gradle probe archive", error))?
            .len(),
        format: ArchiveFormat::Zip,
        allowed_redirect_hosts: Vec::new(),
    };
    let probe_extracted = tempfile::Builder::new()
        .prefix("bootstrap-probe-")
        .tempdir_in(store.root().join("work"))
        .map_err(|error| RnApkError::io("cannot create Gradle probe indexing directory", error))?;
    extract_verified_shape(
        &probe_archive,
        ArchiveFormat::Zip,
        probe_extracted.path(),
        &limits,
    )?;
    let probe_files =
        inventory_extracted_archive(&probe_archive, ArchiveFormat::Zip, probe_extracted.path())?;
    let probe_entry = "gradle-probe/rn-apk-probe.init.gradle".to_string();
    if !probe_files.iter().any(|file| file.path == probe_entry) {
        return Err(bootstrap_error(
            "generated Gradle probe archive has no init script",
        ));
    }
    let probe = LayerManifest {
        id: "gradle-probe-1.0.0-linux-x86_64".into(),
        kind: LayerKind::GradleProbe,
        version: PROBE_VERSION.into(),
        platform: PLATFORM.into(),
        archive: probe_source,
        files: probe_files,
        expose: Vec::new(),
        entrypoints: BTreeMap::from([("init-script".into(), probe_entry)]),
        dependencies: Vec::new(),
        license: None,
        smoke: None,
    };
    let object = store.install_archive(&probe, &probe_archive, &limits)?;
    pinned.insert(object.digest.clone());
    layers.push(probe);

    let previous_sequence = read_existing_sequence(&catalog_path).unwrap_or(0);
    let now = now_unix();
    let sequence = now.max(previous_sequence.saturating_add(1)).max(1);
    let catalog = Catalog {
        schema: "rn-apk.catalog/v1".into(),
        sequence,
        valid_until_unix: now.saturating_add(5 * 365 * 24 * 60 * 60),
        compatibility: vec![CompatibilityProfile {
            id: "react-native-0.86.0-expo-57-linux-x86_64".into(),
            react_native: "0.86.0".into(),
            node: NODE_VERSION.into(),
            jdk: JDK_VERSION.into(),
            package_managers: BTreeMap::from([("npm".into(), NPM_VERSION.into())]),
            default_build_tools: Some(BUILD_TOOLS_VERSION.into()),
            additional_build_tools: vec![ADDITIONAL_BUILD_TOOLS_VERSION.into()],
            default_compile_sdk: Some(COMPILE_SDK),
            default_ndk: Some(NDK_VERSION.into()),
            default_cmake: Some(CMAKE_VERSION.into()),
            gradle_probe: Some(PROBE_VERSION.into()),
            bundletool: None,
        }],
        gradle_wrapper_jars: BTreeMap::from([(
            GRADLE_VERSION.into(),
            vec![GRADLE_WRAPPER_931_SHA256.into()],
        )]),
        host_packs: Vec::new(),
        layers,
    };
    catalog.validate()?;

    let signing_key = load_or_create_signing_key(data_root)?;
    let public_key =
        base64::engine::general_purpose::STANDARD.encode(signing_key.verifying_key().to_bytes());
    let trust = TrustRoot {
        schema: "rn-apk.trust/v2".into(),
        root_id: LOCAL_ROOT_ID.into(),
        sequence: 1,
        minimum_sequence: 1,
        threshold: 1,
        keys: BTreeMap::from([(LOCAL_KEY_ID.into(), public_key)]),
    };
    let signature = signing_key.sign(&catalog_signing_bytes(&catalog)?);
    let signed = SignedCatalog {
        payload: catalog,
        key_id: LOCAL_KEY_ID.into(),
        signature: base64::engine::general_purpose::STANDARD.encode(signature.to_bytes()),
    };
    CatalogVerifier::new(trust.clone())?.verify(&signed, now)?;

    let pinned: Vec<_> = pinned.into_iter().collect();
    store.write_ref(BOOTSTRAP_REF, &pinned)?;
    atomic_private_json(&trust_path, &trust)?;
    atomic_private_json(&catalog_path, &signed)?;

    report_from_signed(&signed, catalog_path, trust_path, false)
}

fn catalog_object_digests(signed: &SignedCatalog) -> Vec<String> {
    signed
        .payload
        .layers
        .iter()
        .map(|layer| layer.archive.sha256.to_ascii_lowercase())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn verify_existing_catalog(catalog_path: &Path, trust_path: &Path) -> Result<SignedCatalog> {
    let signed: SignedCatalog = read_json(catalog_path, "bootstrap catalog")?;
    let trust: TrustRoot = read_json(trust_path, "bootstrap trust root")?;
    CatalogVerifier::new(trust)?.verify(&signed, now_unix())?;
    Ok(signed)
}

fn bootstrap_objects_complete(store: &ContentStore, signed: &SignedCatalog) -> Result<bool> {
    // A verified P14 catalog can have all its objects but lack the P15 toolchain.
    let layers = &signed.payload.layers;
    let probe_digest = hex::encode(Sha256::digest(PROBE_SCRIPT));
    if !signed.payload.compatibility.iter().any(|profile| {
        profile.react_native == "0.86.0"
            && profile.package_managers.get("npm").map(String::as_str) == Some(NPM_VERSION)
    }) || !layers
        .iter()
        .any(|layer| layer.kind == LayerKind::Npm && layer.version == NPM_VERSION)
        || !SEEDS.iter().all(|seed| {
            layers
                .iter()
                .any(|layer| layer.id == seed.id && layer.archive.sha256 == seed.sha256)
        })
        || !layers.iter().any(|layer| {
            layer.kind == LayerKind::GradleProbe
                && layer.files.iter().any(|file| {
                    file.path == "gradle-probe/rn-apk-probe.init.gradle"
                        && file.sha256 == probe_digest
                })
        })
    {
        return Ok(false);
    }
    for layer in &signed.payload.layers {
        match store.installed_for_layer(layer) {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(false),
            Err(error) if matches!(error.id, ErrorId::ObjectCorrupt | ErrorId::DigestMismatch) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn report_from_signed(
    signed: &SignedCatalog,
    catalog: PathBuf,
    trust_root: PathBuf,
    reused: bool,
) -> Result<BootstrapReport> {
    Ok(BootstrapReport {
        schema: "rn-apk.bootstrap-report/v1".into(),
        reused,
        platform: PLATFORM.into(),
        catalog,
        trust_root,
        catalog_sequence: signed.payload.sequence,
        layers: signed
            .payload
            .layers
            .iter()
            .map(|layer| layer.id.clone())
            .collect(),
        package_manager: format!("npm@{NPM_VERSION}"),
        compile_sdk: COMPILE_SDK,
        build_tools: BUILD_TOOLS_VERSION.into(),
        ndk: NDK_VERSION.into(),
        cmake: CMAKE_VERSION.into(),
    })
}

fn manifest_for_seed(
    seed: &Seed,
    archive: ArchiveSource,
    files: Vec<crate::catalog::LayerFile>,
    root: &Path,
) -> Result<LayerManifest> {
    let mut entrypoints = BTreeMap::new();
    let mut expose = Vec::new();
    let mut smoke = None;
    match &seed.kind {
        LayerKind::Node => {
            let package = parent_of_unique(root, "bin/node", 2)?;
            let node = relative_string(root, &package.join("bin/node"))?;
            entrypoints.insert("node".into(), node.clone());
            smoke = Some(SmokeCommand {
                program: node,
                args: vec!["--version".into()],
                expected_stdout_contains: Some(format!("v{NODE_VERSION}")),
            });
        }
        LayerKind::Jdk => {
            let package = parent_of_unique(root, "bin/java", 2)?;
            entrypoints.insert(
                "java".into(),
                relative_string(root, &package.join("bin/java"))?,
            );
            entrypoints.insert(
                "keytool".into(),
                relative_string(root, &package.join("bin/keytool"))?,
            );
        }
        LayerKind::Gradle => {
            let package = parent_of_unique(root, "bin/gradle", 2)?;
            entrypoints.insert(
                "gradle".into(),
                relative_string(root, &package.join("bin/gradle"))?,
            );
        }
        LayerKind::AndroidPlatform => {
            let android_jar = unique_named_file(root, "android.jar", |parent| {
                parent.join("source.properties").is_file()
            })?;
            let package = android_jar
                .parent()
                .ok_or_else(|| bootstrap_error("android.jar has no package root"))?;
            expose.push(ExposePath {
                from: relative_expose_string(root, package)?,
                to: format!("android-sdk/platforms/android-{COMPILE_SDK}"),
            });
        }
        LayerKind::AndroidBuildTools => {
            let aapt2 = unique_named_file(root, "aapt2", |parent| {
                parent.join("zipalign").is_file()
                    && parent.join("apksigner").is_file()
                    && parent.join("source.properties").is_file()
            })?;
            let package = aapt2
                .parent()
                .ok_or_else(|| bootstrap_error("aapt2 has no package root"))?;
            expose.push(ExposePath {
                from: relative_expose_string(root, package)?,
                to: format!("android-sdk/build-tools/{}", seed.version),
            });
        }
        LayerKind::Ndk => {
            let package = package_by_revision(root, NDK_VERSION)?;
            expose.push(ExposePath {
                from: relative_expose_string(root, &package)?,
                to: format!("android-sdk/ndk/{NDK_VERSION}"),
            });
        }
        LayerKind::Cmake => {
            let package = package_by_revision(root, CMAKE_VERSION)?;
            expose.push(ExposePath {
                from: relative_expose_string(root, &package)?,
                to: format!("android-sdk/cmake/{CMAKE_VERSION}"),
            });
            let cmake = package.join("bin/cmake");
            if cmake.is_file() {
                entrypoints.insert("cmake".into(), relative_string(root, &cmake)?);
            }
        }
        _ => {
            return Err(bootstrap_error(format!(
                "unsupported bootstrap seed {}",
                seed.id
            )));
        }
    }
    Ok(LayerManifest {
        id: seed.id.into(),
        kind: seed.kind.clone(),
        version: seed.version.into(),
        platform: PLATFORM.into(),
        archive,
        files,
        expose,
        entrypoints,
        dependencies: Vec::new(),
        license: None,
        smoke,
    })
}

fn npm_layer_from_node(node: &LayerManifest, extracted: &Path) -> Result<LayerManifest> {
    let package = parent_of_unique(extracted, "bin/node", 2)?;
    let cli = package.join("lib/node_modules/npm/bin/npm-cli.js");
    if !cli.is_file() {
        return Err(bootstrap_error("Node archive does not contain npm-cli.js"));
    }
    let npm_package = package.join("lib/node_modules/npm/package.json");
    let npm_metadata: serde_json::Value = serde_json::from_slice(
        &fs::read(&npm_package)
            .map_err(|error| RnApkError::io("cannot read bundled npm package metadata", error))?,
    )
    .map_err(|error| bootstrap_error("bundled npm package metadata is invalid").caused_by(error))?;
    let bundled_version = npm_metadata
        .get("version")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| bootstrap_error("bundled npm package metadata has no version"))?;
    if bundled_version != NPM_VERSION {
        return Err(bootstrap_error(format!(
            "Node {NODE_VERSION} archive bundled npm {bundled_version}, expected {NPM_VERSION}"
        )));
    }
    Ok(LayerManifest {
        id: "npm-10.9.8-linux-x86_64".into(),
        kind: LayerKind::Npm,
        version: NPM_VERSION.into(),
        platform: PLATFORM.into(),
        archive: node.archive.clone(),
        files: node.files.clone(),
        expose: Vec::new(),
        entrypoints: BTreeMap::from([
            ("npm".into(), relative_string(extracted, &cli)?),
            ("cli".into(), relative_string(extracted, &cli)?),
        ]),
        dependencies: vec![node.id.clone()],
        license: None,
        smoke: None,
    })
}

fn check_redirect(seed: &Seed, from: &Url, next: &Url, hops: usize) -> Result<()> {
    let host = next.host_str().unwrap_or_default();
    let origin = Url::parse(seed.url).map_err(|_| bootstrap_error("invalid seed URL"))?;
    if hops >= 5
        || next.scheme() != "https"
        || next.port().is_some()
        || !next.username().is_empty()
        || next.password().is_some()
        || !(Some(host) == origin.host_str() || seed.redirect_hosts.contains(&host))
    {
        return Err(bootstrap_download_error(
            if hops >= 5 {
                "bootstrap redirect limit exceeded"
            } else {
                "bootstrap redirect denied"
            },
            format!(
                "{}: {} -> {host}",
                seed.id,
                from.host_str().unwrap_or_default()
            ),
        ));
    }
    Ok(())
}

fn bootstrap_client() -> Result<reqwest::blocking::Client> {
    use rn_apk_core::process::{explicit_file, parse_proxy_url};
    let mut builder = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(60 * 60))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    if let Some(raw) = std::env::var_os("RN_APK_HTTPS_PROXY") {
        let proxy_url = parse_proxy_url("RN_APK_HTTPS_PROXY", raw.to_str().unwrap_or_default())?;
        if !proxy_url.username().is_empty() || proxy_url.password().is_some() {
            return Err(bootstrap_error(
                "RN_APK_HTTPS_PROXY must not include credentials",
            ));
        }
        let bypass = std::env::var("RN_APK_NO_PROXY")
            .ok()
            .and_then(|s| reqwest::NoProxy::from_string(&s));
        let proxy = reqwest::Proxy::https(proxy_url)
            .map_err(|_| bootstrap_error("invalid RN_APK_HTTPS_PROXY"))?;
        builder = builder.proxy(proxy.no_proxy(bypass));
    }
    if let Some(path) = explicit_file("RN_APK_CA_FILE")? {
        let pem = fs::read(path).map_err(|e| RnApkError::io("cannot read RN_APK_CA_FILE", e))?;
        let certs = reqwest::Certificate::from_pem_bundle(&pem)
            .map_err(|_| bootstrap_error("invalid RN_APK_CA_FILE"))?;
        if certs.is_empty() {
            return Err(bootstrap_error(
                "RN_APK_CA_FILE contains no PEM certificates",
            ));
        }
        for cert in certs {
            builder = builder.add_root_certificate(cert);
        }
    }
    builder.build().map_err(|e| {
        bootstrap_download_error("cannot initialize bootstrap HTTPS client", e.without_url())
    })
}

fn fetch_seed(
    seed: &Seed,
    downloads: &Path,
    artifact_dir: Option<&Path>,
    status: &dyn Fn(&str),
) -> Result<PathBuf> {
    let destination = downloads.join(format!("{}.archive", seed.sha256));
    if destination.is_file() {
        let metadata = fs::metadata(&destination)
            .map_err(|error| RnApkError::io("cannot inspect cached bootstrap artifact", error))?;
        if metadata.len() <= seed.max_bytes && sha256_file(&destination)? == seed.sha256 {
            status("verified cache hit");
            return Ok(destination);
        }
        fs::remove_file(&destination)
            .map_err(|error| RnApkError::io("cannot remove corrupt bootstrap artifact", error))?;
    }
    if let Some(artifact_dir) = artifact_dir
        && let Some(imported) = import_seed_from_directory(seed, artifact_dir, &destination)?
    {
        status("verified local archive");
        return Ok(imported);
    }
    status("downloading");
    let initial = Url::parse(seed.url).map_err(|error| {
        bootstrap_error(format!("invalid bootstrap URL for {}", seed.id)).caused_by(error)
    })?;
    if initial.scheme() != "https" || !initial.username().is_empty() || initial.password().is_some()
    {
        return Err(bootstrap_error(format!(
            "bootstrap URL for {} must be credential-free HTTPS",
            seed.id
        )));
    }
    let client = bootstrap_client()?;
    let mut url = initial;
    let mut hops = 0;
    let mut response = loop {
        let response = client
            .get(url.clone())
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|error| {
                let reason = if error.is_timeout() {
                    "timeout"
                } else if error.is_connect() {
                    "connection or TLS failure"
                } else {
                    "request failed"
                };
                bootstrap_download_error(
                    format!(
                        "{}: {reason} at {}",
                        seed.id,
                        url.host_str().unwrap_or_default()
                    ),
                    error.without_url(),
                )
                .hint("for an explicit proxy or private CA set RN_APK_HTTPS_PROXY / RN_APK_CA_FILE")
            })?;
        if response.status().is_success() {
            break response;
        }
        let status_code = response.status();
        if !matches!(status_code.as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Err(bootstrap_download_error(
                format!("{}: HTTP {status_code}", seed.id),
                url.host_str().unwrap_or_default(),
            ));
        }
        let next = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| url.join(value).ok())
            .ok_or_else(|| {
                bootstrap_download_error("missing or invalid redirect Location", seed.id)
            })?;
        check_redirect(seed, &url, &next, hops)?;
        hops += 1;
        status(&format!(
            "redirect {} -> {}",
            url.host_str().unwrap_or_default(),
            next.host_str().unwrap_or_default()
        ));
        url = next;
    };
    if response
        .content_length()
        .is_some_and(|length| length > seed.max_bytes)
    {
        return Err(RnApkError::new(
            ErrorId::DownloadTooLarge,
            ErrorCategory::Toolchain,
            format!(
                "bootstrap artifact {} exceeds its {} byte ceiling",
                seed.id, seed.max_bytes
            ),
        ));
    }
    let mut temporary = tempfile::Builder::new()
        .prefix(".bootstrap-partial-")
        .tempfile_in(downloads)
        .map_err(|error| RnApkError::io("cannot create bootstrap partial download", error))?;
    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = response.read(&mut buffer).map_err(|error| {
            bootstrap_download_error("bootstrap artifact transfer failed", error.kind())
        })?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > seed.max_bytes {
            return Err(RnApkError::new(
                ErrorId::DownloadTooLarge,
                ErrorCategory::Toolchain,
                format!("bootstrap artifact {} exceeded its byte ceiling", seed.id),
            ));
        }
        hasher.update(&buffer[..read]);
        temporary
            .write_all(&buffer[..read])
            .map_err(|error| RnApkError::io("cannot write bootstrap partial download", error))?;
    }
    let actual = hex::encode(hasher.finalize());
    if actual != seed.sha256 {
        return Err(RnApkError::new(
            ErrorId::DigestMismatch,
            ErrorCategory::Toolchain,
            format!("bootstrap SHA-256 mismatch for {}", seed.id),
        ));
    }
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync bootstrap artifact", error))?;
    temporary
        .persist(&destination)
        .map_err(|error| RnApkError::io("cannot publish bootstrap artifact", error.error))?;
    sync_dir(downloads)?;
    Ok(destination)
}

fn import_seed_from_directory(
    seed: &Seed,
    artifact_dir: &Path,
    destination: &Path,
) -> Result<Option<PathBuf>> {
    let metadata = fs::metadata(artifact_dir).map_err(|error| {
        RnApkError::io(
            format!(
                "cannot inspect bootstrap artifact directory {}",
                artifact_dir.display()
            ),
            error,
        )
    })?;
    if !metadata.is_dir() {
        return Err(bootstrap_error(format!(
            "bootstrap artifact path is not a directory: {}",
            artifact_dir.display()
        )));
    }

    let url = Url::parse(seed.url).map_err(|error| {
        bootstrap_error(format!("invalid bootstrap URL for {}", seed.id)).caused_by(error)
    })?;
    let upstream_name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| bootstrap_error(format!("bootstrap URL for {} has no filename", seed.id)))?;
    let candidates = [
        artifact_dir.join(format!("{}.archive", seed.sha256)),
        artifact_dir.join(upstream_name),
        artifact_dir.join(format!("{}.archive", seed.id)),
    ];

    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        let metadata = fs::metadata(&candidate).map_err(|error| {
            RnApkError::io("cannot inspect bootstrap artifact candidate", error)
        })?;
        if metadata.len() > seed.max_bytes {
            return Err(RnApkError::new(
                ErrorId::DownloadTooLarge,
                ErrorCategory::Toolchain,
                format!(
                    "bootstrap artifact {} from {} exceeds its {} byte ceiling",
                    seed.id,
                    candidate.display(),
                    seed.max_bytes
                ),
            ));
        }
        let digest = sha256_file(&candidate)?;
        if digest != seed.sha256 {
            return Err(RnApkError::new(
                ErrorId::DigestMismatch,
                ErrorCategory::Toolchain,
                format!(
                    "bootstrap artifact {} has SHA-256 {}, expected {}",
                    candidate.display(),
                    digest,
                    seed.sha256
                ),
            ));
        }
        fs::copy(&candidate, destination).map_err(|error| {
            RnApkError::io(
                format!(
                    "cannot import bootstrap artifact {} into cache",
                    candidate.display()
                ),
                error,
            )
        })?;
        sync_dir(
            destination
                .parent()
                .ok_or_else(|| bootstrap_error("bootstrap cache path has no parent"))?,
        )?;
        return Ok(Some(destination.to_path_buf()));
    }
    Ok(None)
}

fn build_probe_archive(downloads: &Path) -> Result<PathBuf> {
    let path = downloads.join("gradle-probe-1.0.0.zip");
    let expected_script = hex::encode(Sha256::digest(PROBE_SCRIPT));
    if path.is_file() {
        let temporary = tempfile::tempdir_in(downloads).map_err(|error| {
            RnApkError::io("cannot create Gradle probe verification directory", error)
        })?;
        if extract_verified_shape(
            &path,
            ArchiveFormat::Zip,
            temporary.path(),
            &ExtractionLimits::default(),
        )
        .is_ok()
            && sha256_file(
                &temporary
                    .path()
                    .join("gradle-probe/rn-apk-probe.init.gradle"),
            )
            .ok()
            .as_deref()
                == Some(expected_script.as_str())
        {
            return Ok(path);
        }
        fs::remove_file(&path)
            .map_err(|error| RnApkError::io("cannot replace stale Gradle probe archive", error))?;
    }
    let temporary = tempfile::NamedTempFile::new_in(downloads)
        .map_err(|error| RnApkError::io("cannot create Gradle probe archive", error))?;
    {
        let writer = temporary
            .reopen()
            .map_err(|error| RnApkError::io("cannot reopen Gradle probe archive", error))?;
        let mut zip = zip::ZipWriter::new(writer);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o644);
        zip.start_file("gradle-probe/rn-apk-probe.init.gradle", options)
            .map_err(|error| {
                bootstrap_error("cannot create Gradle probe zip entry").caused_by(error)
            })?;
        zip.write_all(PROBE_SCRIPT)
            .map_err(|error| RnApkError::io("cannot write Gradle probe script", error))?;
        let writer = zip.finish().map_err(|error| {
            bootstrap_error("cannot finish Gradle probe archive").caused_by(error)
        })?;
        writer
            .sync_all()
            .map_err(|error| RnApkError::io("cannot sync Gradle probe archive", error))?;
    }
    temporary
        .persist(&path)
        .map_err(|error| RnApkError::io("cannot publish Gradle probe archive", error.error))?;
    sync_dir(downloads)?;
    Ok(path)
}

fn load_or_create_signing_key(data_root: &Path) -> Result<SigningKey> {
    let directory = data_root.join("bootstrap");
    fs::create_dir_all(&directory)
        .map_err(|error| RnApkError::io("cannot create bootstrap key directory", error))?;
    set_dir_mode(&directory, 0o700)?;
    let path = directory.join("catalog-signing.key");
    if path.is_file() {
        let bytes = fs::read(&path)
            .map_err(|error| RnApkError::io("cannot read bootstrap signing key", error))?;
        let key: [u8; 32] = bytes.try_into().map_err(|_| {
            RnApkError::new(
                ErrorId::CatalogInvalid,
                ErrorCategory::Toolchain,
                "bootstrap signing key has an invalid length",
            )
        })?;
        return Ok(SigningKey::from_bytes(&key));
    }
    let mut key = [0_u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut key))
        .map_err(|error| {
            RnApkError::io("cannot obtain kernel randomness for bootstrap trust", error)
        })?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut file = options
        .open(&path)
        .map_err(|error| RnApkError::io("cannot create bootstrap signing key", error))?;
    file.write_all(&key)
        .and_then(|_| file.sync_all())
        .map_err(|error| RnApkError::io("cannot persist bootstrap signing key", error))?;
    sync_dir(&directory)?;
    Ok(SigningKey::from_bytes(&key))
}

fn parent_of_unique(root: &Path, suffix: &str, parents: usize) -> Result<PathBuf> {
    let needle = Path::new(suffix);
    let mut matches = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry
            .map_err(|error| bootstrap_error("cannot index bootstrap archive").caused_by(error))?;
        if entry.file_type().is_file() || entry.file_type().is_symlink() {
            let relative = entry.path().strip_prefix(root).unwrap_or(entry.path());
            if relative.ends_with(needle) {
                matches.push(entry.path().to_path_buf());
            }
        }
    }
    if matches.len() != 1 {
        return Err(bootstrap_error(format!(
            "expected one {suffix}, found {}",
            matches.len()
        )));
    }
    let mut path = matches.remove(0);
    for _ in 0..parents {
        path = path
            .parent()
            .ok_or_else(|| bootstrap_error(format!("{suffix} has no package root")))?
            .to_path_buf();
    }
    Ok(path)
}

fn unique_named_file(
    root: &Path,
    name: &str,
    parent_matches: impl Fn(&Path) -> bool,
) -> Result<PathBuf> {
    let mut matches = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry
            .map_err(|error| bootstrap_error("cannot index bootstrap archive").caused_by(error))?;
        if entry.file_type().is_file()
            && entry.file_name().to_str() == Some(name)
            && entry.path().parent().is_some_and(&parent_matches)
        {
            matches.push(entry.path().to_path_buf());
        }
    }
    if matches.len() != 1 {
        return Err(bootstrap_error(format!(
            "expected one {name}, found {}",
            matches.len()
        )));
    }
    Ok(matches.remove(0))
}

fn package_by_revision(root: &Path, revision: &str) -> Result<PathBuf> {
    let mut matches = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry
            .map_err(|error| bootstrap_error("cannot index bootstrap archive").caused_by(error))?;
        if entry.file_type().is_file() && entry.file_name().to_str() == Some("source.properties") {
            let text = fs::read_to_string(entry.path()).unwrap_or_default();
            if text.lines().any(|line| {
                let mut parts = line.splitn(2, '=');
                parts.next().is_some_and(|key| key.trim() == "Pkg.Revision")
                    && parts.next().is_some_and(|value| value.trim() == revision)
            }) && let Some(parent) = entry.path().parent()
            {
                matches.push(parent.to_path_buf());
            }
        }
    }
    if matches.len() != 1 {
        return Err(bootstrap_error(format!(
            "expected one Android package revision {revision}, found {}",
            matches.len()
        )));
    }
    Ok(matches.remove(0))
}

fn relative_string(root: &Path, path: &Path) -> Result<String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| bootstrap_error("bootstrap path escaped extraction root"))?;
    relative
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| bootstrap_error("bootstrap path is not UTF-8"))
}

fn relative_expose_string(root: &Path, path: &Path) -> Result<String> {
    let relative = relative_string(root, path)?;
    Ok(if relative.is_empty() {
        ".".into()
    } else {
        relative
    })
}

fn read_existing_sequence(path: &Path) -> Option<u64> {
    let bytes = fs::read(path).ok()?;
    let signed: SignedCatalog = serde_json::from_slice(&bytes).ok()?;
    Some(signed.payload.sequence)
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path, label: &str) -> Result<T> {
    serde_json::from_slice(
        &fs::read(path).map_err(|error| RnApkError::io(format!("cannot read {label}"), error))?,
    )
    .map_err(|error| bootstrap_error(format!("{label} JSON is invalid")).caused_by(error))
}

fn atomic_private_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| bootstrap_error("bootstrap output has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create bootstrap output directory", error))?;
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize bootstrap state",
        )
        .caused_by(error)
    })?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create bootstrap state temp file", error))?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| RnApkError::io("cannot secure bootstrap state temp file", error))?;
    temporary
        .write_all(&bytes)
        .and_then(|_| temporary.as_file().sync_all())
        .map_err(|error| RnApkError::io("cannot persist bootstrap state", error))?;
    temporary
        .persist(path)
        .map_err(|error| RnApkError::io("cannot publish bootstrap state", error.error))?;
    sync_dir(parent)
}

fn set_dir_mode(path: &Path, mode: u32) -> Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| RnApkError::io("cannot secure bootstrap directory", error))
}

fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|error| RnApkError::io("cannot sync bootstrap directory", error))
}

fn ensure_supported_host() -> Result<()> {
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != "x86_64" {
        return Err(RnApkError::new(
            ErrorId::FeatureNotImplemented,
            ErrorCategory::Host,
            format!(
                "P14 bootstrap currently supports linux-x86_64 only; host is {}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        ));
    }
    Ok(())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn bootstrap_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(ErrorId::CatalogInvalid, ErrorCategory::Toolchain, summary)
}

fn bootstrap_download_error(
    summary: impl Into<String>,
    error: impl std::fmt::Display,
) -> RnApkError {
    RnApkError::new(ErrorId::DownloadFailed, ErrorCategory::Toolchain, summary).caused_by(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradle_release_redirects_are_scoped_and_do_not_leak_queries() {
        let gradle = SEEDS
            .iter()
            .find(|seed| seed.kind == LayerKind::Gradle)
            .unwrap();
        let start = Url::parse(gradle.url).unwrap();
        let github=Url::parse("https://github.com/gradle/gradle-distributions/releases/download/v9.3.1/gradle-9.3.1-bin.zip").unwrap();
        let asset = Url::parse("https://release-assets.githubusercontent.com/download?sig=private")
            .unwrap();
        check_redirect(gradle, &start, &github, 0).unwrap();
        check_redirect(gradle, &github, &asset, 1).unwrap();
        assert!(check_redirect(gradle, &github, &asset, 5).is_err());
        assert!(check_redirect(&SEEDS[0], &start, &github, 0).is_err());
        for raw in [
            "https://github.com.example.org/x?sig=private",
            "http://github.com/",
            "https://private@github.com/",
            "https://github.com:8443/",
        ] {
            let error = check_redirect(gradle, &asset, &Url::parse(raw).unwrap(), 1).unwrap_err();
            assert!(!format!("{error:?}").contains("private"));
        }
    }

    #[test]
    fn pinned_seed_digests_are_sha256() {
        assert!(SEEDS.iter().all(|seed| seed.sha256.len() == 64
            && seed.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())));
    }

    #[test]
    fn seed_coordinates_are_unique() {
        let mut seen = BTreeSet::new();
        for seed in SEEDS {
            assert!(seen.insert((&seed.kind, seed.version, PLATFORM)));
        }
    }

    #[test]
    fn root_package_exposure_uses_dot_sentinel() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            relative_expose_string(root.path(), root.path()).unwrap(),
            "."
        );
    }

    #[test]
    fn local_bootstrap_artifact_is_imported_only_after_digest_match() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let payload = source.path().join("fixture.zip");
        fs::write(&payload, b"verified bootstrap fixture").unwrap();
        let digest = sha256_file(&payload).unwrap();
        let digest: &'static str = Box::leak(digest.into_boxed_str());
        let seed = Seed {
            id: "fixture-linux-x86_64",
            kind: LayerKind::Gradle,
            version: "1.0.0",
            url: "https://example.invalid/fixture.zip",
            sha256: digest,
            format: ArchiveFormat::Zip,
            max_bytes: 1024,
            redirect_hosts: &[],
        };
        let destination = cache.path().join("payload.archive");
        let imported = import_seed_from_directory(&seed, source.path(), &destination)
            .unwrap()
            .unwrap();
        assert_eq!(imported, destination);
        assert_eq!(fs::read(imported).unwrap(), b"verified bootstrap fixture");
    }

    #[test]
    fn local_bootstrap_artifact_with_wrong_digest_is_rejected() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        fs::write(source.path().join("fixture.zip"), b"tampered").unwrap();
        let seed = Seed {
            id: "fixture-linux-x86_64",
            kind: LayerKind::Gradle,
            version: "1.0.0",
            url: "https://example.invalid/fixture.zip",
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            format: ArchiveFormat::Zip,
            max_bytes: 1024,
            redirect_hosts: &[],
        };
        let destination = cache.path().join("payload.archive");
        let error = import_seed_from_directory(&seed, source.path(), &destination).unwrap_err();
        assert_eq!(error.id, ErrorId::DigestMismatch);
        assert!(!destination.exists());
    }

    #[test]
    fn gradle_probe_is_embedded() {
        assert!(
            std::str::from_utf8(PROBE_SCRIPT)
                .unwrap()
                .contains("rnApkWriteModel")
        );
    }
}
