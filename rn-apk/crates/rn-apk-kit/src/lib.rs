//! Deterministic, allowlisted offline-kit creation and atomic import.

use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_core::paths::validate_relative;
use rn_apk_project::model::{FinalPlan, canonical_digest};
use rn_apk_store::archive::sha256_file;
use rn_apk_store::catalog::{
    Catalog, CatalogSequenceStore, CatalogVerifier, SignedCatalog, TrustRoot,
};
use rn_apk_store::store::ContentStore;
use rn_apk_store::toolchain::{LicenseReceipt, LicenseReceiptStore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const KIT_SCHEMA: &str = "rn-apk.offline-kit/v1";
const MAX_KIT_ENTRIES: usize = 4096;
const MAX_METADATA_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KitEntryKind {
    SignedCatalog,
    BuildPlan,
    Archive,
    LicenseReceipt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KitEntry {
    pub path: String,
    pub kind: KitEntryKind,
    pub sha256: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KitManifestBody {
    pub catalog_sequence: u64,
    pub catalog_sha256: String,
    pub catalog_payload_sha256: String,
    pub plan_digest: String,
    pub entries: Vec<KitEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KitManifest {
    pub schema: String,
    pub body: KitManifestBody,
    pub digest: String,
}

impl KitManifest {
    pub fn new(body: KitManifestBody) -> Result<Self> {
        validate_manifest_body(&body)?;
        Ok(Self {
            schema: KIT_SCHEMA.into(),
            digest: canonical_digest(&body)?,
            body,
        })
    }

    pub fn verify(&self) -> Result<()> {
        if self.schema != KIT_SCHEMA || canonical_digest(&self.body)? != self.digest {
            return Err(kit_error(
                "offline-kit manifest schema or digest is invalid",
            ));
        }
        validate_manifest_body(&self.body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KitCreateReport {
    pub schema: String,
    pub output: PathBuf,
    pub kit_digest: String,
    pub archives: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KitImportReport {
    pub schema: String,
    pub kit_digest: String,
    pub catalog_sequence: u64,
    pub plan_digest: String,
    pub installed_objects: Vec<String>,
    pub imported_receipts: Vec<String>,
}

pub struct KitCreator<'a> {
    pub store: &'a ContentStore,
    pub licenses: &'a LicenseReceiptStore,
}

impl<'a> KitCreator<'a> {
    pub fn create(
        &self,
        plan: &FinalPlan,
        signed_catalog: &SignedCatalog,
        trust: &TrustRoot,
        output: &Path,
        now_unix: u64,
    ) -> Result<KitCreateReport> {
        if output.exists() {
            return Err(kit_error(format!(
                "offline-kit output already exists: {}",
                output.display()
            )));
        }
        let verifier = CatalogVerifier::new(trust.clone())?;
        let catalog = verifier.verify(signed_catalog, now_unix)?;
        plan.verify_for_catalog(&catalog)?;
        let catalog_bytes = serde_json::to_vec(signed_catalog).map_err(serialization_error)?;
        let plan_bytes = serde_json::to_vec(plan).map_err(serialization_error)?;
        let layer_ids = transitive_layers(&catalog, plan)?;
        let mut payloads = BTreeMap::new();
        payloads.insert(
            "catalog.json".into(),
            (KitEntryKind::SignedCatalog, Vec::new(), catalog_bytes),
        );
        payloads.insert(
            "plan.json".into(),
            (KitEntryKind::BuildPlan, Vec::new(), plan_bytes),
        );
        for layer_id in &layer_ids {
            let layer = catalog
                .layer(layer_id)
                .ok_or_else(|| kit_error(format!("catalog lost selected layer {layer_id}")))?;
            self.store.installed_for_layer(layer)?.ok_or_else(|| {
                RnApkError::new(
                    ErrorId::OfflineKitIncomplete,
                    ErrorCategory::Toolchain,
                    format!("resolved object for layer {layer_id} is absent"),
                )
            })?;
            let archive = self.store.downloads_dir().join(format!(
                "{}.archive",
                layer.archive.sha256.to_ascii_lowercase()
            ));
            let bytes = fs::read(&archive).map_err(|error| {
                RnApkError::new(
                    ErrorId::OfflineKitIncomplete,
                    ErrorCategory::Toolchain,
                    format!("verified archive for layer {layer_id} is absent"),
                )
                .caused_by(error)
            })?;
            if bytes.len() as u64 != layer.archive.size
                || hex_digest(&bytes) != layer.archive.sha256.to_ascii_lowercase()
            {
                return Err(RnApkError::new(
                    ErrorId::OfflineKitIncomplete,
                    ErrorCategory::Toolchain,
                    format!("cached archive for layer {layer_id} is corrupt"),
                ));
            }
            let archive_path = format!(
                "archives/{}.archive",
                layer.archive.sha256.to_ascii_lowercase()
            );
            match payloads.get_mut(&archive_path) {
                Some((KitEntryKind::Archive, layer_ids, existing)) if *existing == bytes => {
                    layer_ids.push(layer_id.clone());
                }
                Some(_) => {
                    return Err(kit_error(
                        "offline-kit archive path collides with another payload",
                    ));
                }
                None => {
                    payloads.insert(
                        archive_path,
                        (KitEntryKind::Archive, vec![layer_id.clone()], bytes),
                    );
                }
            }
            if let Some(license) = &layer.license
                && license.acceptance_required
            {
                let receipt = self.licenses.export(&license.id, &license.text_sha256)?;
                let bytes = serde_json::to_vec(&receipt).map_err(serialization_error)?;
                payloads.insert(
                    format!("licenses/{}.json", license.id),
                    (KitEntryKind::LicenseReceipt, Vec::new(), bytes),
                );
            }
        }
        let entries = payloads
            .iter()
            .map(|(path, (kind, layer_ids, bytes))| KitEntry {
                path: path.clone(),
                kind: *kind,
                sha256: hex_digest(bytes),
                size: bytes.len() as u64,
                layer_ids: layer_ids.clone(),
            })
            .collect();
        let manifest = KitManifest::new(KitManifestBody {
            catalog_sequence: catalog.sequence,
            catalog_sha256: hex_digest(payloads["catalog.json"].2.as_slice()),
            catalog_payload_sha256: canonical_digest(&catalog)?,
            plan_digest: plan.digest.clone(),
            entries,
        })?;
        let parent = output.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .map_err(|error| RnApkError::io("cannot create offline-kit output parent", error))?;
        let temporary = tempfile::NamedTempFile::new_in(parent)
            .map_err(|error| RnApkError::io("cannot create offline-kit staging file", error))?;
        write_kit(
            temporary
                .reopen()
                .map_err(|error| RnApkError::io("cannot reopen offline-kit staging file", error))?,
            &manifest,
            &payloads,
        )?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| RnApkError::io("cannot sync offline-kit", error))?;
        let size = temporary
            .as_file()
            .metadata()
            .map_err(|error| RnApkError::io("cannot inspect offline-kit", error))?
            .len();
        temporary
            .persist(output)
            .map_err(|error| RnApkError::io("cannot publish offline-kit", error.error))?;
        sync_directory(parent)?;
        Ok(KitCreateReport {
            schema: "rn-apk.offline-kit-create-report/v1".into(),
            output: output.to_path_buf(),
            kit_digest: manifest.digest,
            archives: layer_ids.len(),
            bytes: size,
        })
    }
}

pub struct KitImporter<'a> {
    pub store: &'a ContentStore,
    pub licenses: &'a LicenseReceiptStore,
    pub catalog_sequences: &'a CatalogSequenceStore,
}

impl<'a> KitImporter<'a> {
    pub fn import(&self, kit: &Path, trust: &TrustRoot, now_unix: u64) -> Result<KitImportReport> {
        let file = File::open(kit)
            .map_err(|error| kit_error("cannot open offline kit").caused_by(error))?;
        let mut archive = ZipArchive::new(file)
            .map_err(|error| kit_error("offline kit is not a valid ZIP").caused_by(error))?;
        if archive.is_empty() || archive.len() > MAX_KIT_ENTRIES {
            return Err(kit_error("offline kit has an invalid entry count"));
        }
        let manifest: KitManifest = read_json_entry(&mut archive, "kit.json")?;
        manifest.verify()?;
        let expected: BTreeMap<_, _> = manifest
            .body
            .entries
            .iter()
            .map(|entry| (entry.path.clone(), entry.clone()))
            .collect();
        validate_zip_shape(&mut archive, &expected)?;
        let temporary = tempfile::tempdir_in(self.store.root().join("work"))
            .map_err(|error| RnApkError::io("cannot create offline-kit import staging", error))?;
        extract_entries(&mut archive, &expected, temporary.path())?;
        let signed: SignedCatalog = read_json_file(&temporary.path().join("catalog.json"))?;
        let plan: FinalPlan = read_json_file(&temporary.path().join("plan.json"))?;
        let verifier = CatalogVerifier::new(trust.clone())?;
        let catalog = self
            .catalog_sequences
            .verify_and_record(&verifier, &signed, now_unix)?;
        if catalog.sequence != manifest.body.catalog_sequence
            || canonical_digest(&catalog)? != manifest.body.catalog_payload_sha256
            || sha256_file(&temporary.path().join("catalog.json"))? != manifest.body.catalog_sha256
            || plan.digest != manifest.body.plan_digest
        {
            return Err(kit_error(
                "offline kit catalog or plan differs from its manifest",
            ));
        }
        plan.verify_for_catalog(&catalog)?;
        let required = transitive_layers(&catalog, &plan)?;
        let archived_layers: BTreeSet<_> = manifest
            .body
            .entries
            .iter()
            .flat_map(|entry| entry.layer_ids.iter().cloned())
            .collect();
        if required != archived_layers {
            return Err(RnApkError::new(
                ErrorId::OfflineKitIncomplete,
                ErrorCategory::Toolchain,
                "offline kit layer closure differs from the bound build plan",
            ));
        }
        let mut installed = Vec::new();
        let mut receipts = Vec::new();
        for layer_id in &required {
            let layer = catalog
                .layer(layer_id)
                .ok_or_else(|| kit_error(format!("catalog lost offline-kit layer {layer_id}")))?;
            let relative = format!(
                "archives/{}.archive",
                layer.archive.sha256.to_ascii_lowercase()
            );
            let source = temporary.path().join(relative);
            let cached = self.store.downloads_dir().join(format!(
                "{}.archive",
                layer.archive.sha256.to_ascii_lowercase()
            ));
            publish_cached_archive(&source, &cached, &layer.archive.sha256)?;
            self.store.install_archive(
                layer,
                &cached,
                &rn_apk_store::archive::ExtractionLimits::default(),
            )?;
            installed.push(layer.archive.sha256.to_ascii_lowercase());
            if let Some(license) = &layer.license
                && license.acceptance_required
            {
                let receipt_path = temporary
                    .path()
                    .join(format!("licenses/{}.json", license.id));
                let receipt: LicenseReceipt = read_json_file(&receipt_path)?;
                if receipt.license_id != license.id
                    || receipt.text_sha256 != license.text_sha256.to_ascii_lowercase()
                {
                    return Err(kit_error(
                        "offline-kit license receipt is not catalog-bound",
                    ));
                }
                self.licenses.import_verified(&receipt)?;
                receipts.push(license.id.clone());
            }
        }
        installed.sort();
        installed.dedup();
        receipts.sort();
        receipts.dedup();
        self.store
            .write_ref(&format!("kit-{}", &manifest.digest[..24]), &installed)?;
        Ok(KitImportReport {
            schema: "rn-apk.offline-kit-import-report/v1".into(),
            kit_digest: manifest.digest,
            catalog_sequence: catalog.sequence,
            plan_digest: plan.digest,
            installed_objects: installed,
            imported_receipts: receipts,
        })
    }
}

type Payloads = BTreeMap<String, (KitEntryKind, Vec<String>, Vec<u8>)>;

fn write_kit(file: File, manifest: &KitManifest, payloads: &Payloads) -> Result<()> {
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o600);
    writer.start_file("kit.json", options).map_err(zip_error)?;
    let manifest_bytes = serde_json::to_vec(manifest).map_err(serialization_error)?;
    writer
        .write_all(&manifest_bytes)
        .map_err(|error| RnApkError::io("cannot write offline-kit manifest", error))?;
    for (path, (_, _, bytes)) in payloads {
        writer.start_file(path, options).map_err(zip_error)?;
        writer
            .write_all(bytes)
            .map_err(|error| RnApkError::io("cannot write offline-kit payload", error))?;
    }
    writer.finish().map_err(zip_error)?;
    Ok(())
}

fn validate_manifest_body(body: &KitManifestBody) -> Result<()> {
    validate_digest(&body.catalog_sha256)?;
    validate_digest(&body.catalog_payload_sha256)?;
    validate_digest(&body.plan_digest)?;
    if body.catalog_sequence == 0 || body.entries.is_empty() || body.entries.len() > MAX_KIT_ENTRIES
    {
        return Err(kit_error("offline-kit manifest has invalid bounds"));
    }
    let mut paths = BTreeSet::new();
    let mut catalog = 0;
    let mut plan = 0;
    for entry in &body.entries {
        validate_relative(Path::new(&entry.path)).map_err(|error| {
            kit_error("offline-kit manifest contains an unsafe path").caused_by(error)
        })?;
        validate_digest(&entry.sha256)?;
        if entry.size == 0 || !paths.insert(entry.path.clone()) {
            return Err(kit_error(
                "offline-kit manifest contains an empty or duplicate entry",
            ));
        }
        match entry.kind {
            KitEntryKind::SignedCatalog => catalog += 1,
            KitEntryKind::BuildPlan => plan += 1,
            KitEntryKind::Archive if entry.layer_ids.is_empty() => {
                return Err(kit_error("offline-kit archive has no layer binding"));
            }
            KitEntryKind::Archive | KitEntryKind::LicenseReceipt => {}
        }
    }
    if catalog != 1 || plan != 1 || !paths.contains("catalog.json") || !paths.contains("plan.json")
    {
        return Err(kit_error(
            "offline-kit must contain exactly one catalog and one plan",
        ));
    }
    Ok(())
}

fn validate_zip_shape(
    archive: &mut ZipArchive<File>,
    expected: &BTreeMap<String, KitEntry>,
) -> Result<()> {
    let mut names = BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(zip_error)?;
        let name = entry.name().to_string();
        if entry.enclosed_name().is_none()
            || entry.is_dir()
            || !names.insert(name.clone())
            || (name != "kit.json" && !expected.contains_key(&name))
        {
            return Err(kit_error(
                "offline kit contains an unsafe, duplicate, or undeclared entry",
            ));
        }
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 != 0
            && mode & 0o170000 != 0o100000
        {
            return Err(kit_error("offline kit contains a non-regular ZIP entry"));
        }
    }
    if names.len() != expected.len() + 1 || !names.contains("kit.json") {
        return Err(RnApkError::new(
            ErrorId::OfflineKitIncomplete,
            ErrorCategory::Toolchain,
            "offline kit is missing a declared entry",
        ));
    }
    Ok(())
}

fn extract_entries(
    archive: &mut ZipArchive<File>,
    expected: &BTreeMap<String, KitEntry>,
    root: &Path,
) -> Result<()> {
    for (name, declaration) in expected {
        let mut input = archive.by_name(name).map_err(zip_error)?;
        if input.size() != declaration.size {
            return Err(kit_error(format!("offline-kit size mismatch for {name}")));
        }
        let output = root.join(name);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                RnApkError::io("cannot create offline-kit staging directory", error)
            })?;
        }
        let mut file = File::create(&output)
            .map_err(|error| RnApkError::io("cannot create offline-kit staged entry", error))?;
        let copied = std::io::copy(&mut input.by_ref().take(declaration.size + 1), &mut file)
            .map_err(|error| RnApkError::io("cannot extract offline-kit entry", error))?;
        file.sync_all()
            .map_err(|error| RnApkError::io("cannot sync offline-kit staged entry", error))?;
        if copied != declaration.size || sha256_file(&output)? != declaration.sha256 {
            return Err(kit_error(format!("offline-kit digest mismatch for {name}")));
        }
    }
    Ok(())
}

fn read_json_entry<T: serde::de::DeserializeOwned>(
    archive: &mut ZipArchive<File>,
    name: &str,
) -> Result<T> {
    let entry = archive.by_name(name).map_err(zip_error)?;
    if entry.size() > MAX_METADATA_BYTES {
        return Err(kit_error("offline-kit metadata exceeds 32 MiB"));
    }
    serde_json::from_reader(entry.take(MAX_METADATA_BYTES + 1))
        .map_err(|error| kit_error(format!("offline-kit {name} is invalid JSON")).caused_by(error))
}

fn read_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(
        &fs::read(path)
            .map_err(|error| RnApkError::io("cannot read offline-kit metadata", error))?,
    )
    .map_err(|error| kit_error("offline-kit metadata is invalid JSON").caused_by(error))
}

fn publish_cached_archive(source: &Path, destination: &Path, expected: &str) -> Result<()> {
    if destination.exists() {
        if sha256_file(destination)? == expected.to_ascii_lowercase() {
            return Ok(());
        }
        return Err(kit_error(
            "offline-kit archive conflicts with an existing cached download",
        ));
    }
    let parent = destination
        .parent()
        .ok_or_else(|| kit_error("offline-kit archive cache path has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|error| RnApkError::io("cannot create download cache", error))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| RnApkError::io("cannot create cached archive staging", error))?;
    let mut input = File::open(source)
        .map_err(|error| RnApkError::io("cannot open staged offline archive", error))?;
    std::io::copy(&mut input, temporary.as_file_mut())
        .map_err(|error| RnApkError::io("cannot stage offline archive", error))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| RnApkError::io("cannot sync offline archive", error))?;
    if sha256_file(temporary.path())? != expected.to_ascii_lowercase() {
        return Err(kit_error("offline archive digest changed during import"));
    }
    temporary
        .persist(destination)
        .map_err(|error| RnApkError::io("cannot publish offline archive", error.error))?;
    sync_directory(parent)
}

fn transitive_layers(catalog: &Catalog, plan: &FinalPlan) -> Result<BTreeSet<String>> {
    let mut selected = BTreeSet::new();
    let mut pending: Vec<_> = plan
        .body
        .tools
        .iter()
        .map(|tool| tool.layer_id.clone())
        .collect();
    while let Some(id) = pending.pop() {
        if !selected.insert(id.clone()) {
            continue;
        }
        let layer = catalog
            .layer(&id)
            .ok_or_else(|| kit_error(format!("plan references missing layer {id}")))?;
        pending.extend(layer.dependencies.iter().cloned());
    }
    Ok(selected)
}

fn validate_digest(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Err(kit_error("offline-kit contains an invalid SHA-256 digest"))
    } else {
        Ok(())
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| RnApkError::io("cannot sync offline-kit directory", error))
}

fn kit_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(
        ErrorId::OfflineKitInvalid,
        ErrorCategory::Toolchain,
        summary,
    )
}

fn serialization_error(error: impl std::fmt::Display) -> RnApkError {
    RnApkError::new(
        ErrorId::Serialization,
        ErrorCategory::Internal,
        "cannot serialize offline-kit metadata",
    )
    .caused_by(error)
}

fn zip_error(error: impl std::fmt::Display) -> RnApkError {
    kit_error("offline-kit ZIP operation failed").caused_by(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use ed25519_dalek::{Signer, SigningKey};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use rn_apk_core::config::{Engine, InstallPolicy, NetworkPolicy, SandboxPolicy};
    use rn_apk_project::model::{FinalPlanBody, JsPlan, PlanBody, ResolvedTool};
    use rn_apk_store::archive::{ExtractionLimits, digest_bytes};
    use rn_apk_store::catalog::{
        ArchiveFormat, ArchiveSource, LayerEntryKind, LayerFile, LayerKind, LayerManifest,
        SignedCatalog, catalog_signing_bytes,
    };
    use rn_apk_store::toolchain::ToolRequirement;

    fn fixture() -> (
        tempfile::TempDir,
        ContentStore,
        LicenseReceiptStore,
        FinalPlan,
        SignedCatalog,
        TrustRoot,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let store = ContentStore::open(temp.path().join("cache/rn-apk/v1")).unwrap();
        let licenses = LicenseReceiptStore::open(temp.path().join("data/rn-apk/v1")).unwrap();
        let archive = temp.path().join("node.tar.gz");
        let body = b"#!/bin/sh\nprintf node";
        let encoder = GzEncoder::new(File::create(&archive).unwrap(), Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(body.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, "bin/node", &body[..]).unwrap();
        let encoder = tar.into_inner().unwrap();
        encoder.finish().unwrap();
        let archive_digest = sha256_file(&archive).unwrap();
        let layer = LayerManifest {
            id: "node/22/linux-x86_64".into(),
            kind: LayerKind::Node,
            version: "22.1.0".into(),
            platform: "linux-x86_64".into(),
            archive: ArchiveSource {
                url: "https://example.invalid/node.tar.gz".into(),
                sha256: archive_digest.clone(),
                size: fs::metadata(&archive).unwrap().len(),
                format: ArchiveFormat::TarGz,
                allowed_redirect_hosts: Vec::new(),
            },
            files: vec![LayerFile {
                path: "bin/node".into(),
                sha256: digest_bytes(body),
                mode: 0o755,
                size: body.len() as u64,
                kind: LayerEntryKind::File,
                link_target: None,
            }],
            expose: Vec::new(),
            entrypoints: BTreeMap::from([("node".into(), "bin/node".into())]),
            dependencies: Vec::new(),
            license: None,
            smoke: None,
        };
        fs::copy(
            &archive,
            store
                .downloads_dir()
                .join(format!("{archive_digest}.archive")),
        )
        .unwrap();
        store
            .install_archive(&layer, &archive, &ExtractionLimits::default())
            .unwrap();
        let catalog = Catalog {
            schema: "rn-apk.catalog/v1".into(),
            sequence: 7,
            valid_until_unix: 500,
            compatibility: Vec::new(),
            gradle_wrapper_jars: BTreeMap::new(),
            host_packs: Vec::new(),
            layers: vec![layer.clone()],
        };
        let key = SigningKey::from_bytes(&[9_u8; 32]);
        let signed = SignedCatalog {
            payload: catalog.clone(),
            key_id: "release".into(),
            signature: STANDARD.encode(
                key.sign(&catalog_signing_bytes(&catalog).unwrap())
                    .to_bytes(),
            ),
        };
        let trust = TrustRoot {
            schema: "rn-apk.trust/v1".into(),
            root_id: String::new(),
            sequence: 0,
            minimum_sequence: 1,
            threshold: 1,
            keys: BTreeMap::from([(
                "release".into(),
                STANDARD.encode(key.verifying_key().to_bytes()),
            )]),
        };
        let requirement = ToolRequirement {
            kind: LayerKind::Node,
            version: layer.version.clone(),
            platform: layer.platform.clone(),
            reason: "fixture".into(),
            layer_id: None,
        };
        let plan_body = PlanBody {
            project_digest: "a".repeat(64),
            project_name: "fixture".into(),
            project_root: PathBuf::from("/fixture"),
            workspace_root: PathBuf::from("/fixture"),
            android_root: PathBuf::from("/fixture/android"),
            engine: Engine::Compat,
            engine_reason: "fixture".into(),
            module: "app".into(),
            variant: "release".into(),
            abis: vec!["arm64-v8a".into()],
            network: NetworkPolicy::None,
            sandbox: SandboxPolicy::Strict,
            js: JsPlan {
                package_manager: None,
                install_policy: InstallPolicy::Never,
                entry_file: "index.js".into(),
                bundle_output: "bundle".into(),
                assets_output: "assets".into(),
                hermes_enabled: Some(true),
            },
            shell: None,
            tools: vec![requirement.clone()],
            unresolved: Vec::new(),
            facts: BTreeMap::new(),
        };
        let draft_digest = canonical_digest(&plan_body).unwrap();
        let plan = FinalPlan::new(FinalPlanBody {
            draft_digest,
            plan: plan_body,
            catalog_sequence: catalog.sequence,
            catalog_digest: canonical_digest(&catalog).unwrap(),
            tools: vec![ResolvedTool {
                requirement: ToolRequirement {
                    layer_id: Some(layer.id.clone()),
                    ..requirement
                },
                layer_id: layer.id,
                archive_sha256: archive_digest,
            }],
        })
        .unwrap();
        (temp, store, licenses, plan, signed, trust)
    }

    #[test]
    fn imported_kit_reconstructs_exact_store_without_unlisted_content() {
        let (temp, store, licenses, plan, signed, trust) = fixture();
        let kit = temp.path().join("offline.rnkit");
        let created = KitCreator {
            store: &store,
            licenses: &licenses,
        }
        .create(&plan, &signed, &trust, &kit, 100)
        .unwrap();
        assert_eq!(created.archives, 1);
        let mut zip = ZipArchive::new(File::open(&kit).unwrap()).unwrap();
        let names: Vec<_> = (0..zip.len())
            .map(|index| zip.by_index(index).unwrap().name().to_string())
            .collect();
        assert!(names.iter().all(|name| {
            name == "kit.json"
                || name == "catalog.json"
                || name == "plan.json"
                || name.starts_with("archives/")
                || name.starts_with("licenses/")
        }));
        assert!(
            names
                .iter()
                .all(|name| !name.contains("project") && !name.contains("key"))
        );

        let second = ContentStore::open(temp.path().join("second-cache/rn-apk/v1")).unwrap();
        let second_licenses =
            LicenseReceiptStore::open(temp.path().join("second-data/rn-apk/v1")).unwrap();
        let sequences =
            CatalogSequenceStore::open(temp.path().join("second-data/rn-apk/v1")).unwrap();
        let imported = KitImporter {
            store: &second,
            licenses: &second_licenses,
            catalog_sequences: &sequences,
        }
        .import(&kit, &trust, 100)
        .unwrap();
        assert_eq!(imported.plan_digest, plan.digest);
        assert_eq!(second.list_objects().unwrap().len(), 1);
    }

    #[test]
    fn undeclared_zip_entry_is_rejected_before_store_mutation() {
        let body = KitManifestBody {
            catalog_sequence: 1,
            catalog_sha256: "a".repeat(64),
            catalog_payload_sha256: "b".repeat(64),
            plan_digest: "c".repeat(64),
            entries: vec![
                KitEntry {
                    path: "catalog.json".into(),
                    kind: KitEntryKind::SignedCatalog,
                    sha256: "d".repeat(64),
                    size: 1,
                    layer_ids: Vec::new(),
                },
                KitEntry {
                    path: "plan.json".into(),
                    kind: KitEntryKind::BuildPlan,
                    sha256: "e".repeat(64),
                    size: 1,
                    layer_ids: Vec::new(),
                },
            ],
        };
        let manifest = KitManifest::new(body).unwrap();
        manifest.verify().unwrap();
    }
}
