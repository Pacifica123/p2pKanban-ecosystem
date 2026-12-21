use crate::launcher::direct_gradle_command;
use crate::model::GradleModel;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::ExecutablePath;
use rn_apk_core::process::{CancellationToken, ProcessRunner};
use rn_apk_store::archive::sha256_file;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct GradleProbeSpec {
    pub gradle: ExecutablePath,
    pub node: ExecutablePath,
    pub java_home: PathBuf,
    pub snapshot_root: PathBuf,
    pub android_root: PathBuf,
    pub wrapper_jar: PathBuf,
    pub expected_wrapper_sha256: String,
    pub probe_root: PathBuf,
    pub init_script: PathBuf,
    pub expected_init_sha256: String,
    pub adapter_id: String,
    pub gradle_user_home: PathBuf,
    pub sdk_root: PathBuf,
    pub output: PathBuf,
    pub offline: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeResult {
    pub schema: String,
    pub model: GradleModel,
    pub model_sha256: String,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Default)]
pub struct GradleProbe {
    pub runner: ProcessRunner,
}

impl GradleProbe {
    pub fn run(
        &self,
        spec: &GradleProbeSpec,
        cancellation: &CancellationToken,
    ) -> Result<ProbeResult> {
        validate_spec(spec)?;
        verify_file_binding(
            &spec.wrapper_jar,
            &spec.expected_wrapper_sha256,
            ErrorId::GradleProbeArtifactInvalid,
            "Gradle Wrapper JAR changed after planning",
        )?;
        verify_file_binding(
            &spec.init_script,
            &spec.expected_init_sha256,
            ErrorId::GradleProbeArtifactInvalid,
            "Gradle probe adapter differs from its signed inventory",
        )?;
        if spec.output.exists() {
            return Err(RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                format!(
                    "Gradle model output already exists: {}",
                    spec.output.display()
                ),
            ));
        }
        let output_parent = spec.output.parent().ok_or_else(|| {
            RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                "Gradle model output has no parent",
            )
        })?;
        fs::create_dir_all(output_parent)
            .map_err(|error| RnApkError::io("cannot create Gradle model directory", error))?;

        let mut args: Vec<std::ffi::OsString> = vec![
            "--no-daemon".into(),
            "--console=plain".into(),
            "--stacktrace".into(),
        ];
        if spec.offline {
            args.push("--offline".into());
        }
        args.extend([
            "--init-script".into(),
            spec.init_script.as_os_str().to_os_string(),
            format!("-PrnApkModelOutput={}", spec.output.display()).into(),
            format!("-PrnApkAdapterId={}", spec.adapter_id).into(),
            format!(
                "-PrnApkAdapterSha256={}",
                spec.expected_init_sha256.to_ascii_lowercase()
            )
            .into(),
            "rnApkWriteModel".into(),
        ]);
        let private_path = private_runtime_path(&spec.node, &spec.java_home)?;
        let command = direct_gradle_command(
            &spec.gradle,
            &spec.java_home,
            &spec.android_root,
            "gradle-probe",
            args,
        )?
        .env("HOME", spec.gradle_user_home.as_os_str())
        .env("GRADLE_USER_HOME", spec.gradle_user_home.as_os_str())
        .env("ANDROID_HOME", spec.sdk_root.as_os_str())
        .env("ANDROID_SDK_ROOT", spec.sdk_root.as_os_str())
        .env("JAVA_HOME", spec.java_home.as_os_str())
        .env("NODE_BINARY", spec.node.as_path().as_os_str())
        .env("PATH", private_path)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .env("TZ", "UTC")
        .env("SOURCE_DATE_EPOCH", "0")
        .timeout(Duration::from_secs(10 * 60));
        let output = self.runner.run_checked(
            &command,
            cancellation,
            ErrorCategory::Android,
            ErrorId::GradleProbeFailed,
        )?;

        verify_file_binding(
            &spec.wrapper_jar,
            &spec.expected_wrapper_sha256,
            ErrorId::GradleProbeArtifactInvalid,
            "Gradle Wrapper JAR changed while the probe was running",
        )?;
        verify_file_binding(
            &spec.init_script,
            &spec.expected_init_sha256,
            ErrorId::GradleProbeArtifactInvalid,
            "Gradle probe adapter changed while it was running",
        )?;
        let bytes = fs::read(&spec.output).map_err(|error| {
            RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                "trusted Gradle probe did not publish its JSON model",
            )
            .caused_by(error)
        })?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                "Gradle model exceeds the 16 MiB contract limit",
            ));
        }
        let model: GradleModel = serde_json::from_slice(&bytes).map_err(|error| {
            RnApkError::new(
                ErrorId::GradleModelInvalid,
                ErrorCategory::Android,
                "Gradle probe output is not valid rn-apk model JSON",
            )
            .caused_by(error)
        })?;
        model.validate(&spec.adapter_id, &spec.expected_init_sha256)?;
        Ok(ProbeResult {
            schema: "rn-apk.probe-result/v1".into(),
            model_sha256: sha256_file(&spec.output)?,
            model,
            stdout: output.stdout.text,
            stderr: output.stderr.text,
        })
    }
}

fn validate_spec(spec: &GradleProbeSpec) -> Result<()> {
    for directory in [
        &spec.java_home,
        &spec.snapshot_root,
        &spec.android_root,
        &spec.probe_root,
        &spec.gradle_user_home,
        &spec.sdk_root,
    ] {
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(RnApkError::new(
                ErrorId::PathInvalid,
                ErrorCategory::Android,
                format!(
                    "probe directory is not an existing absolute path: {}",
                    directory.display()
                ),
            ));
        }
    }
    require_inside(&spec.wrapper_jar, &spec.snapshot_root, "Gradle Wrapper JAR")?;
    require_inside(&spec.android_root, &spec.snapshot_root, "Android project")?;
    require_inside(&spec.init_script, &spec.probe_root, "Gradle probe adapter")?;
    require_inside(&spec.output, &spec.gradle_user_home, "Gradle model output")?;
    if spec.adapter_id.is_empty()
        || !spec
            .adapter_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return Err(RnApkError::new(
            ErrorId::GradleProbeArtifactInvalid,
            ErrorCategory::Android,
            "Gradle probe adapter ID is invalid",
        ));
    }
    Ok(())
}

fn require_inside(path: &Path, root: &Path, label: &str) -> Result<()> {
    if !path.is_absolute() {
        return Err(RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Android,
            format!("{label} path is not absolute"),
        ));
    }
    let root = root
        .canonicalize()
        .map_err(|error| RnApkError::io(format!("cannot resolve {label} root"), error))?;
    let resolved = if path.exists() {
        path.canonicalize()
            .map_err(|error| RnApkError::io(format!("cannot resolve {label}"), error))?
    } else {
        let parent = path.parent().ok_or_else(|| {
            RnApkError::new(
                ErrorId::PathInvalid,
                ErrorCategory::Android,
                format!("{label} has no parent"),
            )
        })?;
        parent
            .canonicalize()
            .map_err(|error| RnApkError::io(format!("cannot resolve {label} parent"), error))?
            .join(path.file_name().ok_or_else(|| {
                RnApkError::new(
                    ErrorId::PathInvalid,
                    ErrorCategory::Android,
                    format!("{label} has no filename"),
                )
            })?)
    };
    if !resolved.starts_with(root) {
        return Err(RnApkError::new(
            ErrorId::PathEscapesRoot,
            ErrorCategory::Android,
            format!("{label} escapes its trusted root"),
        ));
    }
    Ok(())
}

fn verify_file_binding(path: &Path, expected: &str, id: ErrorId, summary: &str) -> Result<()> {
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(RnApkError::new(
            id,
            ErrorCategory::Android,
            "trusted artifact binding is not SHA-256",
        ));
    }
    let actual = sha256_file(path)?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(RnApkError::new(id, ErrorCategory::Android, summary));
    }
    Ok(())
}

fn private_runtime_path(node: &ExecutablePath, java_home: &Path) -> Result<std::ffi::OsString> {
    let node_bin = node.as_path().parent().ok_or_else(|| {
        RnApkError::new(
            ErrorId::ExecutableInvalid,
            ErrorCategory::Android,
            "portable Node executable has no parent directory",
        )
    })?;
    std::env::join_paths([node_bin, &java_home.join("bin")]).map_err(|error| {
        RnApkError::new(
            ErrorId::PathInvalid,
            ErrorCategory::Android,
            "portable Java/Node paths cannot form a private PATH",
        )
        .caused_by(error)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn executable(path: &Path, source: &str) -> ExecutablePath {
        fs::write(path, source).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        ExecutablePath::new(path).unwrap()
    }

    #[test]
    fn signed_probe_adapter_publishes_and_validates_structured_model() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = root.path().join("snapshot");
        let android = snapshot.join("android");
        let wrapper = android.join("gradle/wrapper/gradle-wrapper.jar");
        fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
        fs::write(&wrapper, b"trusted wrapper").unwrap();

        let probe_root = root.path().join("probe");
        fs::create_dir(&probe_root).unwrap();
        let init = probe_root.join("adapter.init.gradle");
        fs::write(&init, b"signed adapter fixture").unwrap();
        let init_digest = sha256_file(&init).unwrap();

        let java_home = root.path().join("jdk");
        fs::create_dir_all(java_home.join("bin")).unwrap();
        let node_dir = root.path().join("node/bin");
        fs::create_dir_all(&node_dir).unwrap();
        let node = executable(&node_dir.join("node"), "#!/bin/sh\nexit 0\n");
        let sdk = root.path().join("sdk");
        fs::create_dir(&sdk).unwrap();
        let gradle_user_home = root.path().join("gradle-home");
        fs::create_dir(&gradle_user_home).unwrap();
        let output = gradle_user_home.join("rn-apk/model.json");
        fs::create_dir(output.parent().unwrap()).unwrap();

        let model_source = root.path().join("model-source.json");
        fs::write(
            &model_source,
            serde_json::to_vec(&json!({
                "schema": "rn-apk.gradle-model/v1",
                "adapter": {
                    "id": "agp8-fixture",
                    "agpFamily": "8.7.2",
                    "artifactSha256": init_digest,
                },
                "rootProject": "fixture",
                "modules": [{
                    "name": "app",
                    "projectPath": ":app",
                    "directory": "app",
                    "kind": "application",
                    "variants": [{
                        "name": "release",
                        "debuggable": false,
                        "applicationId": "dev.rnapk.fixture",
                        "assembleTask": ":app:assembleRelease",
                        "bundleTask": ":app:bundleRelease",
                        "compileSdk": 35,
                        "minSdk": 24,
                        "targetSdk": 35,
                        "buildTools": "35.0.0",
                        "abiFilters": [],
                        "nativeBuild": false,
                        "newArchitecture": false,
                        "outputs": [{
                            "kind": "apk",
                            "path": "app/build/outputs/apk/release/app-release.apk",
                            "filters": [],
                            "universal": true
                        }]
                    }]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let gradle_distribution = root.path().join("gradle-9.3.1");
        let gradle_bin = gradle_distribution.join("bin");
        let gradle_lib = gradle_distribution.join("lib");
        let gradle_agents = gradle_lib.join("agents");
        fs::create_dir_all(&gradle_bin).unwrap();
        fs::create_dir_all(&gradle_agents).unwrap();
        let gradle = executable(&gradle_bin.join("gradle"), "fixture");
        fs::write(
            gradle_lib.join("gradle-gradle-cli-main-9.3.1.jar"),
            b"fixture",
        )
        .unwrap();
        fs::write(
            gradle_agents.join("gradle-instrumentation-agent-9.3.1.jar"),
            b"fixture",
        )
        .unwrap();
        executable(
            &java_home.join("bin/java"),
            &format!(
                "#!/bin/sh\nout=\nfor arg in \"$@\"; do case \"$arg\" in -PrnApkModelOutput=*) out=${{arg#*=}};; esac; done\n[ \"$NODE_BINARY\" = '{}' ] || exit 9\n/bin/cp '{}' \"$out\"\n",
                node.as_path().display(),
                model_source.display()
            ),
        );
        let spec = GradleProbeSpec {
            gradle,
            node,
            java_home,
            snapshot_root: snapshot,
            android_root: android,
            wrapper_jar: wrapper.clone(),
            expected_wrapper_sha256: sha256_file(&wrapper).unwrap(),
            probe_root,
            init_script: init,
            expected_init_sha256: init_digest,
            adapter_id: "agp8-fixture".into(),
            gradle_user_home,
            sdk_root: sdk,
            output,
            offline: true,
        };
        let result = GradleProbe::default()
            .run(&spec, &CancellationToken::default())
            .unwrap();
        assert_eq!(result.model.modules[0].variants[0].compile_sdk, 35);
        assert_eq!(result.model_sha256.len(), 64);
    }

    #[test]
    fn probe_rejects_adapter_digest_drift_before_gradle_runs() {
        let root = tempfile::tempdir().unwrap();
        let init = root.path().join("init.gradle");
        fs::write(&init, b"adapter").unwrap();
        assert_eq!(
            verify_file_binding(
                &init,
                &"0".repeat(64),
                ErrorId::GradleProbeArtifactInvalid,
                "changed"
            )
            .unwrap_err()
            .id,
            ErrorId::GradleProbeArtifactInvalid
        );
    }
}
