use crate::error::{ErrorCategory, ErrorId, Result, RnApkError};
use crate::paths::{ExecutablePath, os_string_is_secret_name};
use crate::sandbox::{
    SANDBOX_ERROR_MARKER, SANDBOX_EXECUTOR_ARG, SANDBOX_SETUP_EXIT, SandboxCapabilities,
    SandboxInvocation, StrictSandbox,
};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone)]
struct EnvValue {
    value: OsString,
    secret: bool,
}

#[derive(Clone)]
pub struct CommandSpec {
    pub program: ExecutablePath,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    env: BTreeMap<OsString, EnvValue>,
    pub timeout: Option<Duration>,
    pub stage: String,
}

impl std::fmt::Debug for CommandSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let environment: BTreeMap<_, _> = self
            .env
            .iter()
            .map(|(name, value)| {
                (
                    name,
                    if value.secret {
                        OsString::from("[REDACTED]")
                    } else {
                        value.value.clone()
                    },
                )
            })
            .collect();
        formatter
            .debug_struct("CommandSpec")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env", &environment)
            .field("timeout", &self.timeout)
            .field("stage", &self.stage)
            .finish()
    }
}

impl CommandSpec {
    pub fn new(program: ExecutablePath, cwd: impl AsRef<Path>, stage: impl Into<String>) -> Self {
        Self {
            program,
            args: Vec::new(),
            cwd: cwd.as_ref().to_path_buf(),
            env: BTreeMap::new(),
            timeout: None,
            stage: stage.into(),
        }
    }

    pub fn arg(mut self, value: impl Into<OsString>) -> Self {
        self.args.push(value.into());
        self
    }

    pub fn args(mut self, values: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.args.extend(values.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, name: impl Into<OsString>, value: impl AsRef<OsStr>) -> Self {
        let name = name.into();
        let secret = os_string_is_secret_name(&name);
        self.env.insert(
            name,
            EnvValue {
                value: value.as_ref().to_os_string(),
                secret,
            },
        );
        self
    }

    pub fn secret_env(mut self, name: impl Into<OsString>, value: impl AsRef<OsStr>) -> Self {
        self.env.insert(
            name.into(),
            EnvValue {
                value: value.as_ref().to_os_string(),
                secret: true,
            },
        );
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

pub fn apply_explicit_network_proxy(mut spec: CommandSpec) -> Result<CommandSpec> {
    for (source, targets) in [
        (
            "RN_APK_HTTP_PROXY",
            &[
                "HTTP_PROXY",
                "http_proxy",
                "NPM_CONFIG_PROXY",
                "npm_config_proxy",
            ][..],
        ),
        (
            "RN_APK_HTTPS_PROXY",
            &[
                "HTTPS_PROXY",
                "https_proxy",
                "NPM_CONFIG_HTTPS_PROXY",
                "npm_config_https_proxy",
            ][..],
        ),
    ] {
        let Some(value) = std::env::var_os(source) else {
            continue;
        };
        let text = value
            .to_str()
            .ok_or_else(|| network_env_error(source, "must be UTF-8"))?;
        let proxy = parse_proxy_url(source, text)?;
        let contains_credentials = !proxy.username().is_empty() || proxy.password().is_some();
        for target in targets {
            spec = if contains_credentials {
                spec.secret_env(*target, &value)
            } else {
                spec.env(*target, &value)
            };
        }
    }
    if let Some(value) = std::env::var_os("RN_APK_NO_PROXY") {
        value
            .to_str()
            .ok_or_else(|| network_env_error("RN_APK_NO_PROXY", "must be UTF-8"))?;
        for target in ["NO_PROXY", "no_proxy"] {
            spec = spec.env(target, &value);
        }
    }
    if let Some(path) = explicit_file("RN_APK_CA_FILE")? {
        for target in [
            "NODE_EXTRA_CA_CERTS",
            "NPM_CONFIG_CAFILE",
            "npm_config_cafile",
            "SSL_CERT_FILE",
        ] {
            spec = spec.env(target, path.as_os_str());
        }
    }
    Ok(spec)
}

pub fn explicit_java_proxy_args() -> Result<Vec<OsString>> {
    reject_java_password(std::env::var_os("RN_APK_JAVA_TRUST_STORE_PASSWORD").as_deref())?;
    let mut args = Vec::new();
    for (source, property) in [
        ("RN_APK_HTTP_PROXY", "http"),
        ("RN_APK_HTTPS_PROXY", "https"),
    ] {
        let Some(value) = std::env::var_os(source) else {
            continue;
        };
        let text = value
            .to_str()
            .ok_or_else(|| network_env_error(source, "must be UTF-8"))?;
        let proxy = parse_proxy_url(source, text)?;
        if !proxy.username().is_empty() || proxy.password().is_some() {
            return Err(network_env_error(
                source,
                "credentials cannot be placed in Java command-line properties",
            ));
        }
        let host = proxy
            .host_str()
            .ok_or_else(|| network_env_error(source, "has no host"))?;
        let port = proxy
            .port_or_known_default()
            .ok_or_else(|| network_env_error(source, "has no port"))?;
        args.push(format!("-D{property}.proxyHost={host}").into());
        args.push(format!("-D{property}.proxyPort={port}").into());
    }
    if let Some(value) = std::env::var_os("RN_APK_NO_PROXY") {
        let value = value
            .to_str()
            .ok_or_else(|| network_env_error("RN_APK_NO_PROXY", "must be UTF-8"))?;
        let hosts = value
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                value
                    .strip_prefix('.')
                    .map_or_else(|| value.into(), |v| format!("*.{v}"))
            })
            .collect::<Vec<_>>()
            .join("|");
        if !hosts.is_empty() {
            args.push(format!("-Dhttp.nonProxyHosts={hosts}").into());
        }
    }
    if let Some(path) = explicit_file("RN_APK_JAVA_TRUST_STORE")? {
        args.push(format!("-Djavax.net.ssl.trustStore={}", path.display()).into());
    }
    Ok(args)
}

fn reject_java_password(password: Option<&OsStr>) -> Result<()> {
    // Gradle records JVM options in daemon logs, including JAVA_TOOL_OPTIONS.
    if password.is_some() {
        return Err(network_env_error(
            "RN_APK_JAVA_TRUST_STORE_PASSWORD",
            "unsafe for Gradle logs; unset it and use a CA-only JKS readable without a password",
        ));
    }
    Ok(())
}

pub fn explicit_network_read_roots() -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for name in ["RN_APK_CA_FILE", "RN_APK_JAVA_TRUST_STORE"] {
        if let Some(path) = explicit_file(name)?
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    Ok(paths)
}

pub fn parse_proxy_url(name: &str, value: &str) -> Result<url::Url> {
    let parsed = url::Url::parse(value)
        .map_err(|error| network_env_error(name, "is not a valid proxy URL").caused_by(error))?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(network_env_error(
            name,
            "must be an HTTP(S) origin without path, query, or fragment",
        ));
    }
    Ok(parsed)
}

pub fn explicit_file(name: &str) -> Result<Option<PathBuf>> {
    let Some(value) = std::env::var_os(name) else {
        return Ok(None);
    };
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(network_env_error(
            name,
            "must be an absolute regular-file path",
        ));
    }
    let path = path
        .canonicalize()
        .map_err(|error| network_env_error(name, "cannot be resolved").caused_by(error))?;
    if !path.is_file() {
        return Err(network_env_error(name, "must resolve to a regular file"));
    }
    Ok(Some(path))
}

fn network_env_error(name: &str, detail: &str) -> RnApkError {
    RnApkError::new(
        ErrorId::InvalidArguments,
        ErrorCategory::Cli,
        format!("{name} {detail}"),
    )
}

#[derive(Debug, Clone)]
pub struct CapturedStream {
    pub text: String,
    pub truncated: bool,
    pub bytes_seen: u64,
}

#[derive(Debug)]
pub struct ProcessOutput {
    pub status: ExitStatus,
    pub stdout: CapturedStream,
    pub stderr: CapturedStream,
    pub elapsed: Duration,
}

#[derive(Debug, Clone)]
pub struct ProcessRunner {
    pub output_limit: usize,
    pub poll_interval: Duration,
    pub termination_grace: Duration,
    pub sandbox: Option<StrictSandbox>,
}

impl Default for ProcessRunner {
    fn default() -> Self {
        Self {
            output_limit: 4 * 1024 * 1024,
            poll_interval: Duration::from_millis(20),
            termination_grace: Duration::from_millis(500),
            sandbox: None,
        }
    }
}

impl ProcessRunner {
    pub fn strict(mut self, sandbox: StrictSandbox) -> Self {
        self.sandbox = Some(sandbox);
        self
    }
}

impl ProcessRunner {
    pub fn run(
        &self,
        spec: &CommandSpec,
        cancellation: &CancellationToken,
    ) -> Result<ProcessOutput> {
        if !spec.cwd.is_absolute() || !spec.cwd.is_dir() {
            return Err(RnApkError::new(
                ErrorId::PathInvalid,
                ErrorCategory::Cli,
                format!(
                    "process cwd must be an existing absolute directory: {}",
                    spec.cwd.display()
                ),
            ));
        }
        if let Some(name) = spec.env.keys().find(|name| !env_key_is_safe(name)) {
            return Err(RnApkError::new(
                ErrorId::InvalidArguments,
                ErrorCategory::Cli,
                format!(
                    "unsafe environment variable name: {}",
                    name.to_string_lossy()
                ),
            ));
        }

        let sandbox_invocation = if let Some(sandbox) = &self.sandbox {
            SandboxCapabilities::detect().require_strict(sandbox.network)?;
            let mut environment: BTreeMap<OsString, OsString> = spec
                .env
                .iter()
                .map(|(name, value)| (name.clone(), value.value.clone()))
                .collect();
            environment
                .entry(OsString::from("HOME"))
                .or_insert_with(|| sandbox.synthetic_home.as_os_str().to_os_string());
            environment.entry(OsString::from("PATH")).or_default();
            Some(SandboxInvocation::new(
                sandbox.clone(),
                spec.program.as_path(),
                &spec.args,
                &spec.cwd,
                environment,
            )?)
        } else {
            None
        };
        let mut command = if sandbox_invocation.is_some() {
            let executor = std::env::current_exe().map_err(|error| {
                RnApkError::new(
                    ErrorId::SandboxSetupFailed,
                    ErrorCategory::Host,
                    "cannot resolve the rn-apk sandbox executor",
                )
                .caused_by(error)
                .at_stage(&spec.stage)
            })?;
            let mut command = Command::new(executor);
            command
                .arg(SANDBOX_EXECUTOR_ARG)
                .current_dir("/")
                .env_clear()
                .stdin(Stdio::piped());
            command
        } else {
            let mut command = Command::new(spec.program.as_path());
            command
                .args(&spec.args)
                .current_dir(&spec.cwd)
                .env_clear()
                .stdin(Stdio::null());
            command.env("PATH", "");
            for (name, value) in &spec.env {
                command.env(name, &value.value);
            }
            command
        };
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }

        let started = Instant::now();
        let mut child = command.spawn().map_err(|error| {
            RnApkError::new(
                if sandbox_invocation.is_some() {
                    ErrorId::SandboxSetupFailed
                } else {
                    ErrorId::ProcessSpawnFailed
                },
                if sandbox_invocation.is_some() {
                    ErrorCategory::Host
                } else {
                    ErrorCategory::Toolchain
                },
                if sandbox_invocation.is_some() {
                    format!("cannot start strict sandbox for stage {}", spec.stage)
                } else {
                    format!("cannot start tool for stage {}", spec.stage)
                },
            )
            .caused_by(error)
            .at_stage(&spec.stage)
        })?;
        if let Some(invocation) = sandbox_invocation {
            let bytes = invocation.encode()?;
            let mut stdin = child.stdin.take().ok_or_else(|| {
                RnApkError::new(
                    ErrorId::SandboxProtocolInvalid,
                    ErrorCategory::Internal,
                    "strict sandbox invocation pipe was not created",
                )
            })?;
            stdin.write_all(&bytes).map_err(|error| {
                terminate_process_group(&mut child, self.termination_grace);
                RnApkError::new(
                    ErrorId::SandboxProtocolInvalid,
                    ErrorCategory::Host,
                    "cannot send invocation to strict sandbox executor",
                )
                .caused_by(error)
                .at_stage(&spec.stage)
            })?;
            drop(stdin);
        }
        let stdout = child.stdout.take().ok_or_else(|| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "child stdout pipe was not created",
            )
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "child stderr pipe was not created",
            )
        })?;
        let limit = self.output_limit;
        let stdout_reader = thread::spawn(move || capture_stream(stdout, limit));
        let stderr_reader = thread::spawn(move || capture_stream(stderr, limit));

        let status = loop {
            if cancellation.is_cancelled() {
                terminate_process_group(&mut child, self.termination_grace);
                join_reader(stdout_reader)?;
                join_reader(stderr_reader)?;
                return Err(RnApkError::new(
                    ErrorId::Cancelled,
                    ErrorCategory::Cancelled,
                    format!("stage {} was cancelled", spec.stage),
                )
                .at_stage(&spec.stage));
            }
            if spec
                .timeout
                .is_some_and(|timeout| started.elapsed() >= timeout)
            {
                terminate_process_group(&mut child, self.termination_grace);
                join_reader(stdout_reader)?;
                join_reader(stderr_reader)?;
                return Err(RnApkError::new(
                    ErrorId::ProcessTimedOut,
                    ErrorCategory::Toolchain,
                    format!("stage {} exceeded its timeout", spec.stage),
                )
                .at_stage(&spec.stage));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(self.poll_interval),
                Err(error) => {
                    terminate_process_group(&mut child, self.termination_grace);
                    return Err(RnApkError::new(
                        ErrorId::ProcessFailed,
                        ErrorCategory::Toolchain,
                        format!("cannot observe process for stage {}", spec.stage),
                    )
                    .caused_by(error)
                    .at_stage(&spec.stage));
                }
            }
        };

        let secrets: Vec<String> = spec
            .env
            .values()
            .filter(|value| value.secret)
            .map(|value| value.value.to_string_lossy().into_owned())
            .filter(|value| !value.is_empty())
            .collect();
        let stdout = redact_stream(join_reader(stdout_reader)?, &secrets);
        let stderr = redact_stream(join_reader(stderr_reader)?, &secrets);
        if status.code() == Some(i32::from(SANDBOX_SETUP_EXIT))
            && let Some(mut error) = parse_sandbox_error(&stderr.text)
        {
            error.stage = Some(spec.stage.clone());
            return Err(error);
        }
        Ok(ProcessOutput {
            status,
            stdout,
            stderr,
            elapsed: started.elapsed(),
        })
    }

    pub fn run_checked(
        &self,
        spec: &CommandSpec,
        cancellation: &CancellationToken,
        category: ErrorCategory,
        id: ErrorId,
    ) -> Result<ProcessOutput> {
        let output = self.run(spec, cancellation)?;
        if output.status.success() {
            return Ok(output);
        }
        let code = output
            .status
            .code()
            .map(|value| value.to_string())
            .unwrap_or_else(|| "signal".into());
        Err(RnApkError::new(
            id,
            category,
            format!("stage {} exited with {}", spec.stage, code),
        )
        .caused_by(output.stderr.text)
        .at_stage(&spec.stage))
    }
}

fn parse_sandbox_error(stderr: &str) -> Option<RnApkError> {
    stderr.lines().find_map(|line| {
        line.strip_prefix(SANDBOX_ERROR_MARKER)
            .and_then(|json| serde_json::from_str(json).ok())
    })
}

fn capture_stream(mut stream: impl Read, limit: usize) -> std::io::Result<CapturedStream> {
    let mut stored = Vec::with_capacity(limit.min(64 * 1024));
    let mut buffer = [0_u8; 16 * 1024];
    let mut bytes_seen = 0_u64;
    loop {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes_seen = bytes_seen.saturating_add(read as u64);
        let remaining = limit.saturating_sub(stored.len());
        stored.extend_from_slice(&buffer[..read.min(remaining)]);
    }
    Ok(CapturedStream {
        text: String::from_utf8_lossy(&stored).into_owned(),
        truncated: bytes_seen > stored.len() as u64,
        bytes_seen,
    })
}

fn redact_stream(mut stream: CapturedStream, secrets: &[String]) -> CapturedStream {
    for secret in secrets {
        stream.text = stream.text.replace(secret, "[REDACTED]");
    }
    stream
}

fn join_reader(
    reader: thread::JoinHandle<std::io::Result<CapturedStream>>,
) -> Result<CapturedStream> {
    reader
        .join()
        .map_err(|_| {
            RnApkError::new(
                ErrorId::InternalInvariant,
                ErrorCategory::Internal,
                "process output reader panicked",
            )
        })?
        .map_err(|error| RnApkError::io("cannot capture process output", error))
}

fn terminate_process_group(child: &mut std::process::Child, grace: Duration) {
    #[cfg(unix)]
    {
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: `kill` receives a valid negative process-group id and a constant signal.
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
            let deadline = Instant::now() + grace;
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            // SAFETY: kill remaining descendants in the same process group even if the
            // group leader already exited after SIGTERM.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn env_key_is_safe(name: &OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    !bytes.is_empty()
        && !bytes.contains(&b'=')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn executable(directory: &Path, body: &str) -> ExecutablePath {
        let path = directory.join("fake-tool");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        ExecutablePath::new(path).unwrap()
    }

    #[test]
    fn arguments_are_not_interpreted_by_a_shell_and_host_env_is_cleared() {
        let temp = tempfile::tempdir().unwrap();
        let injected = temp.path().join("injected");
        let tool = executable(temp.path(), "printf '%s\\n' \"$1\" \"${PATH-unset}\"");
        let attack = format!("$(touch {})", injected.display());
        let spec = CommandSpec::new(tool, temp.path(), "adversarial")
            .arg(attack.clone())
            .secret_env("PRIVATE_TOKEN", "do-not-leak");
        let output = ProcessRunner::default()
            .run_checked(
                &spec,
                &CancellationToken::default(),
                ErrorCategory::Toolchain,
                ErrorId::ProcessFailed,
            )
            .unwrap();
        assert_eq!(output.stdout.text, format!("{attack}\n\n"));
        assert!(!injected.exists());
    }

    #[test]
    fn secrets_are_redacted_from_captured_output() {
        let temp = tempfile::tempdir().unwrap();
        let tool = executable(temp.path(), "printf '%s' \"$PRIVATE_TOKEN\"");
        let spec =
            CommandSpec::new(tool, temp.path(), "redact").secret_env("PRIVATE_TOKEN", "swordfish");
        let output = ProcessRunner::default()
            .run(&spec, &CancellationToken::default())
            .unwrap();
        assert_eq!(output.stdout.text, "[REDACTED]");
    }

    #[test]
    fn trust_store_password_never_reaches_jvm_or_diagnostics() {
        assert!(reject_java_password(None).is_ok());
        let err = reject_java_password(Some(OsStr::new("not-for-logs"))).unwrap_err();
        assert!(!format!("{err:?}").contains("not-for-logs"));
    }

    #[test]
    fn unsafe_environment_names_are_rejected_before_spawn() {
        let temp = tempfile::tempdir().unwrap();
        let tool = executable(temp.path(), "exit 0");
        let spec = CommandSpec::new(tool, temp.path(), "bad-env").env("BAD=NAME", "x");
        assert_eq!(
            ProcessRunner::default()
                .run(&spec, &CancellationToken::default())
                .unwrap_err()
                .id,
            ErrorId::InvalidArguments
        );
    }

    #[test]
    fn cancellation_terminates_the_process_group() {
        let temp = tempfile::tempdir().unwrap();
        let tool = executable(temp.path(), "while :; do :; done");
        let token = CancellationToken::default();
        let cancel = token.clone();
        let thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            cancel.cancel();
        });
        let error = ProcessRunner::default()
            .run(&CommandSpec::new(tool, temp.path(), "cancel"), &token)
            .unwrap_err();
        thread.join().unwrap();
        assert_eq!(error.id, ErrorId::Cancelled);
    }
}
