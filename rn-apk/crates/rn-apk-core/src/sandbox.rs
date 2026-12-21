//! Linux strict sandbox protocol and executor.
//!
//! The ordinary launcher serializes one exact process invocation to the hidden
//! executor over stdin. The executor is the same `rn-apk` binary, so strict
//! isolation does not add a host binary or container-runtime dependency.

use crate::error::{ErrorCategory, ErrorId, Result, RnApkError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ffi::{CStr, CString, OsString};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

const PROTOCOL_SCHEMA: &str = "rn-apk.sandbox-invocation/v1";
const MAX_INVOCATION_BYTES: u64 = 8 * 1024 * 1024;
pub const SANDBOX_SETUP_EXIT: u8 = 125;
pub const SANDBOX_ERROR_MARKER: &str = "RN_APK_SANDBOX_ERROR=";
pub const SANDBOX_EXECUTOR_ARG: &str = "__sandbox-exec";

const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
const LANDLOCK_RULE_PATH_BENEATH: i32 = 1;
const LANDLOCK_ACCESS_FS_EXECUTE: u64 = 1 << 0;
const LANDLOCK_ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
const LANDLOCK_ACCESS_FS_READ_FILE: u64 = 1 << 2;
const LANDLOCK_ACCESS_FS_READ_DIR: u64 = 1 << 3;
const LANDLOCK_ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
const LANDLOCK_ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
const LANDLOCK_ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
const LANDLOCK_ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
const LANDLOCK_ACCESS_FS_MAKE_REG: u64 = 1 << 8;
const LANDLOCK_ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
const LANDLOCK_ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
const LANDLOCK_ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
const LANDLOCK_ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
const LANDLOCK_ACCESS_FS_REFER: u64 = 1 << 13;
const LANDLOCK_ACCESS_FS_TRUNCATE: u64 = 1 << 14;

const SECCOMP_SET_MODE_FILTER: libc::c_uint = 1;
const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const BPF_LD: u16 = 0x00;
const BPF_W: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_JMP: u16 = 0x05;
const BPF_JEQ: u16 = 0x10;
const BPF_K: u16 = 0x00;
const BPF_RET: u16 = 0x06;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xc000_00b7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxPhase {
    ToolSmoke,
    Dependencies,
    Build,
    Signing,
    Verification,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxNetwork {
    Deny,
    Allow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StrictSandbox {
    pub phase: SandboxPhase,
    pub network: SandboxNetwork,
    pub read_only_paths: Vec<PathBuf>,
    pub writable_paths: Vec<PathBuf>,
    pub synthetic_home: PathBuf,
}

impl StrictSandbox {
    pub fn new(
        phase: SandboxPhase,
        network: SandboxNetwork,
        read_only_paths: impl IntoIterator<Item = PathBuf>,
        writable_paths: impl IntoIterator<Item = PathBuf>,
        synthetic_home: PathBuf,
    ) -> Result<Self> {
        let read_only_paths = canonical_roots(read_only_paths, "read-only")?;
        let writable_paths = canonical_roots(writable_paths, "writable")?;
        let synthetic_home = canonical_root(&synthetic_home, "synthetic home")?;
        if !synthetic_home.is_dir()
            || !writable_paths
                .iter()
                .any(|root| synthetic_home.starts_with(root))
        {
            return Err(sandbox_policy_error(
                "synthetic home must be an existing directory below a writable root",
            ));
        }
        if read_only_paths.is_empty() || writable_paths.is_empty() {
            return Err(sandbox_policy_error(
                "strict sandbox requires explicit read-only and writable roots",
            ));
        }
        Ok(Self {
            phase,
            network,
            read_only_paths,
            writable_paths,
            synthetic_home,
        })
    }

    pub fn validate_command(&self, program: &Path, cwd: &Path) -> Result<()> {
        for (label, path) in [("program", program), ("cwd", cwd)] {
            if !path.is_absolute() {
                return Err(sandbox_policy_error(format!(
                    "sandbox {label} must be absolute: {}",
                    path.display()
                )));
            }
            if !self.path_is_visible(path) {
                return Err(sandbox_policy_error(format!(
                    "sandbox {label} is outside every declared root: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    pub fn path_is_visible(&self, path: &Path) -> bool {
        self.read_only_paths
            .iter()
            .chain(&self.writable_paths)
            .any(|root| path.starts_with(root))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SandboxCapabilities {
    pub schema: String,
    pub linux: bool,
    pub user_namespace: bool,
    pub mount_namespace: bool,
    pub pid_namespace: bool,
    pub network_namespace: bool,
    pub landlock_abi: u32,
    pub seccomp_filter: bool,
}

impl SandboxCapabilities {
    pub fn detect() -> Self {
        #[cfg(target_os = "linux")]
        {
            let user_namespace = namespace_exists("user") && user_namespaces_enabled();
            let landlock_abi = query_landlock_abi().unwrap_or(0);
            let seccomp_filter = Path::new("/proc/sys/kernel/seccomp/actions_avail").is_file()
                || unsafe { libc::prctl(libc::PR_GET_SECCOMP) } >= 0;
            Self {
                schema: "rn-apk.sandbox-capabilities/v1".into(),
                linux: true,
                user_namespace,
                mount_namespace: namespace_exists("mnt"),
                pid_namespace: namespace_exists("pid"),
                network_namespace: namespace_exists("net"),
                landlock_abi,
                seccomp_filter,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self {
                schema: "rn-apk.sandbox-capabilities/v1".into(),
                linux: false,
                user_namespace: false,
                mount_namespace: false,
                pid_namespace: false,
                network_namespace: false,
                landlock_abi: 0,
                seccomp_filter: false,
            }
        }
    }

    pub fn require_strict(&self, network: SandboxNetwork) -> Result<()> {
        let mut missing = Vec::new();
        if !self.linux {
            missing.push("Linux");
        }
        if !self.user_namespace {
            missing.push("user namespace");
        }
        if !self.mount_namespace {
            missing.push("mount namespace");
        }
        if !self.pid_namespace {
            missing.push("PID namespace");
        }
        if network == SandboxNetwork::Deny && !self.network_namespace {
            missing.push("network namespace");
        }
        if self.landlock_abi < 3 {
            missing.push("Landlock ABI >= 3");
        }
        if !self.seccomp_filter {
            missing.push("seccomp filter");
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(RnApkError::new(
                ErrorId::SandboxUnavailable,
                ErrorCategory::Host,
                format!("strict sandbox is unavailable: {}", missing.join(", ")),
            ))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SandboxInvocation {
    schema: String,
    sandbox: StrictSandbox,
    program: WireBytes,
    args: Vec<WireBytes>,
    cwd: WireBytes,
    environment: Vec<(WireBytes, WireBytes)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
struct WireBytes(Vec<u8>);

impl SandboxInvocation {
    pub(crate) fn new(
        sandbox: StrictSandbox,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self> {
        sandbox.validate_command(program, cwd)?;
        let invocation = Self {
            schema: PROTOCOL_SCHEMA.into(),
            sandbox,
            program: WireBytes(program.as_os_str().as_bytes().to_vec()),
            args: args
                .iter()
                .map(|value| WireBytes(value.as_bytes().to_vec()))
                .collect(),
            cwd: WireBytes(cwd.as_os_str().as_bytes().to_vec()),
            environment: environment
                .into_iter()
                .map(|(name, value)| {
                    (
                        WireBytes(name.as_bytes().to_vec()),
                        WireBytes(value.as_bytes().to_vec()),
                    )
                })
                .collect(),
        };
        invocation.validate()?;
        Ok(invocation)
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|error| {
            RnApkError::new(
                ErrorId::SandboxProtocolInvalid,
                ErrorCategory::Internal,
                "cannot encode strict sandbox invocation",
            )
            .caused_by(error)
        })
    }

    fn validate(&self) -> Result<()> {
        if self.schema != PROTOCOL_SCHEMA {
            return Err(sandbox_protocol_error(
                "unsupported sandbox protocol schema",
            ));
        }
        if self.program.0.is_empty()
            || self.program.0.contains(&0)
            || self.cwd.0.is_empty()
            || self.cwd.0.contains(&0)
            || self.args.iter().any(|value| value.0.contains(&0))
            || self.environment.iter().any(|(name, value)| {
                name.0.is_empty() || name.0.contains(&0) || value.0.contains(&0)
            })
        {
            return Err(sandbox_protocol_error(
                "sandbox invocation contains an empty path or NUL byte",
            ));
        }
        let program = PathBuf::from(OsString::from_vec(self.program.0.clone()));
        let cwd = PathBuf::from(OsString::from_vec(self.cwd.0.clone()));
        self.sandbox.validate_command(&program, &cwd)
    }
}

pub fn executor_from_stdin() -> Result<u8> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_INVOCATION_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            sandbox_protocol_error("cannot read sandbox invocation").caused_by(error)
        })?;
    if bytes.len() as u64 > MAX_INVOCATION_BYTES {
        return Err(sandbox_protocol_error("sandbox invocation exceeds 8 MiB"));
    }
    let invocation: SandboxInvocation = serde_json::from_slice(&bytes).map_err(|error| {
        sandbox_protocol_error("sandbox invocation is not valid JSON").caused_by(error)
    })?;
    invocation.validate()?;
    SandboxCapabilities::detect().require_strict(invocation.sandbox.network)?;
    execute_linux(invocation)
}

#[cfg(target_os = "linux")]
fn execute_linux(invocation: SandboxInvocation) -> Result<u8> {
    let prepared = PreparedInvocation::new(invocation)?;
    prepared.enter_namespaces()?;
    prepared.mount_policy()?;
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(
            sandbox_setup_error("cannot create sandbox PID namespace init")
                .caused_by(std::io::Error::last_os_error()),
        );
    }
    if pid == 0 {
        match prepared.namespace_init() {
            Ok(code) => unsafe { libc::_exit(i32::from(code)) },
            Err(error) => child_setup_failure(&error),
        }
    }
    wait_for(pid)
}

#[cfg(not(target_os = "linux"))]
fn execute_linux(_invocation: SandboxInvocation) -> Result<u8> {
    Err(RnApkError::new(
        ErrorId::SandboxUnavailable,
        ErrorCategory::Host,
        "strict sandbox requires Linux",
    ))
}

#[cfg(target_os = "linux")]
struct PreparedInvocation {
    sandbox: StrictSandbox,
    program: CString,
    argv: Vec<CString>,
    envp: Vec<CString>,
    cwd: CString,
    read_only: Vec<CString>,
    writable: Vec<CString>,
    home: CString,
    uid_map: Vec<u8>,
    gid_map: Vec<u8>,
}

#[cfg(target_os = "linux")]
impl PreparedInvocation {
    fn new(invocation: SandboxInvocation) -> Result<Self> {
        let program = cstring(&invocation.program.0, "program")?;
        let mut argv = Vec::with_capacity(invocation.args.len() + 1);
        argv.push(program.clone());
        for argument in &invocation.args {
            argv.push(cstring(&argument.0, "argument")?);
        }
        let mut names = BTreeSet::new();
        let mut envp = Vec::with_capacity(invocation.environment.len());
        for (name, value) in &invocation.environment {
            if !names.insert(&name.0) || name.0.contains(&b'=') {
                return Err(sandbox_protocol_error(
                    "sandbox environment contains a duplicate or unsafe name",
                ));
            }
            let mut assignment = name.0.clone();
            assignment.push(b'=');
            assignment.extend_from_slice(&value.0);
            envp.push(cstring(&assignment, "environment")?);
        }
        let read_only = invocation
            .sandbox
            .read_only_paths
            .iter()
            .map(|path| cstring(path.as_os_str().as_bytes(), "read-only root"))
            .collect::<Result<Vec<_>>>()?;
        let writable = invocation
            .sandbox
            .writable_paths
            .iter()
            .map(|path| cstring(path.as_os_str().as_bytes(), "writable root"))
            .collect::<Result<Vec<_>>>()?;
        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        let home = cstring(
            invocation.sandbox.synthetic_home.as_os_str().as_bytes(),
            "synthetic home",
        )?;
        Ok(Self {
            sandbox: invocation.sandbox,
            program,
            argv,
            envp,
            cwd: cstring(&invocation.cwd.0, "cwd")?,
            read_only,
            writable,
            home,
            uid_map: format!("0 {uid} 1\n").into_bytes(),
            gid_map: format!("0 {gid} 1\n").into_bytes(),
        })
    }

    fn enter_namespaces(&self) -> Result<()> {
        if unsafe { libc::unshare(libc::CLONE_NEWUSER) } != 0 {
            return Err(sandbox_setup_error("cannot create user namespace")
                .caused_by(std::io::Error::last_os_error()));
        }
        let setgroups = write_proc_file(b"/proc/self/setgroups\0", b"deny\n");
        if let Err(error) = setgroups
            && error.raw_os_error() != Some(libc::ENOENT)
        {
            return Err(
                sandbox_setup_error("cannot disable setgroups in user namespace").caused_by(error),
            );
        }
        write_proc_file(b"/proc/self/uid_map\0", &self.uid_map).map_err(|error| {
            sandbox_setup_error("cannot install user namespace UID map").caused_by(error)
        })?;
        write_proc_file(b"/proc/self/gid_map\0", &self.gid_map).map_err(|error| {
            sandbox_setup_error("cannot install user namespace GID map").caused_by(error)
        })?;
        if unsafe { libc::setresgid(0, 0, 0) } != 0 || unsafe { libc::setresuid(0, 0, 0) } != 0 {
            return Err(sandbox_setup_error("cannot enter mapped sandbox identity")
                .caused_by(std::io::Error::last_os_error()));
        }
        let mut flags =
            libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWUTS | libc::CLONE_NEWIPC;
        if self.sandbox.network == SandboxNetwork::Deny {
            flags |= libc::CLONE_NEWNET;
        }
        if unsafe { libc::unshare(flags) } != 0 {
            return Err(
                sandbox_setup_error("cannot create mount/PID/network sandbox namespaces")
                    .caused_by(std::io::Error::last_os_error()),
            );
        }
        let hostname = b"rn-apk-sandbox";
        if unsafe { libc::sethostname(hostname.as_ptr().cast(), hostname.len()) } != 0 {
            return Err(sandbox_setup_error("cannot set sandbox hostname")
                .caused_by(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn mount_policy(&self) -> Result<()> {
        if unsafe {
            libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                (libc::MS_REC | libc::MS_PRIVATE) as libc::c_ulong,
                std::ptr::null(),
            )
        } != 0
        {
            return Err(sandbox_setup_error("cannot make sandbox mounts private")
                .caused_by(std::io::Error::last_os_error()));
        }
        for path in &self.read_only {
            bind_mount(path, true)?;
        }
        for path in &self.writable {
            bind_mount(path, false)?;
        }
        let tmpfs_options = c"mode=700,size=67108864";
        if unsafe {
            libc::mount(
                c"tmpfs".as_ptr(),
                self.home.as_ptr(),
                c"tmpfs".as_ptr(),
                (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong,
                tmpfs_options.as_ptr().cast(),
            )
        } != 0
        {
            return Err(sandbox_setup_error("cannot mount synthetic sandbox home")
                .caused_by(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    fn namespace_init(&self) -> Result<u8> {
        if unsafe {
            libc::mount(
                c"proc".as_ptr(),
                c"/proc".as_ptr(),
                c"proc".as_ptr(),
                (libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC) as libc::c_ulong,
                c"hidepid=2".as_ptr().cast(),
            )
        } != 0
        {
            return Err(sandbox_setup_error("cannot mount isolated /proc")
                .caused_by(std::io::Error::last_os_error()));
        }
        apply_landlock(self)?;
        apply_seccomp()?;
        let target = unsafe { libc::fork() };
        if target < 0 {
            return Err(sandbox_setup_error("cannot fork sandbox target")
                .caused_by(std::io::Error::last_os_error()));
        }
        if target == 0 {
            self.exec_target();
        }
        wait_for(target)
    }

    fn exec_target(&self) -> ! {
        unsafe {
            libc::umask(0o077);
            if libc::chdir(self.cwd.as_ptr()) != 0 {
                child_message("cannot enter sandbox cwd");
                libc::_exit(126);
            }
            let argv: Vec<*const libc::c_char> = self
                .argv
                .iter()
                .map(|value| value.as_ptr())
                .chain(std::iter::once(std::ptr::null()))
                .collect();
            let envp: Vec<*const libc::c_char> = self
                .envp
                .iter()
                .map(|value| value.as_ptr())
                .chain(std::iter::once(std::ptr::null()))
                .collect();
            libc::execve(self.program.as_ptr(), argv.as_ptr(), envp.as_ptr());
            child_message("cannot exec sandbox target");
            libc::_exit(126);
        }
    }
}

#[cfg(target_os = "linux")]
fn apply_landlock(prepared: &PreparedInvocation) -> Result<()> {
    let abi = query_landlock_abi().unwrap_or(0);
    if abi < 3 {
        return Err(sandbox_setup_error("Landlock ABI 3 is required"));
    }
    let handled = landlock_read_access(abi) | landlock_write_access(abi);
    let attr = LandlockRulesetAttr {
        handled_access_fs: handled,
    };
    let ruleset_fd = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            (&raw const attr).cast::<libc::c_void>(),
            std::mem::size_of::<LandlockRulesetAttr>(),
            0_u32,
        ) as libc::c_int
    };
    if ruleset_fd < 0 {
        return Err(sandbox_setup_error("cannot create Landlock ruleset")
            .caused_by(std::io::Error::last_os_error()));
    }
    let add_result = (|| -> Result<()> {
        for path in &prepared.read_only {
            add_landlock_path(ruleset_fd, path, landlock_read_access(abi))?;
        }
        for path in &prepared.writable {
            add_landlock_path(ruleset_fd, path, landlock_write_access(abi))?;
        }
        add_landlock_path(ruleset_fd, &prepared.home, landlock_write_access(abi))?;
        add_landlock_path(ruleset_fd, c"/proc", landlock_read_access(abi))?;
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
            return Err(sandbox_setup_error("cannot enable no_new_privs")
                .caused_by(std::io::Error::last_os_error()));
        }
        if unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset_fd, 0_u32) } != 0 {
            return Err(sandbox_setup_error("cannot enforce Landlock ruleset")
                .caused_by(std::io::Error::last_os_error()));
        }
        Ok(())
    })();
    unsafe { libc::close(ruleset_fd) };
    add_result
}

#[cfg(target_os = "linux")]
fn add_landlock_path(ruleset_fd: libc::c_int, path: &CStr, access: u64) -> Result<()> {
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(sandbox_setup_error("cannot open a Landlock policy root")
            .caused_by(std::io::Error::last_os_error()));
    }
    let attr = LandlockPathBeneathAttr {
        allowed_access: access,
        parent_fd: fd,
        reserved: 0,
    };
    let result = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset_fd,
            LANDLOCK_RULE_PATH_BENEATH,
            (&raw const attr).cast::<libc::c_void>(),
            0_u32,
        )
    };
    unsafe { libc::close(fd) };
    if result != 0 {
        return Err(sandbox_setup_error("cannot add a Landlock path rule")
            .caused_by(std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn apply_seccomp() -> Result<()> {
    let mut filters = vec![
        bpf_stmt(BPF_LD | BPF_W | BPF_ABS, 4),
        bpf_jump(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH, 1, 0),
        bpf_stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
        bpf_stmt(BPF_LD | BPF_W | BPF_ABS, 0),
    ];
    for syscall in forbidden_syscalls() {
        filters.push(bpf_jump(BPF_JMP | BPF_JEQ | BPF_K, syscall, 0, 1));
        filters.push(bpf_stmt(
            BPF_RET | BPF_K,
            SECCOMP_RET_ERRNO | libc::EPERM as u32,
        ));
    }
    filters.push(bpf_stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));
    let mut program = libc::sock_fprog {
        len: u16::try_from(filters.len()).map_err(|_| {
            sandbox_setup_error("seccomp program exceeds the kernel instruction limit")
        })?,
        filter: filters.as_mut_ptr(),
    };
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(
            sandbox_setup_error("cannot enable no_new_privs for seccomp")
                .caused_by(std::io::Error::last_os_error()),
        );
    }
    if unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            SECCOMP_SET_MODE_FILTER,
            0_u32,
            (&raw mut program).cast::<libc::c_void>(),
        )
    } != 0
    {
        return Err(sandbox_setup_error("cannot install seccomp filter")
            .caused_by(std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn forbidden_syscalls() -> Vec<u32> {
    vec![
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_ptrace,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
        libc::SYS_reboot,
        libc::SYS_swapon,
        libc::SYS_swapoff,
        libc::SYS_open_by_handle_at,
    ]
    .into_iter()
    .filter_map(|value| u32::try_from(value).ok())
    .collect()
}

#[cfg(target_os = "linux")]
fn bpf_stmt(code: u16, value: u32) -> libc::sock_filter {
    libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k: value,
    }
}

#[cfg(target_os = "linux")]
fn bpf_jump(code: u16, value: u32, yes: u8, no: u8) -> libc::sock_filter {
    libc::sock_filter {
        code,
        jt: yes,
        jf: no,
        k: value,
    }
}

#[cfg(target_os = "linux")]
fn bind_mount(path: &CStr, read_only: bool) -> Result<()> {
    if unsafe {
        libc::mount(
            path.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            (libc::MS_BIND | libc::MS_REC) as libc::c_ulong,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(sandbox_setup_error("cannot create sandbox bind mount")
            .caused_by(std::io::Error::last_os_error()));
    }
    let mut flags = libc::MS_BIND | libc::MS_REMOUNT | libc::MS_NOSUID | libc::MS_NODEV;
    if read_only {
        flags |= libc::MS_RDONLY;
    }
    if unsafe {
        libc::mount(
            std::ptr::null(),
            path.as_ptr(),
            std::ptr::null(),
            flags as libc::c_ulong,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(
            sandbox_setup_error("cannot apply sandbox mount permissions")
                .caused_by(std::io::Error::last_os_error()),
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn write_proc_file(path: &'static [u8], body: &[u8]) -> std::io::Result<()> {
    let fd = unsafe { libc::open(path.as_ptr().cast(), libc::O_WRONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut offset = 0;
    while offset < body.len() {
        let written =
            unsafe { libc::write(fd, body[offset..].as_ptr().cast(), body.len() - offset) };
        if written < 0 {
            let error = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        offset += written as usize;
    }
    unsafe { libc::close(fd) };
    Ok(())
}

#[cfg(target_os = "linux")]
fn wait_for(pid: libc::pid_t) -> Result<u8> {
    let mut status = 0;
    loop {
        let result = unsafe { libc::waitpid(pid, &raw mut status, 0) };
        if result == pid {
            break;
        }
        if result < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(sandbox_setup_error("cannot wait for sandbox process")
            .caused_by(std::io::Error::last_os_error()));
    }
    if libc::WIFEXITED(status) {
        return Ok(libc::WEXITSTATUS(status) as u8);
    }
    if libc::WIFSIGNALED(status) {
        return Ok(128_u8.saturating_add(libc::WTERMSIG(status) as u8));
    }
    Ok(126)
}

#[cfg(target_os = "linux")]
fn child_setup_failure(error: &RnApkError) -> ! {
    let json = serde_json::to_string(error).unwrap_or_else(|_| {
        "{\"id\":\"SANDBOX_SETUP_FAILED\",\"summary\":\"sandbox setup failed\"}".into()
    });
    child_message(&format!("{SANDBOX_ERROR_MARKER}{json}"));
    unsafe { libc::_exit(i32::from(SANDBOX_SETUP_EXIT)) }
}

#[cfg(target_os = "linux")]
fn child_message(message: &str) {
    let _ = unsafe { libc::write(libc::STDERR_FILENO, message.as_ptr().cast(), message.len()) };
    let _ = unsafe { libc::write(libc::STDERR_FILENO, b"\n".as_ptr().cast(), 1) };
}

#[repr(C)]
struct LandlockRulesetAttr {
    handled_access_fs: u64,
}

#[repr(C)]
struct LandlockPathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
    reserved: u32,
}

fn landlock_read_access(_abi: u32) -> u64 {
    LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR
}

fn landlock_write_access(abi: u32) -> u64 {
    let mut access = landlock_read_access(abi)
        | LANDLOCK_ACCESS_FS_WRITE_FILE
        | LANDLOCK_ACCESS_FS_REMOVE_DIR
        | LANDLOCK_ACCESS_FS_REMOVE_FILE
        | LANDLOCK_ACCESS_FS_MAKE_CHAR
        | LANDLOCK_ACCESS_FS_MAKE_DIR
        | LANDLOCK_ACCESS_FS_MAKE_REG
        | LANDLOCK_ACCESS_FS_MAKE_SOCK
        | LANDLOCK_ACCESS_FS_MAKE_FIFO
        | LANDLOCK_ACCESS_FS_MAKE_BLOCK
        | LANDLOCK_ACCESS_FS_MAKE_SYM;
    if abi >= 2 {
        access |= LANDLOCK_ACCESS_FS_REFER;
    }
    if abi >= 3 {
        access |= LANDLOCK_ACCESS_FS_TRUNCATE;
    }
    access
}

fn query_landlock_abi() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let abi = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<libc::c_void>(),
                0_usize,
                LANDLOCK_CREATE_RULESET_VERSION,
            )
        };
        u32::try_from(abi).ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn namespace_exists(name: &str) -> bool {
    Path::new("/proc/self/ns").join(name).exists()
}

fn user_namespaces_enabled() -> bool {
    match std::fs::read_to_string("/proc/sys/user/max_user_namespaces") {
        Ok(value) => value.trim().parse::<u64>().is_ok_and(|value| value > 0),
        Err(_) => true,
    }
}

fn canonical_roots(roots: impl IntoIterator<Item = PathBuf>, label: &str) -> Result<Vec<PathBuf>> {
    let mut unique = BTreeSet::new();
    for root in roots {
        unique.insert(canonical_root(&root, label)?);
    }
    Ok(unique.into_iter().collect())
}

fn canonical_root(path: &Path, label: &str) -> Result<PathBuf> {
    if !path.is_absolute() || path.parent().is_none() || path == Path::new("/") {
        return Err(sandbox_policy_error(format!(
            "sandbox {label} must be a specific absolute path: {}",
            path.display()
        )));
    }
    path.canonicalize().map_err(|error| {
        sandbox_policy_error(format!(
            "cannot resolve sandbox {label}: {}",
            path.display()
        ))
        .caused_by(error)
    })
}

fn cstring(bytes: &[u8], label: &str) -> Result<CString> {
    CString::new(bytes)
        .map_err(|_| sandbox_protocol_error(format!("sandbox {label} contains a NUL byte")))
}

fn sandbox_policy_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(ErrorId::SandboxPolicyInvalid, ErrorCategory::Host, summary)
}

fn sandbox_protocol_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(
        ErrorId::SandboxProtocolInvalid,
        ErrorCategory::Host,
        summary,
    )
}

fn sandbox_setup_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(ErrorId::SandboxSetupFailed, ErrorCategory::Host, summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_policy_rejects_implicit_or_broad_roots() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        assert_eq!(
            StrictSandbox::new(
                SandboxPhase::Build,
                SandboxNetwork::Deny,
                [PathBuf::from("/")],
                [temp.path().to_path_buf()],
                home,
            )
            .unwrap_err()
            .id,
            ErrorId::SandboxPolicyInvalid
        );
    }

    #[test]
    fn invocation_round_trip_preserves_non_utf8_arguments() {
        let temp = tempfile::tempdir().unwrap();
        let read = temp.path().join("read");
        let write = temp.path().join("write");
        let home = write.join("home");
        std::fs::create_dir(&read).unwrap();
        std::fs::create_dir(&write).unwrap();
        std::fs::create_dir(&home).unwrap();
        let program = read.join("tool");
        std::fs::write(&program, b"tool").unwrap();
        let sandbox = StrictSandbox::new(
            SandboxPhase::Build,
            SandboxNetwork::Deny,
            [read],
            [write.clone()],
            home,
        )
        .unwrap();
        let argument = OsString::from_vec(vec![b'a', 0xff, b'z']);
        let invocation = SandboxInvocation::new(
            sandbox,
            &program,
            std::slice::from_ref(&argument),
            &write,
            [(OsString::from("A"), OsString::from("B"))],
        )
        .unwrap();
        let decoded: SandboxInvocation =
            serde_json::from_slice(&invocation.encode().unwrap()).unwrap();
        assert_eq!(decoded.args[0].0, argument.as_bytes());
        decoded.validate().unwrap();
    }

    #[test]
    fn capability_report_never_claims_non_linux_strict_support() {
        let capabilities = SandboxCapabilities::detect();
        assert_eq!(capabilities.schema, "rn-apk.sandbox-capabilities/v1");
        if !capabilities.linux {
            assert_eq!(
                capabilities
                    .require_strict(SandboxNetwork::Deny)
                    .unwrap_err()
                    .id,
                ErrorId::SandboxUnavailable
            );
        }
    }
}
