use rn_apk_core::config::SandboxPolicy;
use rn_apk_core::error::Result;
use rn_apk_core::process::{ProcessRunner, explicit_network_read_roots};
use rn_apk_core::sandbox::{SandboxNetwork, SandboxPhase, StrictSandbox};
use rn_apk_project::snapshot::SourceSnapshot;
use rn_apk_store::toolchain::ResolvedToolchain;
use std::fs;
use std::path::{Path, PathBuf};

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_runner(
    policy: SandboxPolicy,
    phase: SandboxPhase,
    network: SandboxNetwork,
    immutable: &SourceSnapshot,
    toolchain: &ResolvedToolchain,
    work: &Path,
    extra_read_only: impl IntoIterator<Item = PathBuf>,
    extra_writable: impl IntoIterator<Item = PathBuf>,
) -> Result<ProcessRunner> {
    if policy != SandboxPolicy::Strict {
        return Ok(ProcessRunner::default());
    }
    let mut read_only = vec![immutable.root.clone(), toolchain.view.clone()];
    read_only.extend(toolchain.layers.iter().map(|layer| layer.payload.clone()));
    read_only.extend(extra_read_only);
    read_only.extend(explicit_network_read_roots()?);
    let mut writable = vec![work.to_path_buf()];
    for path in extra_writable {
        fs::create_dir_all(&path).map_err(|error| {
            rn_apk_core::RnApkError::io("cannot create strict sandbox writable root", error)
        })?;
        writable.push(path);
    }
    let home = work.join("sandbox-home").join(phase_name(phase));
    fs::create_dir_all(&home)
        .map_err(|error| rn_apk_core::RnApkError::io("cannot create strict sandbox home", error))?;
    Ok(ProcessRunner::default().strict(StrictSandbox::new(
        phase, network, read_only, writable, home,
    )?))
}

pub(crate) fn signing_runner(
    policy: SandboxPolicy,
    read_only: impl IntoIterator<Item = PathBuf>,
    signing_directory: &Path,
) -> Result<ProcessRunner> {
    if policy != SandboxPolicy::Strict {
        return Ok(ProcessRunner::default());
    }
    let home = signing_directory.join("home");
    fs::create_dir_all(&home).map_err(|error| {
        rn_apk_core::RnApkError::io("cannot create signing sandbox home", error)
    })?;
    Ok(ProcessRunner::default().strict(StrictSandbox::new(
        SandboxPhase::Signing,
        SandboxNetwork::Deny,
        read_only,
        [signing_directory.to_path_buf()],
        home,
    )?))
}

pub(crate) fn signing_identity_runner(
    policy: SandboxPolicy,
    read_only: impl IntoIterator<Item = PathBuf>,
    signing_directory: &Path,
    identity_root: &Path,
) -> Result<ProcessRunner> {
    if policy != SandboxPolicy::Strict {
        return Ok(ProcessRunner::default());
    }
    let home = signing_directory.join("identity-home");
    fs::create_dir_all(&home).map_err(|error| {
        rn_apk_core::RnApkError::io("cannot create identity sandbox home", error)
    })?;
    Ok(ProcessRunner::default().strict(StrictSandbox::new(
        SandboxPhase::Signing,
        SandboxNetwork::Deny,
        read_only,
        [signing_directory.to_path_buf(), identity_root.to_path_buf()],
        home,
    )?))
}

fn phase_name(phase: SandboxPhase) -> &'static str {
    match phase {
        SandboxPhase::ToolSmoke => "tool-smoke",
        SandboxPhase::Dependencies => "dependencies",
        SandboxPhase::Build => "build",
        SandboxPhase::Signing => "signing",
        SandboxPhase::Verification => "verification",
    }
}
