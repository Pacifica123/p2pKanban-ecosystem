use crate::model::{
    Diagnostic, DiagnosticSeverity, Fact, GradleWrapperFacts, NativeMarkers, PackageManagerFacts,
    PackageManagerKind, ProjectFacts,
};
use regex::Regex;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_store::archive::sha256_file;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub struct ProjectAnalyzer {
    requested_root: PathBuf,
    android_root: PathBuf,
    workspace_root: Option<PathBuf>,
}

impl ProjectAnalyzer {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            requested_root: root.as_ref().to_path_buf(),
            android_root: PathBuf::from("android"),
            workspace_root: None,
        }
    }

    pub fn android_root(mut self, path: impl AsRef<Path>) -> Self {
        self.android_root = path.as_ref().to_path_buf();
        self
    }

    pub fn workspace_root(mut self, path: impl AsRef<Path>) -> Self {
        self.workspace_root = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn analyze(&self) -> Result<ProjectFacts> {
        let root = self.requested_root.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::ProjectRootInvalid,
                ErrorCategory::Project,
                format!(
                    "cannot resolve project root {}",
                    self.requested_root.display()
                ),
            )
            .caused_by(error)
        })?;
        if !root.is_dir() {
            return Err(RnApkError::new(
                ErrorId::ProjectRootInvalid,
                ErrorCategory::Project,
                "project root is not a directory",
            ));
        }
        let package_path = root.join("package.json");
        let package_source = fs::read(&package_path).map_err(|error| {
            RnApkError::new(
                ErrorId::PackageJsonInvalid,
                ErrorCategory::Project,
                format!("project has no readable {}", package_path.display()),
            )
            .caused_by(error)
        })?;
        let package: Value = serde_json::from_slice(&package_source).map_err(|error| {
            RnApkError::new(
                ErrorId::PackageJsonInvalid,
                ErrorCategory::Project,
                "package.json is not valid JSON",
            )
            .caused_by(error)
        })?;
        let name = package
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("app")
            .to_string();
        let android_root = if self.android_root.is_absolute() {
            self.android_root.clone()
        } else {
            let project_relative = root.join(&self.android_root);
            if project_relative.exists() {
                project_relative
            } else if let Some(workspace) = &self.workspace_root {
                workspace.join(&self.android_root)
            } else {
                project_relative
            }
        };
        let android_root = android_root.canonicalize().map_err(|error| {
            RnApkError::new(
                ErrorId::ProjectRootInvalid,
                ErrorCategory::Project,
                format!("cannot resolve Android root {}", android_root.display()),
            )
            .caused_by(error)
        })?;
        if !android_root.join("gradlew").exists() && !android_root.join("app").exists() {
            return Err(RnApkError::new(
                ErrorId::ProjectRootInvalid,
                ErrorCategory::Project,
                "bare React Native project must contain a materialized android/ tree",
            ));
        }

        let package_manager = analyze_package_manager(&root, &package)?;
        let workspace_root = if let Some(workspace) = &self.workspace_root {
            workspace.canonicalize().map_err(|error| {
                RnApkError::new(
                    ErrorId::ProjectRootInvalid,
                    ErrorCategory::Project,
                    format!("cannot resolve workspace root {}", workspace.display()),
                )
                .caused_by(error)
            })?
        } else {
            package_manager
                .value
                .as_ref()
                .and_then(|manager| manager.lockfile.parent())
                .filter(|candidate| root.starts_with(candidate))
                .unwrap_or(&root)
                .to_path_buf()
        };
        if !root.starts_with(&workspace_root) || !android_root.starts_with(&workspace_root) {
            return Err(RnApkError::new(
                ErrorId::ProjectRootInvalid,
                ErrorCategory::Project,
                "project and Android roots must remain inside the declared workspace root",
            ));
        }
        let react_native = analyze_react_native(&package, package_manager.value.as_ref())?;
        let node_constraint = package
            .pointer("/engines/node")
            .and_then(Value::as_str)
            .map(|value| {
                Fact::exact(
                    value.to_string(),
                    "package.json engines.node",
                    package_path.clone(),
                )
            })
            .unwrap_or_else(|| Fact::unknown("package.json does not declare engines.node"));
        let wrapper_path = android_root.join("gradle/wrapper/gradle-wrapper.properties");
        let gradle_wrapper = analyze_gradle_wrapper(&wrapper_path)?;

        let script_paths = gradle_script_paths(&android_root);
        let scripts = read_script_set(&script_paths)?;
        let android_gradle_plugin = string_fact_from_patterns(
            &scripts,
            &[
                r#"com\.android\.tools\.build:gradle:([0-9][0-9A-Za-z.+_-]*)"#,
                r#"com\.android\.application[\"']?\s+version\s+[\"']([0-9][0-9A-Za-z.+_-]*)"#,
            ],
            "Android Gradle Plugin declaration",
        );
        let compile_sdk = u32_fact_from_patterns(
            &scripts,
            &[r#"compileSdk(?:Version)?\s*(?:=|\s)\s*([0-9]+)"#],
            "compileSdk declaration",
        );
        let min_sdk = u32_fact_from_patterns(
            &scripts,
            &[r#"minSdk(?:Version)?\s*(?:=|\s)\s*([0-9]+)"#],
            "minSdk declaration",
        );
        let target_sdk = u32_fact_from_patterns(
            &scripts,
            &[r#"targetSdk(?:Version)?\s*(?:=|\s)\s*([0-9]+)"#],
            "targetSdk declaration",
        );
        let build_tools = string_fact_from_patterns(
            &scripts,
            &[r#"buildToolsVersion\s*(?:=|\s)\s*[\"']([^\"']+)[\"']"#],
            "buildToolsVersion declaration",
        );
        let ndk = string_fact_from_patterns(
            &scripts,
            &[r#"ndkVersion\s*(?:=|\s)\s*[\"']([^\"']+)[\"']"#],
            "ndkVersion declaration",
        );
        let cmake = string_fact_from_patterns(
            &scripts,
            &[r#"cmake\s*\{[^}]*version\s*(?:=|\s)\s*[\"']([^\"']+)[\"']"#],
            "CMake version declaration",
        );
        let gradle_properties = android_root.join("gradle.properties");
        let properties_source = fs::read_to_string(&gradle_properties).unwrap_or_default();
        let hermes_enabled = boolean_property_fact(
            &gradle_properties,
            &properties_source,
            &["hermesEnabled", "enableHermes"],
        );
        let native = analyze_native_markers(&android_root, &properties_source)?;
        let opaque_inputs = [
            root.join("metro.config.js"),
            root.join("metro.config.cjs"),
            root.join("metro.config.mjs"),
            root.join("react-native.config.js"),
            root.join(".npmrc"),
            root.join(".yarnrc"),
            root.join(".yarnrc.yml"),
            root.join(".pnpmfile.cjs"),
            workspace_root.join("package.json"),
            workspace_root.join(".npmrc"),
            workspace_root.join(".yarnrc"),
            workspace_root.join(".yarnrc.yml"),
            workspace_root.join("pnpm-workspace.yaml"),
        ]
        .into_iter()
        .filter(|path| path.is_file())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();

        let mut relevant = BTreeSet::new();
        relevant.insert(package_path.clone());
        if let Some(manager) = &package_manager.value {
            relevant.insert(manager.lockfile.clone());
        }
        relevant.insert(wrapper_path.clone());
        if let Some(wrapper) = &gradle_wrapper.value
            && wrapper.wrapper_jar.is_file()
        {
            relevant.insert(wrapper.wrapper_jar.clone());
        }
        relevant.extend(script_paths.into_iter().filter(|path| path.is_file()));
        relevant.extend(opaque_inputs.iter().cloned());
        for candidate in [
            android_root.join("gradle.properties"),
            android_root.join("app/src/main/AndroidManifest.xml"),
            root.join("rn-apk.toml"),
        ] {
            if candidate.is_file() {
                relevant.insert(candidate);
            }
        }
        let source_digest = digest_relevant_files(&workspace_root, &relevant)?;
        let mut diagnostics = Vec::new();
        if react_native.value.is_none() {
            diagnostics.push(Diagnostic {
                id: "RN_VERSION_UNKNOWN".into(),
                severity: DiagnosticSeverity::Error,
                message: react_native.reason.clone(),
            });
        }
        if gradle_wrapper
            .value
            .as_ref()
            .is_some_and(|wrapper| wrapper.distribution_sha256.is_none())
        {
            diagnostics.push(Diagnostic {
                id: "GRADLE_DISTRIBUTION_HASH_UNKNOWN".into(),
                severity: DiagnosticSeverity::Warning,
                message: "Gradle Wrapper does not declare distributionSha256Sum; a signed checksum catalog is required".into(),
            });
        }
        if gradle_wrapper
            .value
            .as_ref()
            .is_some_and(|wrapper| wrapper.wrapper_jar_sha256.is_none())
        {
            diagnostics.push(Diagnostic {
                id: "GRADLE_WRAPPER_JAR_MISSING".into(),
                severity: DiagnosticSeverity::Error,
                message: "gradle-wrapper.jar is missing and cannot be authenticated".into(),
            });
        }

        Ok(ProjectFacts {
            schema: "rn-apk.project-facts/v1".into(),
            project_root: root,
            workspace_root,
            android_root,
            name,
            source_digest,
            package_manager,
            react_native,
            node_constraint,
            gradle_wrapper,
            android_gradle_plugin,
            compile_sdk,
            min_sdk,
            target_sdk,
            build_tools,
            ndk,
            cmake,
            hermes_enabled,
            native,
            opaque_inputs,
            diagnostics,
        })
    }
}

fn analyze_package_manager(root: &Path, package: &Value) -> Result<Fact<PackageManagerFacts>> {
    let declared = package
        .get("packageManager")
        .and_then(Value::as_str)
        .map(parse_package_manager_declaration)
        .transpose()?;
    let mut directory = Some(root);
    let mut found = None;
    while let Some(candidate) = directory {
        let locks: Vec<_> = [
            (PackageManagerKind::Npm, "package-lock.json"),
            (PackageManagerKind::Pnpm, "pnpm-lock.yaml"),
            (PackageManagerKind::Yarn, "yarn.lock"),
        ]
        .into_iter()
        .filter_map(|(kind, name)| {
            let path = candidate.join(name);
            path.is_file().then_some((kind, path))
        })
        .collect();
        if locks.len() > 1 {
            return Err(RnApkError::new(
                ErrorId::LockfileConflict,
                ErrorCategory::Project,
                format!("multiple active lockfiles found in {}", candidate.display()),
            ));
        }
        if let Some(lock) = locks.into_iter().next() {
            found = Some(lock);
            break;
        }
        if candidate.join(".git").exists() {
            break;
        }
        directory = candidate.parent();
    }
    let Some((kind, lockfile)) = found else {
        return Ok(Fact::unknown(
            "no package-lock.json, pnpm-lock.yaml, or yarn.lock was found",
        ));
    };
    if let Some((declared_kind, _)) = &declared
        && *declared_kind != kind
    {
        return Err(RnApkError::new(
            ErrorId::LockfileConflict,
            ErrorCategory::Project,
            "packageManager disagrees with the active lockfile",
        ));
    }
    let version = declared.map(|(_, version)| version);
    let digest = sha256_file(&lockfile)?;
    Ok(Fact::exact(
        PackageManagerFacts {
            kind,
            version,
            lockfile: lockfile.clone(),
            lock_sha256: digest,
            reason: format!("active {} lockfile", manager_name(kind)),
        },
        format!(
            "{} determines immutable dependency resolution",
            lockfile.display()
        ),
        lockfile,
    ))
}

fn parse_package_manager_declaration(value: &str) -> Result<(PackageManagerKind, String)> {
    let (name, version) = value.rsplit_once('@').ok_or_else(|| {
        RnApkError::new(
            ErrorId::PackageJsonInvalid,
            ErrorCategory::Project,
            "packageManager must contain an exact name@version",
        )
    })?;
    if version.is_empty()
        || version.eq_ignore_ascii_case("latest")
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'_' | b'-'))
    {
        return Err(RnApkError::new(
            ErrorId::PackageJsonInvalid,
            ErrorCategory::Project,
            "packageManager version must be exact",
        ));
    }
    let kind = match name {
        "npm" => PackageManagerKind::Npm,
        "pnpm" => PackageManagerKind::Pnpm,
        "yarn" => PackageManagerKind::Yarn,
        _ => {
            return Err(RnApkError::new(
                ErrorId::PackageJsonInvalid,
                ErrorCategory::Project,
                format!("unsupported package manager {name}"),
            ));
        }
    };
    Ok((kind, version.to_string()))
}

fn analyze_react_native(
    package: &Value,
    package_manager: Option<&PackageManagerFacts>,
) -> Result<Fact<String>> {
    let Some(manager) = package_manager else {
        return Ok(Fact::unknown(
            "React Native version requires an active lockfile",
        ));
    };
    let source = fs::read_to_string(&manager.lockfile).map_err(|error| {
        RnApkError::new(
            ErrorId::LockfileInvalid,
            ErrorCategory::Project,
            format!(
                "cannot read lockfile {} as UTF-8",
                manager.lockfile.display()
            ),
        )
        .caused_by(error)
    })?;
    if manager.kind == PackageManagerKind::Npm {
        serde_json::from_str::<Value>(&source).map_err(|error| {
            RnApkError::new(
                ErrorId::LockfileInvalid,
                ErrorCategory::Project,
                "package-lock.json is not valid JSON",
            )
            .caused_by(error)
        })?;
    }
    let version = match manager.kind {
        PackageManagerKind::Npm => npm_locked_version(&source),
        PackageManagerKind::Pnpm => pnpm_locked_version(&source),
        PackageManagerKind::Yarn => yarn_locked_version(&source),
    };
    if let Some(version) = version {
        return Ok(Fact::exact(
            version,
            "exact react-native resolution from the active lockfile",
            manager.lockfile.clone(),
        ));
    }
    let declared = package
        .pointer("/dependencies/react-native")
        .or_else(|| package.pointer("/devDependencies/react-native"))
        .and_then(Value::as_str);
    Ok(Fact::unknown(format!(
        "could not extract exact react-native version from {}; package.json declares {}",
        manager.lockfile.display(),
        declared.unwrap_or("nothing")
    )))
}

fn npm_locked_version(source: &str) -> Option<String> {
    let value: Value = serde_json::from_str(source).ok()?;
    value
        .pointer("/packages/node_modules~1react-native/version")
        .or_else(|| value.pointer("/dependencies/react-native/version"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn pnpm_locked_version(source: &str) -> Option<String> {
    let direct = Regex::new(
        r#"(?m)^\s{2,}react-native:\s*\n(?:\s{4,}[^\n]*\n){0,4}?\s{4,}version:\s*['"]?([^\s'"(]+)"#,
    )
    .ok()?;
    direct
        .captures(source)
        .and_then(|capture| capture.get(1))
        .map(|value| value.as_str().to_string())
        .or_else(|| {
            Regex::new(r"(?m)^\s{2,}/?react-native@([0-9][^:\s(]*)(?:\([^)]*\))?:")
                .ok()?
                .captures(source)
                .and_then(|capture| capture.get(1))
                .map(|value| value.as_str().to_string())
        })
}

fn yarn_locked_version(source: &str) -> Option<String> {
    Regex::new(
        r#"(?ms)^\"?react-native@[^\n]+:\s*\n(?:\s+[^\n]*\n){0,8}?\s+version[: ]+\"?([0-9][^\"\s]+)"#,
    )
    .ok()?
    .captures(source)
    .and_then(|capture| capture.get(1))
    .map(|value| value.as_str().to_string())
}

fn analyze_gradle_wrapper(path: &Path) -> Result<Fact<GradleWrapperFacts>> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(_) => return Ok(Fact::unknown("gradle-wrapper.properties is missing")),
    };
    let properties = parse_properties(&source);
    let url = properties.get("distributionUrl").ok_or_else(|| {
        RnApkError::new(
            ErrorId::GradleWrapperInvalid,
            ErrorCategory::Project,
            "Gradle Wrapper has no distributionUrl",
        )
    })?;
    if !url.starts_with("https://") {
        return Err(RnApkError::new(
            ErrorId::GradleWrapperInvalid,
            ErrorCategory::Project,
            "Gradle distributionUrl must use HTTPS",
        ));
    }
    let version = Regex::new(r"/gradle-([0-9][0-9A-Za-z.+_-]*)-(?:bin|all)\.zip(?:\?.*)?$")
        .unwrap()
        .captures(url)
        .and_then(|capture| capture.get(1))
        .map(|value| value.as_str().to_string())
        .ok_or_else(|| {
            RnApkError::new(
                ErrorId::GradleWrapperInvalid,
                ErrorCategory::Project,
                "cannot derive exact Gradle version from distributionUrl",
            )
        })?;
    let checksum = properties.get("distributionSha256Sum").cloned();
    if checksum.as_ref().is_some_and(|value| {
        value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) {
        return Err(RnApkError::new(
            ErrorId::GradleWrapperInvalid,
            ErrorCategory::Project,
            "distributionSha256Sum is not SHA-256",
        ));
    }
    let wrapper_jar = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("gradle-wrapper.jar");
    let wrapper_jar_sha256 = wrapper_jar
        .is_file()
        .then(|| sha256_file(&wrapper_jar))
        .transpose()?;
    Ok(Fact::exact(
        GradleWrapperFacts {
            properties: path.to_path_buf(),
            wrapper_jar,
            wrapper_jar_sha256,
            distribution_url: url.clone(),
            version,
            distribution_sha256: checksum,
        },
        "exact Gradle Wrapper distribution",
        path.to_path_buf(),
    ))
}

fn parse_properties(source: &str) -> BTreeMap<String, String> {
    source
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
                return None;
            }
            let index = line.find(['=', ':'])?;
            let key = line[..index].trim().to_string();
            let value = line[index + 1..]
                .trim()
                .replace("\\:", ":")
                .replace("\\=", "=")
                .replace("\\\\", "\\");
            Some((key, value))
        })
        .collect()
}

fn gradle_script_paths(android_root: &Path) -> Vec<PathBuf> {
    vec![
        android_root.join("build.gradle"),
        android_root.join("build.gradle.kts"),
        android_root.join("settings.gradle"),
        android_root.join("settings.gradle.kts"),
        android_root.join("app/build.gradle"),
        android_root.join("app/build.gradle.kts"),
        android_root.join("gradle/libs.versions.toml"),
    ]
}

fn read_script_set(paths: &[PathBuf]) -> Result<Vec<(PathBuf, String)>> {
    paths
        .iter()
        .filter(|path| path.is_file())
        .map(|path| {
            fs::read_to_string(path)
                .map(|source| (path.clone(), source))
                .map_err(|error| RnApkError::io(format!("cannot read {}", path.display()), error))
        })
        .collect()
}

fn string_fact_from_patterns(
    scripts: &[(PathBuf, String)],
    patterns: &[&str],
    reason: &str,
) -> Fact<String> {
    for pattern in patterns {
        let regex = Regex::new(pattern).expect("static regex must compile");
        for (path, source) in scripts {
            if let Some(value) = regex
                .captures(source)
                .and_then(|capture| capture.get(1))
                .map(|value| value.as_str().to_string())
            {
                return Fact::derived(value, reason, Some(path.clone()));
            }
        }
    }
    Fact::unknown(format!(
        "{reason} is not statically exact; model probe or override required"
    ))
}

fn u32_fact_from_patterns(
    scripts: &[(PathBuf, String)],
    patterns: &[&str],
    reason: &str,
) -> Fact<u32> {
    let string = string_fact_from_patterns(scripts, patterns, reason);
    match string.value.and_then(|value| value.parse().ok()) {
        Some(value) => Fact::derived(value, string.reason, string.source),
        None => Fact::unknown(string.reason),
    }
}

fn boolean_property_fact(path: &Path, source: &str, names: &[&str]) -> Fact<bool> {
    let properties = parse_properties(source);
    for name in names {
        if let Some(value) = properties.get(*name) {
            if value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false") {
                return Fact::exact(
                    value.eq_ignore_ascii_case("true"),
                    format!("{name} Gradle property"),
                    path.to_path_buf(),
                );
            }
            return Fact::unknown(format!(
                "{name} must be exactly true or false; found {value}"
            ));
        }
    }
    Fact::unknown("Hermes enablement is not statically declared")
}

fn analyze_native_markers(android_root: &Path, properties: &str) -> Result<NativeMarkers> {
    let mut markers = NativeMarkers {
        new_architecture: parse_properties(properties)
            .get("newArchEnabled")
            .is_some_and(|value| value.eq_ignore_ascii_case("true")),
        ..NativeMarkers::default()
    };
    for entry in walkdir::WalkDir::new(android_root)
        .follow_links(false)
        .max_depth(10)
        .into_iter()
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("build" | ".gradle" | "node_modules")
            )
        })
    {
        let entry = entry.map_err(|error| {
            RnApkError::new(
                ErrorId::ProjectRootInvalid,
                ErrorCategory::Project,
                "cannot inspect Android source markers",
            )
            .caused_by(error)
        })?;
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        let extension = entry.path().extension().and_then(|value| value.to_str());
        if name == "CMakeLists.txt" {
            markers.cmake = true;
            markers.native_source = true;
            markers.evidence.push(entry.path().to_path_buf());
        } else if matches!(extension, Some("c" | "cc" | "cpp" | "cxx" | "h" | "hpp")) {
            markers.native_source = true;
            markers.evidence.push(entry.path().to_path_buf());
        }
    }
    markers.evidence.sort();
    markers.evidence.truncate(50);
    Ok(markers)
}

fn digest_relevant_files(root: &Path, paths: &BTreeSet<PathBuf>) -> Result<String> {
    let mut hasher = Sha256::new();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap_or(path);
        let path_bytes = relative.as_os_str().as_encoded_bytes();
        let content = fs::read(path)
            .map_err(|error| RnApkError::io(format!("cannot hash {}", path.display()), error))?;
        hasher.update((path_bytes.len() as u64).to_le_bytes());
        hasher.update(path_bytes);
        hasher.update((content.len() as u64).to_le_bytes());
        hasher.update(content);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn manager_name(kind: PackageManagerKind) -> &'static str {
    match kind {
        PackageManagerKind::Npm => "npm",
        PackageManagerKind::Pnpm => "pnpm",
        PackageManagerKind::Yarn => "Yarn",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("android/gradle/wrapper")).unwrap();
        fs::create_dir_all(root.path().join("android/app/src/main")).unwrap();
        fs::write(root.path().join("android/gradlew"), "wrapper").unwrap();
        fs::write(
            root.path().join("package.json"),
            r#"{"name":"fixture","packageManager":"npm@10.8.0","engines":{"node":">=20"},"dependencies":{"react-native":"^0.76.1"}}"#,
        )
        .unwrap();
        fs::write(
            root.path()
                .join("android/gradle/wrapper/gradle-wrapper.jar"),
            "fixture-wrapper",
        )
        .unwrap();
        fs::write(
            root.path().join("package-lock.json"),
            r#"{"lockfileVersion":3,"packages":{"node_modules/react-native":{"version":"0.76.1"}}}"#,
        )
        .unwrap();
        fs::write(
            root.path().join("android/gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.10.2-bin.zip\ndistributionSha256Sum=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
        )
        .unwrap();
        fs::write(
            root.path().join("android/app/build.gradle"),
            "android { compileSdk 35\n defaultConfig { minSdk 24\n targetSdk 35 }\n buildToolsVersion '35.0.0' }",
        )
        .unwrap();
        fs::write(
            root.path().join("android/gradle.properties"),
            "hermesEnabled=true\nnewArchEnabled=false\n",
        )
        .unwrap();
        root
    }

    #[test]
    fn fixture_matrix_produces_provenance() {
        let root = fixture();
        let facts = ProjectAnalyzer::new(root.path()).analyze().unwrap();
        assert_eq!(facts.react_native.value.as_deref(), Some("0.76.1"));
        let wrapper = facts.gradle_wrapper.value.as_ref().unwrap();
        assert_eq!(wrapper.version, "8.10.2");
        assert_eq!(
            wrapper.wrapper_jar_sha256.as_deref().map(str::len),
            Some(64)
        );
        assert_eq!(facts.compile_sdk.value, Some(35));
        assert_eq!(facts.build_tools.value.as_deref(), Some("35.0.0"));
        assert_eq!(facts.hermes_enabled.value, Some(true));
        assert_eq!(facts.source_digest.len(), 64);
    }

    #[test]
    fn conflicting_lockfiles_are_explicit() {
        let root = fixture();
        fs::write(root.path().join("yarn.lock"), "").unwrap();
        assert_eq!(
            ProjectAnalyzer::new(root.path()).analyze().unwrap_err().id,
            ErrorId::LockfileConflict
        );
    }

    #[test]
    fn pnpm_and_yarn_lock_formats_resolve_exact_react_native() {
        let pnpm = r#"
importers:
  .:
    dependencies:
      react-native:
        specifier: ^0.76.1
        version: 0.76.1(react@18.3.1)
"#;
        let yarn = r#"
"react-native@npm:^0.76.1":
  version: "0.76.1"
  resolution: "react-native@npm:0.76.1"
"#;
        assert_eq!(pnpm_locked_version(pnpm).as_deref(), Some("0.76.1"));
        assert_eq!(yarn_locked_version(yarn).as_deref(), Some("0.76.1"));
    }
}
