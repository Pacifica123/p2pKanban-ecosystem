//! Signing identities, official Android signing/alignment brokerage, verification,
//! and atomic APK publication.

use rn_apk_android::engine::validate_apk;
use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::fault::{FaultInjector, FaultPoint, NoFault};
use rn_apk_core::paths::{ExecutablePath, sanitize_artifact_name, validate_relative};
use rn_apk_core::process::{CancellationToken, CommandSpec, ProcessRunner};
use rn_apk_store::archive::sha256_file;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeystoreType {
    Jks,
    Pkcs12,
}

impl KeystoreType {
    fn keytool_name(self) -> &'static str {
        match self {
            Self::Jks => "JKS",
            Self::Pkcs12 => "PKCS12",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum IdentityMaterial {
    Keystore {
        keystore: PathBuf,
        store_type: KeystoreType,
        alias: String,
        secret_file: PathBuf,
    },
    Pkcs8X509 {
        private_key: PathBuf,
        certificate: PathBuf,
        #[serde(default)]
        secret_file: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SigningIdentity {
    pub schema: String,
    pub name: String,
    pub material: IdentityMaterial,
    #[serde(default)]
    pub certificate_sha256: Option<String>,
    pub development_only: bool,
}

#[derive(Debug, Clone)]
pub enum ResolvedIdentityMaterial {
    Keystore {
        keystore: PathBuf,
        store_type: KeystoreType,
        alias: String,
        password: String,
    },
    Pkcs8X509 {
        private_key: PathBuf,
        certificate: PathBuf,
        password: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct ResolvedIdentity {
    pub descriptor: SigningIdentity,
    pub material: ResolvedIdentityMaterial,
}

#[derive(Debug, Clone)]
pub struct IdentityStore {
    root: PathBuf,
}

impl IdentityStore {
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self> {
        let root = data_root.as_ref().join("signing/identities");
        fs::create_dir_all(&root)
            .map_err(|error| RnApkError::io("cannot create signing identity store", error))?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
            .map_err(|error| RnApkError::io("cannot protect signing identity store", error))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn list(&self) -> Result<Vec<SigningIdentity>> {
        let mut identities = Vec::new();
        for entry in fs::read_dir(&self.root)
            .map_err(|error| RnApkError::io("cannot list signing identities", error))?
        {
            let entry =
                entry.map_err(|error| RnApkError::io("cannot inspect signing identity", error))?;
            if entry
                .file_type()
                .map_err(|error| RnApkError::io("cannot inspect signing identity", error))?
                .is_dir()
            {
                identities.push(self.load_descriptor(&entry.file_name().to_string_lossy())?);
            }
        }
        identities.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(identities)
    }

    pub fn resolve(&self, name: &str) -> Result<ResolvedIdentity> {
        validate_identity_name(name)?;
        let descriptor = self.load_descriptor(name)?;
        let root = self.root.join(name).canonicalize().map_err(|error| {
            signing_error(
                ErrorId::SigningIdentityInvalid,
                format!("cannot resolve signing identity {name}"),
            )
            .caused_by(error)
        })?;
        let material = match &descriptor.material {
            IdentityMaterial::Keystore {
                keystore,
                store_type,
                alias,
                secret_file,
            } => ResolvedIdentityMaterial::Keystore {
                keystore: identity_file(&root, keystore, false)?,
                store_type: *store_type,
                alias: alias.clone(),
                password: read_secret(&identity_file(&root, secret_file, true)?)?,
            },
            IdentityMaterial::Pkcs8X509 {
                private_key,
                certificate,
                secret_file,
            } => ResolvedIdentityMaterial::Pkcs8X509 {
                private_key: identity_file(&root, private_key, true)?,
                certificate: identity_file(&root, certificate, false)?,
                password: secret_file
                    .as_ref()
                    .map(|path| {
                        identity_file(&root, path, true).and_then(|path| read_secret(&path))
                    })
                    .transpose()?,
            },
        };
        Ok(ResolvedIdentity {
            descriptor,
            material,
        })
    }

    pub fn init_development(
        &self,
        name: &str,
        keytool: ExecutablePath,
        cancellation: &CancellationToken,
    ) -> Result<SigningIdentity> {
        self.init_development_with_runner(name, keytool, &ProcessRunner::default(), cancellation)
    }

    pub fn init_development_with_runner(
        &self,
        name: &str,
        keytool: ExecutablePath,
        runner: &ProcessRunner,
        cancellation: &CancellationToken,
    ) -> Result<SigningIdentity> {
        validate_identity_name(name)?;
        let destination = self.root.join(name);
        if destination.exists() {
            return self.load_descriptor(name);
        }
        let temporary = tempfile::Builder::new()
            .prefix(".identity-")
            .tempdir_in(&self.root)
            .map_err(|error| RnApkError::io("cannot create identity staging directory", error))?;
        fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o700))
            .map_err(|error| RnApkError::io("cannot protect identity staging directory", error))?;
        let password = random_secret()?;
        let secret_file = temporary.path().join("secret");
        write_private(&secret_file, password.as_bytes())?;
        let keystore = temporary.path().join("development.p12");
        let spec = CommandSpec::new(keytool, temporary.path(), "key-init")
            .args([
                "-genkeypair".into(),
                "-alias".into(),
                "rn-apk".into(),
                "-keyalg".into(),
                "RSA".into(),
                "-keysize".into(),
                "3072".into(),
                "-validity".into(),
                "3650".into(),
                "-dname".into(),
                "CN=rn-apk Development,OU=Local Development,O=rn-apk".into(),
                "-storetype".into(),
                "PKCS12".into(),
                "-keystore".into(),
                keystore.as_os_str().to_os_string(),
                "-storepass:env".into(),
                "RN_APK_KEYSTORE_PASS".into(),
                "-keypass:env".into(),
                "RN_APK_KEY_PASS".into(),
                "-noprompt".into(),
            ])
            .secret_env("RN_APK_KEYSTORE_PASS", &password)
            .secret_env("RN_APK_KEY_PASS", &password)
            .env("LC_ALL", "C")
            .timeout(Duration::from_secs(60));
        runner.run_checked(
            &spec,
            cancellation,
            ErrorCategory::Signing,
            ErrorId::SigningIdentityInvalid,
        )?;
        let descriptor = SigningIdentity {
            schema: "rn-apk.signing-identity/v1".into(),
            name: name.into(),
            material: IdentityMaterial::Keystore {
                keystore: "development.p12".into(),
                store_type: KeystoreType::Pkcs12,
                alias: "rn-apk".into(),
                secret_file: "secret".into(),
            },
            certificate_sha256: None,
            development_only: true,
        };
        write_private_json(&temporary.path().join("identity.json"), &descriptor)?;
        let temporary_path = temporary.keep();
        match fs::rename(&temporary_path, &destination) {
            Ok(()) => {}
            Err(_error) if destination.exists() => {
                let _ = fs::remove_dir_all(&temporary_path);
                return self.load_descriptor(name);
            }
            Err(error) => {
                return Err(RnApkError::io("cannot publish signing identity", error));
            }
        }
        sync_directory(&self.root)?;
        Ok(descriptor)
    }

    pub fn import_keystore(
        &self,
        name: &str,
        source: &Path,
        store_type: KeystoreType,
        alias: &str,
        password: &str,
    ) -> Result<SigningIdentity> {
        if alias.is_empty() || password.is_empty() {
            return Err(signing_error(
                ErrorId::SigningIdentityInvalid,
                "keystore alias and password cannot be empty",
            ));
        }
        self.import_material(name, |directory| {
            let filename = match store_type {
                KeystoreType::Jks => "identity.jks",
                KeystoreType::Pkcs12 => "identity.p12",
            };
            copy_private_regular(source, &directory.join(filename))?;
            write_private(&directory.join("secret"), password.as_bytes())?;
            Ok(SigningIdentity {
                schema: "rn-apk.signing-identity/v1".into(),
                name: name.into(),
                material: IdentityMaterial::Keystore {
                    keystore: filename.into(),
                    store_type,
                    alias: alias.into(),
                    secret_file: "secret".into(),
                },
                certificate_sha256: None,
                development_only: false,
            })
        })
    }

    pub fn import_pkcs8_x509(
        &self,
        name: &str,
        private_key: &Path,
        certificate: &Path,
        password: Option<&str>,
    ) -> Result<SigningIdentity> {
        self.import_material(name, |directory| {
            copy_private_regular(private_key, &directory.join("private-key.pk8"))?;
            copy_private_regular(certificate, &directory.join("certificate.pem"))?;
            if let Some(password) = password {
                write_private(&directory.join("secret"), password.as_bytes())?;
            }
            Ok(SigningIdentity {
                schema: "rn-apk.signing-identity/v1".into(),
                name: name.into(),
                material: IdentityMaterial::Pkcs8X509 {
                    private_key: "private-key.pk8".into(),
                    certificate: "certificate.pem".into(),
                    secret_file: password.map(|_| PathBuf::from("secret")),
                },
                certificate_sha256: None,
                development_only: false,
            })
        })
    }

    pub fn fingerprint(
        &self,
        name: &str,
        keytool: ExecutablePath,
        cancellation: &CancellationToken,
    ) -> Result<String> {
        let identity = self.resolve(name)?;
        let directory =
            self.root.join(name).canonicalize().map_err(|error| {
                RnApkError::io("cannot resolve signing identity directory", error)
            })?;
        let mut command = CommandSpec::new(keytool, &directory, "key-fingerprint")
            .env("LC_ALL", "C")
            .timeout(Duration::from_secs(60));
        match &identity.material {
            ResolvedIdentityMaterial::Keystore {
                keystore,
                store_type,
                alias,
                password,
            } => {
                command = command
                    .args([
                        "-list".into(),
                        "-v".into(),
                        "-keystore".into(),
                        keystore.as_os_str().to_os_string(),
                        "-storetype".into(),
                        store_type.keytool_name().into(),
                        "-alias".into(),
                        alias.clone().into(),
                        "-storepass:env".into(),
                        "RN_APK_KEYSTORE_PASS".into(),
                    ])
                    .secret_env("RN_APK_KEYSTORE_PASS", password);
            }
            ResolvedIdentityMaterial::Pkcs8X509 { certificate, .. } => {
                command = command.args([
                    "-printcert".into(),
                    "-file".into(),
                    certificate.as_os_str().to_os_string(),
                ]);
            }
        }
        let output = ProcessRunner::default().run_checked(
            &command,
            cancellation,
            ErrorCategory::Signing,
            ErrorId::SigningIdentityInvalid,
        )?;
        let fingerprints: Vec<_> = output
            .stdout
            .text
            .lines()
            .chain(output.stderr.text.lines())
            .filter_map(|line| line.trim().strip_prefix("SHA256:"))
            .map(normalize_fingerprint)
            .collect::<Result<Vec<_>>>()?;
        let mut fingerprints = fingerprints;
        fingerprints.sort();
        fingerprints.dedup();
        if fingerprints.len() != 1 {
            return Err(signing_error(
                ErrorId::SigningIdentityInvalid,
                "keytool did not report exactly one SHA-256 certificate fingerprint",
            ));
        }
        Ok(fingerprints.remove(0))
    }

    fn import_material(
        &self,
        name: &str,
        writer: impl FnOnce(&Path) -> Result<SigningIdentity>,
    ) -> Result<SigningIdentity> {
        validate_identity_name(name)?;
        let destination = self.root.join(name);
        if destination.exists() {
            return Err(signing_error(
                ErrorId::SigningIdentityInvalid,
                format!("signing identity {name} already exists"),
            ));
        }
        let temporary = tempfile::Builder::new()
            .prefix(".identity-")
            .tempdir_in(&self.root)
            .map_err(|error| RnApkError::io("cannot create identity import staging", error))?;
        fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o700))
            .map_err(|error| RnApkError::io("cannot protect identity import staging", error))?;
        let descriptor = writer(temporary.path())?;
        write_private_json(&temporary.path().join("identity.json"), &descriptor)?;
        let temporary_path = temporary.keep();
        fs::rename(&temporary_path, &destination)
            .map_err(|error| RnApkError::io("cannot publish imported identity", error))?;
        sync_directory(&self.root)?;
        Ok(descriptor)
    }

    fn load_descriptor(&self, name: &str) -> Result<SigningIdentity> {
        validate_identity_name(name)?;
        let path = self.root.join(name).join("identity.json");
        let descriptor: SigningIdentity =
            serde_json::from_slice(&fs::read(&path).map_err(|error| {
                signing_error(
                    ErrorId::SigningIdentityInvalid,
                    format!("cannot read signing identity {name}"),
                )
                .caused_by(error)
            })?)
            .map_err(|error| {
                signing_error(
                    ErrorId::SigningIdentityInvalid,
                    format!("signing identity {name} is invalid"),
                )
                .caused_by(error)
            })?;
        if descriptor.schema != "rn-apk.signing-identity/v1" || descriptor.name != name {
            return Err(signing_error(
                ErrorId::SigningIdentityInvalid,
                format!("signing identity descriptor does not match {name}"),
            ));
        }
        if descriptor
            .certificate_sha256
            .as_deref()
            .is_some_and(|value| normalize_fingerprint(value).is_err())
        {
            return Err(signing_error(
                ErrorId::SigningIdentityInvalid,
                "stored signing certificate fingerprint is invalid",
            ));
        }
        Ok(descriptor)
    }
}

#[derive(Debug, Clone)]
pub struct SigningTools {
    pub java: ExecutablePath,
    pub zipalign: ExecutablePath,
    pub apksigner: ExecutablePath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VerifyPolicy {
    pub require_v2: bool,
    #[serde(default)]
    pub expected_certificate_sha256: Option<String>,
}

impl Default for VerifyPolicy {
    fn default() -> Self {
        Self {
            require_v2: true,
            expected_certificate_sha256: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VerificationReport {
    pub schema: String,
    pub apk_sha256: String,
    pub certificate_sha256: String,
    pub aligned: bool,
    pub verified_v1: bool,
    pub verified_v2: bool,
    pub verified_v3: bool,
    pub verified_v31: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedArtifact {
    pub schema: String,
    pub aligned_apk: PathBuf,
    pub signed_apk: PathBuf,
    pub verification: VerificationReport,
}

#[derive(Debug, Clone, Default)]
pub struct SigningBroker {
    pub runner: ProcessRunner,
}

impl SigningBroker {
    pub fn sign(
        &self,
        unsigned_apk: &Path,
        staging: &Path,
        identity: &ResolvedIdentity,
        tools: &SigningTools,
        policy: &VerifyPolicy,
        cancellation: &CancellationToken,
    ) -> Result<SignedArtifact> {
        self.sign_with_faults(
            unsigned_apk,
            staging,
            identity,
            tools,
            policy,
            cancellation,
            &NoFault,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sign_with_faults(
        &self,
        unsigned_apk: &Path,
        staging: &Path,
        identity: &ResolvedIdentity,
        tools: &SigningTools,
        policy: &VerifyPolicy,
        cancellation: &CancellationToken,
        faults: &dyn FaultInjector,
    ) -> Result<SignedArtifact> {
        validate_apk(unsigned_apk, true)?;
        if !staging.is_absolute() || !staging.is_dir() {
            return Err(signing_error(
                ErrorId::PathInvalid,
                "signing staging directory is invalid",
            ));
        }
        let aligned = staging.join("aligned.apk");
        let signed = staging.join("signed.apk");
        if aligned.exists() || signed.exists() {
            return Err(signing_error(
                ErrorId::PathInvalid,
                "signing staging output already exists",
            ));
        }
        let align = CommandSpec::new(tools.zipalign.clone(), staging, "zipalign")
            .args([
                "-P".into(),
                "16".into(),
                "-f".into(),
                "4".into(),
                unsigned_apk.as_os_str().to_os_string(),
                aligned.as_os_str().to_os_string(),
            ])
            .env("LC_ALL", "C")
            .timeout(Duration::from_secs(5 * 60));
        self.runner.run_checked(
            &align,
            cancellation,
            ErrorCategory::Signing,
            ErrorId::ApkAlignmentFailed,
        )?;
        validate_apk(&aligned, true)?;
        let mut sign = apksigner_command(tools, staging, "apksigner-sign")?
            .args([
                "sign".into(),
                "--out".into(),
                signed.as_os_str().to_os_string(),
            ])
            .env("LC_ALL", "C")
            .timeout(Duration::from_secs(5 * 60));
        match &identity.material {
            ResolvedIdentityMaterial::Keystore {
                keystore,
                store_type,
                alias,
                password,
            } => {
                sign = sign
                    .args([
                        "--ks".into(),
                        keystore.as_os_str().to_os_string(),
                        "--ks-type".into(),
                        store_type.keytool_name().into(),
                        "--ks-key-alias".into(),
                        alias.clone().into(),
                        "--ks-pass".into(),
                        "env:RN_APK_KEYSTORE_PASS".into(),
                        "--key-pass".into(),
                        "env:RN_APK_KEY_PASS".into(),
                    ])
                    .secret_env("RN_APK_KEYSTORE_PASS", password)
                    .secret_env("RN_APK_KEY_PASS", password);
            }
            ResolvedIdentityMaterial::Pkcs8X509 {
                private_key,
                certificate,
                password,
            } => {
                sign = sign.args([
                    "--key".into(),
                    private_key.as_os_str().to_os_string(),
                    "--cert".into(),
                    certificate.as_os_str().to_os_string(),
                ]);
                if let Some(password) = password {
                    sign = sign
                        .args([
                            std::ffi::OsString::from("--key-pass"),
                            std::ffi::OsString::from("env:RN_APK_KEY_PASS"),
                        ])
                        .secret_env("RN_APK_KEY_PASS", password);
                }
            }
        }
        sign = sign.arg(aligned.as_os_str());
        self.runner.run_checked(
            &sign,
            cancellation,
            ErrorCategory::Signing,
            ErrorId::SigningFailed,
        )?;
        validate_apk(&signed, true)?;
        faults.hit(FaultPoint::SignBeforeCommit)?;
        File::open(&signed)
            .and_then(|file| file.sync_all())
            .map_err(|error| RnApkError::io("cannot sync signed APK", error))?;
        sync_directory(staging)?;
        let mut effective_policy = policy.clone();
        if effective_policy.expected_certificate_sha256.is_none() {
            effective_policy.expected_certificate_sha256 =
                identity.descriptor.certificate_sha256.clone();
        }
        let verification = self.verify(&signed, tools, &effective_policy, cancellation)?;
        Ok(SignedArtifact {
            schema: "rn-apk.signed-artifact/v1".into(),
            aligned_apk: aligned,
            signed_apk: signed,
            verification,
        })
    }

    pub fn verify(
        &self,
        apk: &Path,
        tools: &SigningTools,
        policy: &VerifyPolicy,
        cancellation: &CancellationToken,
    ) -> Result<VerificationReport> {
        validate_apk(apk, true)?;
        let digest_before = sha256_file(apk)?;
        let cwd = apk
            .parent()
            .ok_or_else(|| signing_error(ErrorId::PathInvalid, "APK has no parent directory"))?;
        let align = CommandSpec::new(tools.zipalign.clone(), cwd, "zipalign-verify")
            .args([
                "-c".into(),
                "-P".into(),
                "16".into(),
                "4".into(),
                apk.as_os_str().to_os_string(),
            ])
            .env("LC_ALL", "C")
            .timeout(Duration::from_secs(60));
        let verify = apksigner_command(tools, cwd, "apksigner-verify")?
            .args([
                "verify".into(),
                "-Werr".into(),
                "--verbose".into(),
                "--print-certs".into(),
                apk.as_os_str().to_os_string(),
            ])
            .env("LC_ALL", "C")
            .timeout(Duration::from_secs(60));
        let output = self.runner.run_checked(
            &verify,
            cancellation,
            ErrorCategory::Verification,
            ErrorId::ApkSignatureInvalid,
        )?;
        let parsed = parse_apksigner_output(&output.stdout.text)?;
        if policy.require_v2 && !parsed.verified_v2 {
            return Err(signing_error(
                ErrorId::ApkSignatureInvalid,
                "APK does not verify with Signature Scheme v2",
            ));
        }
        self.runner.run_checked(
            &align,
            cancellation,
            ErrorCategory::Verification,
            ErrorId::ApkAlignmentFailed,
        )?;
        if let Some(expected) = &policy.expected_certificate_sha256
            && normalize_fingerprint(expected)? != parsed.certificate_sha256
        {
            return Err(signing_error(
                ErrorId::ApkCertMismatch,
                "APK signer certificate fingerprint differs from policy",
            ));
        }
        let digest_after = sha256_file(apk)?;
        if digest_before != digest_after {
            return Err(signing_error(
                ErrorId::ApkPostVerifyMutation,
                "APK changed while it was being verified",
            ));
        }
        Ok(VerificationReport {
            schema: "rn-apk.verification/v1".into(),
            apk_sha256: digest_after,
            certificate_sha256: parsed.certificate_sha256,
            aligned: true,
            verified_v1: parsed.verified_v1,
            verified_v2: parsed.verified_v2,
            verified_v3: parsed.verified_v3,
            verified_v31: parsed.verified_v31,
        })
    }
}

fn apksigner_command(tools: &SigningTools, cwd: &Path, stage: &str) -> Result<CommandSpec> {
    let build_tools = tools.apksigner.as_path().parent().ok_or_else(|| {
        signing_error(
            ErrorId::ExecutableInvalid,
            "apksigner entrypoint has no Build Tools directory",
        )
    })?;
    let jar = build_tools.join("lib").join("apksigner.jar");
    if !jar.is_absolute() || !jar.is_file() {
        return Err(signing_error(
            ErrorId::ExecutableInvalid,
            format!(
                "apksigner.jar is missing beside {}",
                tools.apksigner.as_path().display()
            ),
        ));
    }
    Ok(CommandSpec::new(tools.java.clone(), cwd, stage)
        .args([std::ffi::OsString::from("-jar"), jar.into_os_string()]))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublishedArtifact {
    pub schema: String,
    pub build_id: String,
    pub directory: PathBuf,
    pub apk: PathBuf,
    pub apk_sha256: String,
}

#[allow(clippy::too_many_arguments)]
pub fn publish_verified(
    signed: &SignedArtifact,
    output_root: &Path,
    build_id: &str,
    project_name: &str,
    variant: &str,
    qualifier: &str,
    build_report: &Value,
    provenance: &Value,
) -> Result<PublishedArtifact> {
    publish_verified_with_faults(
        signed,
        output_root,
        build_id,
        project_name,
        variant,
        qualifier,
        build_report,
        provenance,
        &NoFault,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn publish_verified_with_faults(
    signed: &SignedArtifact,
    output_root: &Path,
    build_id: &str,
    project_name: &str,
    variant: &str,
    qualifier: &str,
    build_report: &Value,
    provenance: &Value,
    faults: &dyn FaultInjector,
) -> Result<PublishedArtifact> {
    validate_build_id(build_id)?;
    if !output_root.is_absolute() {
        return Err(signing_error(
            ErrorId::PathNotAbsolute,
            "APK output root must be absolute",
        ));
    }
    fs::create_dir_all(output_root)
        .map_err(|error| RnApkError::io("cannot create APK output root", error))?;
    let output_root = output_root
        .canonicalize()
        .map_err(|error| RnApkError::io("cannot resolve APK output root", error))?;
    let final_directory = output_root.join(build_id);
    if final_directory.exists() {
        return Err(signing_error(
            ErrorId::OutputPublishFailed,
            format!("immutable build output already exists: {build_id}"),
        ));
    }
    let temporary = tempfile::Builder::new()
        .prefix(".rn-apk-output-")
        .tempdir_in(&output_root)
        .map_err(|error| RnApkError::io("cannot create output staging directory", error))?;
    let filename = format!(
        "{}-{}-{}-signed.apk",
        sanitize_artifact_name(project_name),
        sanitize_artifact_name(variant),
        sanitize_artifact_name(qualifier)
    );
    let apk = temporary.path().join(&filename);
    let digest_before = sha256_file(&signed.signed_apk)?;
    fs::copy(&signed.signed_apk, &apk)
        .map_err(|error| RnApkError::io("cannot stage signed APK", error))?;
    let digest_after = sha256_file(&apk)?;
    if digest_before != digest_after || digest_after != signed.verification.apk_sha256 {
        return Err(signing_error(
            ErrorId::ApkPostVerifyMutation,
            "signed APK changed between verification and publication",
        ));
    }
    write_json_synced(&temporary.path().join("build-report.json"), build_report)?;
    write_json_synced(&temporary.path().join("provenance.json"), provenance)?;
    faults.hit(FaultPoint::PublishBeforeSync)?;
    File::open(&apk)
        .and_then(|file| file.sync_all())
        .map_err(|error| RnApkError::io("cannot sync published APK", error))?;
    sync_directory(temporary.path())?;
    faults.hit(FaultPoint::PublishBeforeRename)?;
    let temporary_path = temporary.keep();
    fs::rename(&temporary_path, &final_directory)
        .map_err(|error| RnApkError::io("cannot atomically publish APK output", error))?;
    sync_directory(&output_root)?;
    Ok(PublishedArtifact {
        schema: "rn-apk.published-artifact/v1".into(),
        build_id: build_id.into(),
        directory: final_directory.clone(),
        apk: final_directory.join(filename),
        apk_sha256: digest_after,
    })
}

#[derive(Debug)]
struct ParsedSignerOutput {
    certificate_sha256: String,
    verified_v1: bool,
    verified_v2: bool,
    verified_v3: bool,
    verified_v31: bool,
}

fn parse_apksigner_output(source: &str) -> Result<ParsedSignerOutput> {
    let mut certificates = Vec::new();
    let mut parsed = ParsedSignerOutput {
        certificate_sha256: String::new(),
        verified_v1: false,
        verified_v2: false,
        verified_v3: false,
        verified_v31: false,
    };
    for line in source.lines().map(str::trim) {
        if let Some(signer) = line.strip_prefix("Signer #")
            && let Some((number, value)) = signer.split_once(" certificate SHA-256 digest:")
            && !number.is_empty()
            && number.bytes().all(|byte| byte.is_ascii_digit())
        {
            certificates.push(normalize_fingerprint(value).map_err(|error| {
                signing_error(
                    ErrorId::ApkSignatureInvalid,
                    "apksigner reported an invalid certificate fingerprint",
                )
                .caused_by(error)
            })?);
        }
        parsed.verified_v1 |= line
            .strip_prefix("Verified using v1 scheme")
            .is_some_and(|tail| tail.trim_end().ends_with("true"));
        parsed.verified_v2 |= line
            .strip_prefix("Verified using v2 scheme")
            .is_some_and(|tail| tail.trim_end().ends_with("true"));
        parsed.verified_v3 |= line
            .strip_prefix("Verified using v3 scheme")
            .is_some_and(|tail| tail.trim_end().ends_with("true"));
        parsed.verified_v31 |= line
            .strip_prefix("Verified using v3.1 scheme")
            .is_some_and(|tail| tail.trim_end().ends_with("true"));
    }
    if certificates.len() != 1
        || !(parsed.verified_v1 || parsed.verified_v2 || parsed.verified_v3 || parsed.verified_v31)
    {
        return Err(signing_error(
            ErrorId::ApkSignatureInvalid,
            "apksigner did not report one signer and a verified signature scheme",
        ));
    }
    parsed.certificate_sha256 = certificates.remove(0);
    Ok(parsed)
}

fn normalize_fingerprint(value: &str) -> Result<String> {
    let normalized: String = value
        .trim()
        .chars()
        .filter(|character| *character != ':')
        .map(|character| character.to_ascii_lowercase())
        .collect();
    if normalized.len() != 64 || !normalized.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(signing_error(
            ErrorId::SigningIdentityInvalid,
            "certificate SHA-256 fingerprint is invalid",
        ));
    }
    Ok(normalized)
}

fn identity_file(root: &Path, relative: &Path, private: bool) -> Result<PathBuf> {
    validate_relative(relative).map_err(|error| {
        signing_error(ErrorId::SigningIdentityInvalid, "identity path is unsafe").caused_by(error)
    })?;
    let path = root.join(relative).canonicalize().map_err(|error| {
        signing_error(ErrorId::SigningIdentityInvalid, "identity file is missing").caused_by(error)
    })?;
    if !path.starts_with(root) || !path.is_file() {
        return Err(signing_error(
            ErrorId::SigningIdentityInvalid,
            "identity file escapes its private directory",
        ));
    }
    if private && fs::metadata(&path).is_ok_and(|value| value.permissions().mode() & 0o077 != 0) {
        return Err(signing_error(
            ErrorId::SigningIdentityInvalid,
            "private identity file is readable by group or others",
        ));
    }
    Ok(path)
}

fn read_secret(path: &Path) -> Result<String> {
    let mut source = String::new();
    File::open(path)
        .and_then(|mut file| file.read_to_string(&mut source))
        .map_err(|error| RnApkError::io("cannot read identity secret", error))?;
    let source = source.trim_end().to_string();
    if source.is_empty()
        || source.len() > 4096
        || source
            .chars()
            .any(|character| matches!(character, '\n' | '\r' | '\0'))
    {
        return Err(signing_error(
            ErrorId::SigningIdentityInvalid,
            "identity secret is empty or malformed",
        ));
    }
    Ok(source)
}

fn random_secret() -> Result<String> {
    let mut bytes = [0_u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| RnApkError::io("cannot obtain signing secret entropy", error))?;
    Ok(hex::encode(bytes))
}

fn copy_private_regular(source: &Path, destination: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(source).map_err(|error| {
        signing_error(
            ErrorId::SigningIdentityInvalid,
            "identity source is missing",
        )
        .caused_by(error)
    })?;
    if !metadata.file_type().is_file() || metadata.len() == 0 || metadata.len() > 64 * 1024 * 1024 {
        return Err(signing_error(
            ErrorId::SigningIdentityInvalid,
            "identity source must be a non-empty regular file under 64 MiB",
        ));
    }
    let bytes =
        fs::read(source).map_err(|error| RnApkError::io("cannot read identity source", error))?;
    write_private(destination, &bytes)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| RnApkError::io("cannot create private signing file", error))?;
    file.write_all(bytes)
        .map_err(|error| RnApkError::io("cannot write private signing file", error))?;
    file.sync_all()
        .map_err(|error| RnApkError::io("cannot sync private signing file", error))
}

fn write_private_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize signing identity",
        )
        .caused_by(error)
    })?;
    write_private(path, &bytes)
}

fn write_json_synced(path: &Path, value: &Value) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| {
        RnApkError::new(
            ErrorId::Serialization,
            ErrorCategory::Internal,
            "cannot serialize build publication metadata",
        )
        .caused_by(error)
    })?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| RnApkError::io("cannot create publication metadata", error))?;
    file.write_all(&bytes)
        .map_err(|error| RnApkError::io("cannot write publication metadata", error))?;
    file.sync_all()
        .map_err(|error| RnApkError::io("cannot sync publication metadata", error))
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| RnApkError::io("cannot sync directory", error))
}

fn validate_identity_name(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 80
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(signing_error(
            ErrorId::SigningIdentityInvalid,
            "signing identity name is invalid",
        ));
    }
    Ok(())
}

fn validate_build_id(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 120
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(signing_error(
            ErrorId::OutputPublishFailed,
            "build ID is invalid",
        ));
    }
    Ok(())
}

fn signing_error(id: ErrorId, summary: impl Into<String>) -> RnApkError {
    let category = match id {
        ErrorId::ApkSignatureInvalid
        | ErrorId::ApkCertMismatch
        | ErrorId::ApkPostVerifyMutation => ErrorCategory::Verification,
        _ => ErrorCategory::Signing,
    };
    RnApkError::new(id, category, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rn_apk_core::fault::ScriptedFault;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    const FINGERPRINT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn write_apk(path: &Path) {
        let mut archive = ZipWriter::new(File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        archive.start_file("AndroidManifest.xml", options).unwrap();
        archive.write_all(b"binary manifest").unwrap();
        archive.start_file("classes.dex", options).unwrap();
        archive.write_all(b"dex fixture").unwrap();
        archive.finish().unwrap();
    }

    fn executable(path: &Path, source: &str) -> ExecutablePath {
        fs::write(path, source).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        ExecutablePath::new(path).unwrap()
    }

    fn fake_tools(root: &Path) -> SigningTools {
        let zipalign = executable(
            &root.join("zipalign"),
            "#!/bin/sh\nif [ \"$1\" = -c ]; then exit 0; fi\n/bin/cp \"$5\" \"$6\"\n",
        );
        let build_tools = root.join("build-tools");
        fs::create_dir_all(build_tools.join("lib")).unwrap();
        fs::write(build_tools.join("lib/apksigner.jar"), b"fixture").unwrap();
        let apksigner = executable(&build_tools.join("apksigner"), "#!/bin/sh\nexit 99\n");
        let java = executable(
            &root.join("java"),
            &format!(
                "#!/bin/sh\nif [ \"$3\" = sign ]; then out=$5; for last in \"$@\"; do :; done; /bin/cp \"$last\" \"$out\"; exit 0; fi\nprintf '%s\\n' 'Verified using v1 scheme (JAR signing): true' 'Verified using v2 scheme (APK Signature Scheme v2): true' 'Verified using v3 scheme (APK Signature Scheme v3): false' 'Verified using v3.1 scheme (APK Signature Scheme v3.1): false' 'Signer #1 certificate SHA-256 digest: {FINGERPRINT}'\n"
            ),
        );
        SigningTools {
            java,
            zipalign,
            apksigner,
        }
    }

    fn identity(root: &Path) -> ResolvedIdentity {
        let keystore = root.join("identity.p12");
        fs::write(&keystore, b"fixture keystore").unwrap();
        ResolvedIdentity {
            descriptor: SigningIdentity {
                schema: "rn-apk.signing-identity/v1".into(),
                name: "fixture".into(),
                material: IdentityMaterial::Keystore {
                    keystore: "identity.p12".into(),
                    store_type: KeystoreType::Pkcs12,
                    alias: "release".into(),
                    secret_file: "secret".into(),
                },
                certificate_sha256: Some(FINGERPRINT.into()),
                development_only: false,
            },
            material: ResolvedIdentityMaterial::Keystore {
                keystore,
                store_type: KeystoreType::Pkcs12,
                alias: "release".into(),
                password: "not-logged".into(),
            },
        }
    }

    #[test]
    fn official_tool_output_is_parsed_without_console_decisions_elsewhere() {
        let parsed = parse_apksigner_output(&format!(
            "Verified using v1 scheme (JAR signing): true\nVerified using v2 scheme (APK Signature Scheme v2): true\nSigner #1 certificate SHA-256 digest: {FINGERPRINT}\n"
        ))
        .unwrap();
        assert!(parsed.verified_v1);
        assert!(parsed.verified_v2);
        assert_eq!(parsed.certificate_sha256, FINGERPRINT);

        let duplicate = format!(
            "Verified using v2 scheme (APK Signature Scheme v2): true\nSigner #1 certificate SHA-256 digest: {FINGERPRINT}\nSigner #1 certificate SHA-256 digest: {}\n",
            "f".repeat(64)
        );
        assert_eq!(
            parse_apksigner_output(&duplicate).unwrap_err().id,
            ErrorId::ApkSignatureInvalid
        );
    }

    #[test]
    fn broker_aligns_signs_verifies_and_publishes_exact_name() {
        let root = tempfile::tempdir().unwrap();
        let unsigned = root.path().join("unsigned.apk");
        write_apk(&unsigned);
        let staging = root.path().join("signing");
        fs::create_dir(&staging).unwrap();
        let tools = fake_tools(root.path());
        let signed = SigningBroker::default()
            .sign(
                &unsigned,
                &staging,
                &identity(root.path()),
                &tools,
                &VerifyPolicy {
                    require_v2: true,
                    expected_certificate_sha256: Some(FINGERPRINT.into()),
                },
                &CancellationToken::default(),
            )
            .unwrap();
        assert_eq!(signed.verification.certificate_sha256, FINGERPRINT);

        let output = root.path().join("dist");
        let published = publish_verified(
            &signed,
            &output,
            "b-fixture-1",
            "Fixture App",
            "release",
            "arm64-v8a",
            &serde_json::json!({"schema":"rn-apk.build-report/v1"}),
            &serde_json::json!({"schema":"rn-apk.provenance/v1"}),
        )
        .unwrap();
        assert!(
            published
                .apk
                .ends_with("fixture-app-release-arm64-v8a-signed.apk")
        );
        assert!(published.directory.join("build-report.json").is_file());
        assert_eq!(
            publish_verified(
                &signed,
                &output,
                "b-fixture-1",
                "fixture",
                "release",
                "universal",
                &serde_json::json!({}),
                &serde_json::json!({}),
            )
            .unwrap_err()
            .id,
            ErrorId::OutputPublishFailed
        );
    }

    #[test]
    fn injected_sign_and_publish_failures_never_publish_a_partial_directory() {
        let root = tempfile::tempdir().unwrap();
        let unsigned = root.path().join("unsigned.apk");
        write_apk(&unsigned);
        let signing = root.path().join("signing");
        fs::create_dir(&signing).unwrap();
        let tools = fake_tools(root.path());
        let broker = SigningBroker::default();
        let error = broker
            .sign_with_faults(
                &unsigned,
                &signing,
                &identity(root.path()),
                &tools,
                &VerifyPolicy::default(),
                &CancellationToken::default(),
                &ScriptedFault::once([FaultPoint::SignBeforeCommit]),
            )
            .unwrap_err();
        assert_eq!(error.id, ErrorId::FaultInjected);

        fs::remove_dir_all(&signing).unwrap();
        fs::create_dir(&signing).unwrap();
        let signed = broker
            .sign(
                &unsigned,
                &signing,
                &identity(root.path()),
                &tools,
                &VerifyPolicy::default(),
                &CancellationToken::default(),
            )
            .unwrap();
        let output = root.path().join("dist");
        let error = publish_verified_with_faults(
            &signed,
            &output,
            "b-fault-1",
            "fixture",
            "release",
            "universal",
            &serde_json::json!({}),
            &serde_json::json!({}),
            &ScriptedFault::once([FaultPoint::PublishBeforeRename]),
        )
        .unwrap_err();
        assert_eq!(error.id, ErrorId::FaultInjected);
        assert!(!output.join("b-fault-1").exists());
    }

    #[test]
    fn certificate_policy_mismatch_is_a_verification_error() {
        let root = tempfile::tempdir().unwrap();
        let apk = root.path().join("signed.apk");
        write_apk(&apk);
        let error = SigningBroker::default()
            .verify(
                &apk,
                &fake_tools(root.path()),
                &VerifyPolicy {
                    require_v2: true,
                    expected_certificate_sha256: Some("f".repeat(64)),
                },
                &CancellationToken::default(),
            )
            .unwrap_err();
        assert_eq!(error.id, ErrorId::ApkCertMismatch);
        assert_eq!(error.category, ErrorCategory::Verification);
    }

    #[test]
    fn imported_private_material_is_permission_checked() {
        let root = tempfile::tempdir().unwrap();
        let private_key = root.path().join("source.pk8");
        let certificate = root.path().join("source.pem");
        fs::write(&private_key, b"private key").unwrap();
        fs::write(&certificate, b"certificate").unwrap();
        let store = IdentityStore::open(root.path()).unwrap();
        store
            .import_pkcs8_x509("release", &private_key, &certificate, Some("secret"))
            .unwrap();
        store.resolve("release").unwrap();
        let stored_key = root
            .path()
            .join("signing/identities/release/private-key.pk8");
        fs::set_permissions(&stored_key, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            store.resolve("release").unwrap_err().id,
            ErrorId::SigningIdentityInvalid
        );
        assert_eq!(
            store.resolve("../release").unwrap_err().id,
            ErrorId::SigningIdentityInvalid
        );
    }
}
