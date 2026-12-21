use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use fs2::FileExt;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_store::archive::sha256_file;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const RELEASE_DOMAIN: &[u8] = b"rn-apk.launcher-release/v1\0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LauncherArtifact {
    pub platform: String,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LauncherRelease {
    pub schema: String,
    pub product: String,
    pub version: String,
    pub sequence: u64,
    pub issued_at_unix: u64,
    pub valid_until_unix: u64,
    pub catalog_trust_sha256: String,
    pub minimum_catalog_sequence: u64,
    pub sbom_sha256: String,
    pub artifacts: Vec<LauncherArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseSignature {
    pub key_id: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedLauncherRelease {
    pub payload: LauncherRelease,
    pub signatures: Vec<ReleaseSignature>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LauncherTrustRoot {
    pub schema: String,
    pub root_id: String,
    pub minimum_sequence: u64,
    pub threshold: u8,
    pub keys: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct LauncherReleaseVerifier {
    trust: LauncherTrustRoot,
}

impl LauncherReleaseVerifier {
    pub fn new(trust: LauncherTrustRoot) -> Result<Self> {
        if trust.schema != "rn-apk.launcher-trust/v1"
            || trust.root_id.is_empty()
            || trust.keys.is_empty()
            || trust.threshold == 0
            || usize::from(trust.threshold) > trust.keys.len()
            || trust
                .keys
                .iter()
                .any(|(id, key)| id.is_empty() || verifying_key(key).is_err())
        {
            return Err(release_error(
                ErrorId::ReleaseManifestInvalid,
                "launcher release trust root is invalid",
            ));
        }
        Ok(Self { trust })
    }

    pub fn verify(&self, signed: &SignedLauncherRelease, now_unix: u64) -> Result<LauncherRelease> {
        validate_release(&signed.payload, &self.trust, now_unix)?;
        let message = launcher_release_signing_bytes(&signed.payload)?;
        let mut valid = BTreeSet::new();
        for candidate in &signed.signatures {
            if valid.contains(&candidate.key_id) {
                continue;
            }
            let Some(encoded_key) = self.trust.keys.get(&candidate.key_id) else {
                continue;
            };
            let key = verifying_key(encoded_key)?;
            let signature = signature(&candidate.signature)?;
            if key.verify(&message, &signature).is_ok() {
                valid.insert(candidate.key_id.clone());
            }
        }
        if valid.len() < usize::from(self.trust.threshold) {
            return Err(release_error(
                ErrorId::ReleaseSignatureInvalid,
                format!(
                    "launcher release has {} valid signer(s); {} required",
                    valid.len(),
                    self.trust.threshold
                ),
            ));
        }
        Ok(signed.payload.clone())
    }

    pub fn verify_artifact(
        &self,
        release: &LauncherRelease,
        platform: &str,
        path: &Path,
    ) -> Result<LauncherArtifact> {
        let mut candidates = release
            .artifacts
            .iter()
            .filter(|artifact| artifact.platform == platform);
        let artifact = candidates.next().ok_or_else(|| {
            release_error(
                ErrorId::ReleaseManifestInvalid,
                format!("launcher release has no artifact for {platform}"),
            )
        })?;
        if candidates.next().is_some() {
            return Err(release_error(
                ErrorId::ReleaseManifestInvalid,
                format!("launcher release repeats platform {platform}"),
            ));
        }
        let metadata = std::fs::metadata(path).map_err(|error| {
            release_error(
                ErrorId::ReleaseManifestInvalid,
                format!("launcher artifact is missing: {}", path.display()),
            )
            .caused_by(error)
        })?;
        if !metadata.is_file()
            || metadata.len() != artifact.size
            || path.file_name().and_then(|name| name.to_str()) != Some(&artifact.filename)
            || sha256_file(path)? != artifact.sha256
        {
            return Err(release_error(
                ErrorId::ReleaseManifestInvalid,
                "launcher artifact differs from the signed release manifest",
            ));
        }
        Ok(artifact.clone())
    }

    pub fn trust_fingerprint(&self) -> Result<String> {
        let bytes = serde_json::to_vec(&self.trust).map_err(|error| {
            release_error(
                ErrorId::Serialization,
                "cannot serialize launcher release trust root",
            )
            .caused_by(error)
        })?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LauncherSequenceState {
    schema: String,
    highest_sequence: u64,
}

#[derive(Debug, Clone)]
pub struct LauncherSequenceStore {
    root: PathBuf,
}

impl LauncherSequenceStore {
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self> {
        let root = data_root.as_ref().join("launcher-release-state");
        fs::create_dir_all(&root)
            .map_err(|error| RnApkError::io("cannot create launcher release state", error))?;
        Ok(Self { root })
    }

    pub fn verify_and_record(
        &self,
        verifier: &LauncherReleaseVerifier,
        signed: &SignedLauncherRelease,
        now_unix: u64,
    ) -> Result<LauncherRelease> {
        let release = verifier.verify(signed, now_unix)?;
        let fingerprint = verifier.trust_fingerprint()?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join(format!("{fingerprint}.lock")))
            .map_err(|error| RnApkError::io("cannot open launcher sequence lock", error))?;
        lock.lock_exclusive()
            .map_err(|error| RnApkError::io("cannot lock launcher sequence state", error))?;
        let path = self.root.join(format!("{fingerprint}.json"));
        let previous = match fs::read(&path) {
            Ok(bytes) => {
                let state: LauncherSequenceState =
                    serde_json::from_slice(&bytes).map_err(|error| {
                        release_error(
                            ErrorId::ReleaseManifestInvalid,
                            "local launcher sequence state is invalid",
                        )
                        .caused_by(error)
                    })?;
                if state.schema != "rn-apk.launcher-sequence/v1" {
                    return Err(release_error(
                        ErrorId::ReleaseManifestInvalid,
                        "local launcher sequence state has an unsupported schema",
                    ));
                }
                Some(state.highest_sequence)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(RnApkError::io("cannot read launcher sequence state", error));
            }
        };
        if previous.is_some_and(|sequence| release.sequence < sequence) {
            return Err(release_error(
                ErrorId::ReleaseDowngrade,
                format!(
                    "launcher release sequence {} is below locally observed sequence {}",
                    release.sequence,
                    previous.unwrap_or_default()
                ),
            ));
        }
        if previous.is_none_or(|sequence| release.sequence > sequence) {
            let state = LauncherSequenceState {
                schema: "rn-apk.launcher-sequence/v1".into(),
                highest_sequence: release.sequence,
            };
            let mut temporary = tempfile::NamedTempFile::new_in(&self.root).map_err(|error| {
                RnApkError::io("cannot create launcher sequence staging file", error)
            })?;
            serde_json::to_writer_pretty(&mut temporary, &state).map_err(|error| {
                release_error(
                    ErrorId::Serialization,
                    "cannot serialize launcher sequence state",
                )
                .caused_by(error)
            })?;
            temporary
                .write_all(b"\n")
                .map_err(|error| RnApkError::io("cannot finish launcher sequence state", error))?;
            temporary
                .as_file()
                .sync_all()
                .map_err(|error| RnApkError::io("cannot sync launcher sequence state", error))?;
            temporary.persist(&path).map_err(|error| {
                RnApkError::io("cannot publish launcher sequence state", error.error)
            })?;
            File::open(&self.root)
                .and_then(|directory| directory.sync_all())
                .map_err(|error| RnApkError::io("cannot sync launcher release state", error))?;
        }
        drop(lock);
        Ok(release)
    }
}

pub fn launcher_release_signing_bytes(release: &LauncherRelease) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(release).map_err(|error| {
        release_error(
            ErrorId::Serialization,
            "cannot serialize launcher release for signing",
        )
        .caused_by(error)
    })?;
    let mut message = Vec::with_capacity(RELEASE_DOMAIN.len() + payload.len());
    message.extend_from_slice(RELEASE_DOMAIN);
    message.extend_from_slice(&payload);
    Ok(message)
}

fn validate_release(
    release: &LauncherRelease,
    trust: &LauncherTrustRoot,
    now_unix: u64,
) -> Result<()> {
    if release.schema != "rn-apk.launcher-release/v1"
        || release.product != "rn-apk"
        || release.version.is_empty()
        || release.sequence < trust.minimum_sequence
        || release.issued_at_unix > now_unix
        || release.valid_until_unix < now_unix
        || release.valid_until_unix < release.issued_at_unix
        || release.artifacts.is_empty()
    {
        return Err(release_error(
            ErrorId::ReleaseManifestInvalid,
            "launcher release schema, sequence, validity, or artifact set is invalid",
        ));
    }
    validate_digest(&release.catalog_trust_sha256)?;
    validate_digest(&release.sbom_sha256)?;
    let mut platforms = BTreeSet::new();
    let mut filenames = BTreeSet::new();
    for artifact in &release.artifacts {
        if artifact.platform.is_empty()
            || !artifact
                .platform
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            || artifact.filename.is_empty()
            || PathBuf::from(&artifact.filename)
                .file_name()
                .and_then(|name| name.to_str())
                != Some(&artifact.filename)
            || artifact.size == 0
            || !platforms.insert(&artifact.platform)
            || !filenames.insert(&artifact.filename)
        {
            return Err(release_error(
                ErrorId::ReleaseManifestInvalid,
                "launcher release contains an unsafe or duplicate artifact",
            ));
        }
        validate_digest(&artifact.sha256)?;
    }
    Ok(())
}

fn verifying_key(encoded: &str) -> Result<VerifyingKey> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| {
            release_error(
                ErrorId::ReleaseSignatureInvalid,
                "launcher public key is not valid base64",
            )
            .caused_by(error)
        })?;
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| {
        release_error(
            ErrorId::ReleaseSignatureInvalid,
            "launcher public key must contain exactly 32 bytes",
        )
    })?;
    VerifyingKey::from_bytes(&bytes).map_err(|error| {
        release_error(
            ErrorId::ReleaseSignatureInvalid,
            "launcher public key is invalid",
        )
        .caused_by(error)
    })
}

fn signature(encoded: &str) -> Result<Signature> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| {
            release_error(
                ErrorId::ReleaseSignatureInvalid,
                "launcher signature is not valid base64",
            )
            .caused_by(error)
        })?;
    Signature::from_slice(&bytes).map_err(|error| {
        release_error(
            ErrorId::ReleaseSignatureInvalid,
            "launcher signature has an invalid length",
        )
        .caused_by(error)
    })
}

fn validate_digest(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Err(release_error(
            ErrorId::ReleaseManifestInvalid,
            "release manifest contains an invalid SHA-256 digest",
        ))
    } else {
        Ok(())
    }
}

fn release_error(id: ErrorId, summary: impl Into<String>) -> RnApkError {
    RnApkError::new(id, ErrorCategory::Verification, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use ed25519_dalek::{Signer, SigningKey};
    use std::fs;

    fn fixture() -> (SignedLauncherRelease, LauncherTrustRoot, SigningKey) {
        let key = SigningKey::from_bytes(&[3_u8; 32]);
        let payload = LauncherRelease {
            schema: "rn-apk.launcher-release/v1".into(),
            product: "rn-apk".into(),
            version: "0.3.0".into(),
            sequence: 8,
            issued_at_unix: 900,
            valid_until_unix: 2_000,
            catalog_trust_sha256: "a".repeat(64),
            minimum_catalog_sequence: 10,
            sbom_sha256: "b".repeat(64),
            artifacts: vec![LauncherArtifact {
                platform: "linux-x86_64".into(),
                filename: "rn-apk".into(),
                sha256: "c".repeat(64),
                size: 4,
            }],
        };
        let signature = key.sign(&launcher_release_signing_bytes(&payload).unwrap());
        (
            SignedLauncherRelease {
                payload,
                signatures: vec![ReleaseSignature {
                    key_id: "release-1".into(),
                    signature: STANDARD.encode(signature.to_bytes()),
                }],
            },
            LauncherTrustRoot {
                schema: "rn-apk.launcher-trust/v1".into(),
                root_id: "production".into(),
                minimum_sequence: 8,
                threshold: 1,
                keys: BTreeMap::from([(
                    "release-1".into(),
                    STANDARD.encode(key.verifying_key().to_bytes()),
                )]),
            },
            key,
        )
    }

    #[test]
    fn verifies_release_threshold_and_rejects_mutation() {
        let (signed, trust, _) = fixture();
        let verifier = LauncherReleaseVerifier::new(trust).unwrap();
        verifier.verify(&signed, 1_000).unwrap();
        let mut altered = signed;
        altered.payload.version = "0.3.1".into();
        assert_eq!(
            verifier.verify(&altered, 1_000).unwrap_err().id,
            ErrorId::ReleaseSignatureInvalid
        );
    }

    #[test]
    fn verifies_exact_launcher_bytes() {
        let (mut signed, trust, key) = fixture();
        let temp = tempfile::tempdir().unwrap();
        let artifact = temp.path().join("rn-apk");
        fs::write(&artifact, b"test").unwrap();
        signed.payload.artifacts[0].sha256 = sha256_file(&artifact).unwrap();
        signed.signatures[0].signature = STANDARD.encode(
            key.sign(&launcher_release_signing_bytes(&signed.payload).unwrap())
                .to_bytes(),
        );
        let verifier = LauncherReleaseVerifier::new(trust).unwrap();
        let release = verifier.verify(&signed, 1_000).unwrap();
        verifier
            .verify_artifact(&release, "linux-x86_64", &artifact)
            .unwrap();
    }

    #[test]
    fn locally_observed_launcher_sequence_cannot_roll_back() {
        let (mut signed, trust, key) = fixture();
        let temp = tempfile::tempdir().unwrap();
        let state = LauncherSequenceStore::open(temp.path()).unwrap();
        let verifier = LauncherReleaseVerifier::new(trust).unwrap();
        signed.payload.sequence = 9;
        signed.signatures[0].signature = STANDARD.encode(
            key.sign(&launcher_release_signing_bytes(&signed.payload).unwrap())
                .to_bytes(),
        );
        state.verify_and_record(&verifier, &signed, 1_000).unwrap();
        signed.payload.sequence = 8;
        signed.signatures[0].signature = STANDARD.encode(
            key.sign(&launcher_release_signing_bytes(&signed.payload).unwrap())
                .to_bytes(),
        );
        assert_eq!(
            state
                .verify_and_record(&verifier, &signed, 1_000)
                .unwrap_err()
                .id,
            ErrorId::ReleaseDowngrade
        );
    }
}
