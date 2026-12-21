use crate::archive::sha256_file;
use crate::catalog::ArchiveSource;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::fault::{FaultInjector, FaultPoint, NoFault};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone)]
pub struct FetchPolicy {
    pub allowed_hosts: BTreeSet<String>,
    pub allow_file_urls: bool,
    pub allow_http_loopback: bool,
    pub offline: bool,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
}

impl Default for FetchPolicy {
    fn default() -> Self {
        Self {
            allowed_hosts: BTreeSet::new(),
            allow_file_urls: false,
            allow_http_loopback: false,
            offline: false,
            connect_timeout: Duration::from_secs(20),
            request_timeout: Duration::from_secs(30 * 60),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Downloader {
    policy: FetchPolicy,
}

impl Downloader {
    pub fn new(policy: FetchPolicy) -> Self {
        Self { policy }
    }

    pub fn fetch(&self, source: &ArchiveSource, downloads_dir: &Path) -> Result<PathBuf> {
        self.fetch_with_faults(source, downloads_dir, &NoFault)
    }

    pub fn fetch_with_faults(
        &self,
        source: &ArchiveSource,
        downloads_dir: &Path,
        faults: &dyn FaultInjector,
    ) -> Result<PathBuf> {
        let url = Url::parse(&source.url).map_err(|error| {
            RnApkError::new(
                ErrorId::DownloadPolicyDenied,
                ErrorCategory::Toolchain,
                "artifact URL is invalid",
            )
            .caused_by(error)
        })?;
        self.validate_url(&url)?;
        fs::create_dir_all(downloads_dir)
            .map_err(|error| RnApkError::io("cannot create download cache", error))?;
        let destination =
            downloads_dir.join(format!("{}.archive", source.sha256.to_ascii_lowercase()));
        if destination.exists() {
            match verify_download(&destination, source) {
                Ok(()) => return Ok(destination),
                Err(error) if self.policy.offline => return Err(error),
                Err(_) => fs::remove_file(&destination).map_err(|error| {
                    RnApkError::io("cannot remove corrupt cached download", error)
                })?,
            }
        }
        if self.policy.offline && matches!(url.scheme(), "http" | "https") {
            return Err(RnApkError::new(
                ErrorId::DownloadPolicyDenied,
                ErrorCategory::Toolchain,
                format!("offline mode has no cached artifact for {}", source.sha256),
            ));
        }
        let mut temporary = tempfile::Builder::new()
            .prefix(&format!(
                ".{}.partial-",
                &source.sha256[..source.sha256.len().min(12)]
            ))
            .tempfile_in(downloads_dir)
            .map_err(|error| RnApkError::io("cannot create partial download", error))?;
        match url.scheme() {
            "file" => {
                let path = url.to_file_path().map_err(|_| {
                    RnApkError::new(
                        ErrorId::DownloadPolicyDenied,
                        ErrorCategory::Toolchain,
                        "file URL does not map to a local path",
                    )
                })?;
                let file = File::open(path)
                    .map_err(|error| RnApkError::io("cannot open local artifact", error))?;
                copy_limited(file, &mut temporary, source.size)?;
            }
            "https" | "http" => self.fetch_http(&url, temporary.as_file_mut(), source)?,
            scheme => {
                return Err(RnApkError::new(
                    ErrorId::DownloadPolicyDenied,
                    ErrorCategory::Toolchain,
                    format!("artifact URL scheme {scheme} is forbidden"),
                ));
            }
        }
        faults.hit(FaultPoint::DownloadBoundary)?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| RnApkError::io("cannot sync completed download", error))?;
        verify_download(temporary.path(), source)?;
        temporary
            .persist(&destination)
            .map_err(|error| RnApkError::io("cannot publish verified download", error.error))?;
        File::open(downloads_dir)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| RnApkError::io("cannot sync download cache", error))?;
        Ok(destination)
    }

    fn fetch_http(&self, url: &Url, output: &mut File, source: &ArchiveSource) -> Result<()> {
        let policy = self.source_policy(url, source)?;
        let redirect_policy = policy.clone();
        let redirect = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            match validate_url_against_policy(attempt.url(), &redirect_policy) {
                Ok(()) => attempt.follow(),
                Err(_) => attempt.error("redirect target denied by rn-apk policy"),
            }
        });
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(self.policy.connect_timeout)
            .timeout(self.policy.request_timeout)
            .no_proxy()
            .redirect(redirect)
            .build()
            .map_err(|error| download_error("cannot initialize HTTPS client", error))?;
        let mut response = client
            .get(url.clone())
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|error| download_error("artifact request failed", error))?
            .error_for_status()
            .map_err(|error| download_error("artifact server returned an error", error))?;
        validate_url_against_policy(response.url(), &policy)?;
        if let Some(length) = response.content_length()
            && length != source.size
        {
            return Err(RnApkError::new(
                ErrorId::DownloadFailed,
                ErrorCategory::Toolchain,
                format!(
                    "artifact Content-Length is {length}; expected {}",
                    source.size
                ),
            ));
        }
        copy_limited(&mut response, output, source.size)
    }

    fn validate_url(&self, url: &Url) -> Result<()> {
        validate_url_against_policy(url, &self.policy)
    }

    fn source_policy(&self, initial: &Url, source: &ArchiveSource) -> Result<FetchPolicy> {
        let initial_host = initial
            .host_str()
            .ok_or_else(|| policy_error("artifact URL has no host"))?
            .to_ascii_lowercase();
        let mut allowed_hosts = BTreeSet::from([initial_host]);
        for host in &source.allowed_redirect_hosts {
            let host = host.to_ascii_lowercase();
            if !self.policy.allowed_hosts.contains(&host) {
                return Err(policy_error(format!(
                    "redirect host {host} is not enabled by the fetch policy"
                )));
            }
            allowed_hosts.insert(host);
        }
        Ok(FetchPolicy {
            allowed_hosts,
            ..self.policy.clone()
        })
    }
}

fn validate_url_against_policy(url: &Url, policy: &FetchPolicy) -> Result<()> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(policy_error("credentials in artifact URLs are forbidden"));
    }
    match url.scheme() {
        "file" if policy.allow_file_urls => Ok(()),
        "https" => validate_host(url, policy),
        "http" if policy.allow_http_loopback && is_loopback_host(url.host_str()) => {
            validate_host(url, policy)
        }
        "http" => Err(policy_error(
            "plain HTTP is forbidden for artifact downloads",
        )),
        scheme => Err(policy_error(format!("URL scheme {scheme} is not allowed"))),
    }
}

fn validate_host(url: &Url, policy: &FetchPolicy) -> Result<()> {
    let host = url
        .host_str()
        .ok_or_else(|| policy_error("artifact URL has no host"))?
        .to_ascii_lowercase();
    if !policy.allowed_hosts.contains(&host) {
        return Err(policy_error(format!(
            "artifact host {host} is not allowlisted"
        )));
    }
    Ok(())
}

fn is_loopback_host(host: Option<&str>) -> bool {
    match host {
        Some("localhost") => true,
        Some(value) => value
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback()),
        None => false,
    }
}

fn copy_limited(mut input: impl Read, mut output: impl Write, expected_size: u64) -> Result<()> {
    let mut written = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|error| download_error("artifact transfer was interrupted", error))?;
        if read == 0 {
            break;
        }
        written = written.checked_add(read as u64).ok_or_else(|| {
            RnApkError::new(
                ErrorId::DownloadTooLarge,
                ErrorCategory::Toolchain,
                "artifact byte count overflow",
            )
        })?;
        if written > expected_size {
            return Err(RnApkError::new(
                ErrorId::DownloadTooLarge,
                ErrorCategory::Toolchain,
                "artifact exceeded its signed size",
            ));
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| RnApkError::io("cannot write partial download", error))?;
    }
    if written != expected_size {
        return Err(RnApkError::new(
            ErrorId::DownloadFailed,
            ErrorCategory::Toolchain,
            format!("artifact was truncated at {written} bytes; expected {expected_size}"),
        ));
    }
    Ok(())
}

fn verify_download(path: &Path, source: &ArchiveSource) -> Result<()> {
    let size = fs::metadata(path)
        .map_err(|error| RnApkError::io("cannot inspect downloaded artifact", error))?
        .len();
    if size != source.size {
        return Err(RnApkError::new(
            ErrorId::DownloadFailed,
            ErrorCategory::Toolchain,
            format!(
                "downloaded artifact size is {size}; expected {}",
                source.size
            ),
        ));
    }
    let actual = sha256_file(path)?;
    if actual != source.sha256.to_ascii_lowercase() {
        return Err(RnApkError::new(
            ErrorId::DigestMismatch,
            ErrorCategory::Toolchain,
            "downloaded artifact SHA-256 does not match its signed manifest",
        ));
    }
    Ok(())
}

fn policy_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(
        ErrorId::DownloadPolicyDenied,
        ErrorCategory::Toolchain,
        summary,
    )
}

fn download_error(summary: impl Into<String>, error: impl std::fmt::Display) -> RnApkError {
    RnApkError::new(ErrorId::DownloadFailed, ErrorCategory::Toolchain, summary).caused_by(error)
}

pub fn digest_reader(mut reader: impl Read) -> Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| RnApkError::io("cannot hash stream", error))?;
        if read == 0 {
            break;
        }
        size = size.saturating_add(read as u64);
        hasher.update(&buffer[..read]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::digest_bytes;
    use crate::catalog::ArchiveFormat;
    use rn_apk_core::fault::ScriptedFault;
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn truncated_response_leaves_no_valid_download() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nab")
                .unwrap();
        });
        let source = ArchiveSource {
            url: format!("http://{address}/layer"),
            sha256: digest_bytes(b"abcd"),
            size: 4,
            format: ArchiveFormat::Zip,
            allowed_redirect_hosts: Vec::new(),
        };
        let directory = tempfile::tempdir().unwrap();
        let downloader = Downloader::new(FetchPolicy {
            allowed_hosts: BTreeSet::from(["127.0.0.1".into()]),
            allow_http_loopback: true,
            ..FetchPolicy::default()
        });
        assert_eq!(
            downloader.fetch(&source, directory.path()).unwrap_err().id,
            ErrorId::DownloadFailed
        );
        server.join().unwrap();
        assert!(fs::read_dir(directory.path()).unwrap().next().is_none());
    }

    #[test]
    fn local_file_requires_explicit_policy_and_digest() {
        let input = tempfile::NamedTempFile::new().unwrap();
        fs::write(input.path(), b"archive").unwrap();
        let source = ArchiveSource {
            url: Url::from_file_path(input.path()).unwrap().to_string(),
            sha256: digest_bytes(b"archive"),
            size: 7,
            format: ArchiveFormat::Zip,
            allowed_redirect_hosts: Vec::new(),
        };
        let output = tempfile::tempdir().unwrap();
        assert_eq!(
            Downloader::new(FetchPolicy::default())
                .fetch(&source, output.path())
                .unwrap_err()
                .id,
            ErrorId::DownloadPolicyDenied
        );
        let path = Downloader::new(FetchPolicy {
            allow_file_urls: true,
            ..FetchPolicy::default()
        })
        .fetch(&source, output.path())
        .unwrap();
        assert_eq!(sha256_file(&path).unwrap(), source.sha256);
    }

    #[test]
    fn offline_mode_never_attempts_a_missing_network_artifact() {
        let source = ArchiveSource {
            url: "https://example.invalid/layer.zip".into(),
            sha256: "a".repeat(64),
            size: 1,
            format: ArchiveFormat::Zip,
            allowed_redirect_hosts: Vec::new(),
        };
        let output = tempfile::tempdir().unwrap();
        let error = Downloader::new(FetchPolicy {
            allowed_hosts: BTreeSet::from(["example.invalid".into()]),
            offline: true,
            ..FetchPolicy::default()
        })
        .fetch(&source, output.path())
        .unwrap_err();
        assert_eq!(error.id, ErrorId::DownloadPolicyDenied);
        assert!(fs::read_dir(output.path()).unwrap().next().is_none());
    }

    #[test]
    fn injected_archive_boundary_failure_leaves_no_cached_download() {
        let input = tempfile::NamedTempFile::new().unwrap();
        fs::write(input.path(), b"archive").unwrap();
        let source = ArchiveSource {
            url: Url::from_file_path(input.path()).unwrap().to_string(),
            sha256: digest_bytes(b"archive"),
            size: 7,
            format: ArchiveFormat::Zip,
            allowed_redirect_hosts: Vec::new(),
        };
        let output = tempfile::tempdir().unwrap();
        let error = Downloader::new(FetchPolicy {
            allow_file_urls: true,
            ..FetchPolicy::default()
        })
        .fetch_with_faults(
            &source,
            output.path(),
            &ScriptedFault::once([FaultPoint::DownloadBoundary]),
        )
        .unwrap_err();
        assert_eq!(error.id, ErrorId::FaultInjected);
        assert!(fs::read_dir(output.path()).unwrap().next().is_none());
    }
}
