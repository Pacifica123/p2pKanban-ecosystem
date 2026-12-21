use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::ExecutablePath;
use rn_apk_core::process::{CommandSpec, apply_explicit_network_proxy, explicit_java_proxy_args};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) fn direct_gradle_command(
    gradle: &ExecutablePath,
    java_home: &Path,
    cwd: &Path,
    stage: &str,
    gradle_args: Vec<OsString>,
) -> Result<CommandSpec> {
    let gradle_home = gradle_home(gradle.as_path())?;
    let cli_main = unique_jar(&gradle_home.join("lib"), "gradle-gradle-cli-main-")?;
    let agent = unique_jar(
        &gradle_home.join("lib").join("agents"),
        "gradle-instrumentation-agent-",
    )?;
    let java = ExecutablePath::new(java_home.join("bin").join("java"))?;

    let mut args = vec![
        OsString::from("-Xmx64m"),
        OsString::from("-Xms64m"),
        OsString::from(format!("-javaagent:{}", agent.display())),
        OsString::from("-Dorg.gradle.appname=gradle"),
    ];
    args.extend(explicit_java_proxy_args()?);
    args.extend([
        OsString::from("-classpath"),
        cli_main.into_os_string(),
        OsString::from("org.gradle.launcher.GradleMain"),
    ]);
    args.extend(gradle_args);
    apply_explicit_network_proxy(CommandSpec::new(java, cwd, stage).args(args))
}

fn gradle_home(gradle: &Path) -> Result<PathBuf> {
    let bin = gradle
        .parent()
        .ok_or_else(|| launcher_error("catalog Gradle executable has no bin directory"))?;
    if bin.file_name().and_then(|name| name.to_str()) != Some("bin") {
        return Err(launcher_error(
            "catalog Gradle executable is not below a bin directory",
        ));
    }
    let home = bin
        .parent()
        .ok_or_else(|| launcher_error("catalog Gradle executable has no distribution root"))?;
    if !home.is_absolute() || !home.is_dir() {
        return Err(launcher_error(
            "catalog Gradle distribution root is invalid",
        ));
    }
    Ok(home.to_path_buf())
}

fn unique_jar(directory: &Path, prefix: &str) -> Result<PathBuf> {
    if !directory.is_dir() {
        return Err(launcher_error(format!(
            "catalog Gradle directory is missing: {}",
            directory.display()
        )));
    }
    let mut matches = Vec::new();
    for entry in fs::read_dir(directory).map_err(|error| {
        launcher_error("cannot inspect catalog Gradle distribution").caused_by(error)
    })? {
        let entry = entry.map_err(|error| {
            launcher_error("cannot inspect catalog Gradle distribution").caused_by(error)
        })?;
        let path = entry.path();
        if entry
            .file_type()
            .map_err(|error| {
                launcher_error("cannot inspect catalog Gradle distribution").caused_by(error)
            })?
            .is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(prefix) && name.ends_with(".jar"))
        {
            matches.push(path);
        }
    }
    matches.sort();
    if matches.len() != 1 {
        return Err(launcher_error(format!(
            "expected one {prefix}*.jar in {}, found {}",
            directory.display(),
            matches.len()
        )));
    }
    Ok(matches.remove(0))
}

fn launcher_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(
        ErrorId::ExecutableInvalid,
        ErrorCategory::Toolchain,
        summary,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn executable(path: &Path) {
        fs::write(path, b"fixture").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn direct_launcher_uses_private_java_and_distribution_jars() {
        let root = tempfile::tempdir().unwrap();
        let gradle_home = root.path().join("gradle-9.3.1");
        let bin = gradle_home.join("bin");
        let lib = gradle_home.join("lib");
        let agents = lib.join("agents");
        let java_home = root.path().join("jdk");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&agents).unwrap();
        fs::create_dir_all(java_home.join("bin")).unwrap();
        executable(&bin.join("gradle"));
        executable(&java_home.join("bin").join("java"));
        fs::write(lib.join("gradle-gradle-cli-main-9.3.1.jar"), b"fixture").unwrap();
        fs::write(
            agents.join("gradle-instrumentation-agent-9.3.1.jar"),
            b"fixture",
        )
        .unwrap();

        let spec = direct_gradle_command(
            &ExecutablePath::new(bin.join("gradle")).unwrap(),
            &java_home,
            root.path(),
            "gradle-test",
            vec![OsString::from("--version")],
        )
        .unwrap();

        assert_eq!(spec.program.as_path(), java_home.join("bin").join("java"));
        let args: Vec<_> = spec
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter()
                .any(|arg| arg == "org.gradle.launcher.GradleMain")
        );
        assert!(
            args.iter()
                .any(|arg| arg.ends_with("gradle-gradle-cli-main-9.3.1.jar"))
        );
        assert!(
            args.iter()
                .any(|arg| arg.contains("gradle-instrumentation-agent-9.3.1.jar"))
        );
        assert_eq!(args.last().map(String::as_str), Some("--version"));
    }

    #[test]
    fn direct_launcher_rejects_ambiguous_cli_main_jar() {
        let root = tempfile::tempdir().unwrap();
        let gradle_home = root.path().join("gradle-9.3.1");
        let bin = gradle_home.join("bin");
        let lib = gradle_home.join("lib");
        let agents = lib.join("agents");
        let java_home = root.path().join("jdk");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&agents).unwrap();
        fs::create_dir_all(java_home.join("bin")).unwrap();
        executable(&bin.join("gradle"));
        executable(&java_home.join("bin").join("java"));
        fs::write(lib.join("gradle-gradle-cli-main-a.jar"), b"a").unwrap();
        fs::write(lib.join("gradle-gradle-cli-main-b.jar"), b"b").unwrap();
        fs::write(
            agents.join("gradle-instrumentation-agent-9.3.1.jar"),
            b"fixture",
        )
        .unwrap();

        let error = direct_gradle_command(
            &ExecutablePath::new(bin.join("gradle")).unwrap(),
            &java_home,
            root.path(),
            "gradle-test",
            Vec::new(),
        )
        .unwrap_err();
        assert_eq!(error.id, ErrorId::ExecutableInvalid);
    }
}
