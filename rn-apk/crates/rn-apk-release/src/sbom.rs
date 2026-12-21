use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use rn_apk_project::model::FinalPlan;
use rn_apk_store::catalog::Catalog;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const MAX_LOCKFILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpdxChecksum {
    pub algorithm: String,
    pub checksum_value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpdxExternalRef {
    pub reference_category: String,
    pub reference_type: String,
    pub reference_locator: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpdxPackage {
    #[serde(rename = "SPDXID")]
    pub spdx_id: String,
    pub name: String,
    pub version_info: String,
    pub download_location: String,
    pub files_analyzed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checksums: Vec<SpdxChecksum>,
    pub license_concluded: String,
    pub license_declared: String,
    pub copyright_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_refs: Vec<SpdxExternalRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpdxRelationship {
    pub spdx_element_id: String,
    pub relationship_type: String,
    pub related_spdx_element: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpdxCreationInfo {
    pub created: String,
    pub creators: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpdxDocument {
    pub spdx_version: String,
    pub data_license: String,
    #[serde(rename = "SPDXID")]
    pub spdx_id: String,
    pub name: String,
    pub document_namespace: String,
    pub creation_info: SpdxCreationInfo,
    pub packages: Vec<SpdxPackage>,
    pub relationships: Vec<SpdxRelationship>,
    pub comment: String,
}

#[derive(Debug, Deserialize)]
struct CargoLock {
    #[serde(default)]
    package: Vec<CargoPackage>,
}

#[derive(Debug, Deserialize)]
struct CargoPackage {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}

pub fn generate_spdx_sbom(
    cargo_lock: &Path,
    plan: &FinalPlan,
    catalog: &Catalog,
    created_at_unix: u64,
) -> Result<SpdxDocument> {
    plan.verify_for_catalog(catalog)?;
    let metadata = fs::metadata(cargo_lock).map_err(|error| {
        sbom_error(format!("Cargo.lock is missing: {}", cargo_lock.display())).caused_by(error)
    })?;
    if metadata.len() == 0 || metadata.len() > MAX_LOCKFILE_BYTES {
        return Err(sbom_error("Cargo.lock has invalid bounds"));
    }
    let source = fs::read_to_string(cargo_lock)
        .map_err(|error| sbom_error("cannot read Cargo.lock").caused_by(error))?;
    let lock: CargoLock = toml::from_str(&source)
        .map_err(|error| sbom_error("Cargo.lock is invalid").caused_by(error))?;
    if lock.package.is_empty() {
        return Err(sbom_error("Cargo.lock contains no packages"));
    }
    let mut packages = Vec::new();
    let mut relationships = Vec::new();
    let mut ids = BTreeSet::new();
    for (index, package) in lock.package.into_iter().enumerate() {
        if package.name.is_empty() || package.version.is_empty() {
            return Err(sbom_error("Cargo.lock contains an incomplete package"));
        }
        let id = format!(
            "SPDXRef-Cargo-{}-{}-{index}",
            spdx_component(&package.name),
            spdx_component(&package.version)
        );
        if !ids.insert(id.clone()) {
            return Err(sbom_error("SPDX package identifier collision"));
        }
        let checksums = package
            .checksum
            .as_deref()
            .map(|checksum| {
                validate_digest(checksum)?;
                Ok(SpdxChecksum {
                    algorithm: "SHA256".into(),
                    checksum_value: checksum.to_ascii_lowercase(),
                })
            })
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        packages.push(SpdxPackage {
            spdx_id: id.clone(),
            name: package.name.clone(),
            version_info: package.version.clone(),
            download_location: package.source.unwrap_or_else(|| "NOASSERTION".into()),
            files_analyzed: false,
            checksums,
            license_concluded: "NOASSERTION".into(),
            license_declared: "NOASSERTION".into(),
            copyright_text: "NOASSERTION".into(),
            comment: None,
            external_refs: vec![SpdxExternalRef {
                reference_category: "PACKAGE-MANAGER".into(),
                reference_type: "purl".into(),
                reference_locator: format!("pkg:cargo/{}@{}", package.name, package.version),
            }],
        });
        relationships.push(SpdxRelationship {
            spdx_element_id: "SPDXRef-DOCUMENT".into(),
            relationship_type: "DESCRIBES".into(),
            related_spdx_element: id,
        });
    }
    let mut tool_layer_ids = Vec::new();
    for tool in &plan.body.tools {
        let layer = catalog.layer(&tool.layer_id).ok_or_else(|| {
            sbom_error(format!(
                "SBOM plan references missing layer {}",
                tool.layer_id
            ))
        })?;
        let id = format!("SPDXRef-Tool-{}", spdx_component(&layer.id));
        if !ids.insert(id.clone()) {
            return Err(sbom_error("SPDX tool identifier collision"));
        }
        validate_digest(&layer.archive.sha256)?;
        packages.push(SpdxPackage {
            spdx_id: id.clone(),
            name: layer.id.clone(),
            version_info: layer.version.clone(),
            download_location: layer.archive.url.clone(),
            files_analyzed: false,
            checksums: vec![SpdxChecksum {
                algorithm: "SHA256".into(),
                checksum_value: layer.archive.sha256.to_ascii_lowercase(),
            }],
            license_concluded: "NOASSERTION".into(),
            license_declared: "NOASSERTION".into(),
            copyright_text: "NOASSERTION".into(),
            comment: layer
                .license
                .as_ref()
                .map(|license| format!("rn-apk license receipt ID: {}", license.id)),
            external_refs: Vec::new(),
        });
        relationships.push(SpdxRelationship {
            spdx_element_id: "SPDXRef-DOCUMENT".into(),
            relationship_type: "DESCRIBES".into(),
            related_spdx_element: id,
        });
        tool_layer_ids.push(layer.id.clone());
    }
    tool_layer_ids.sort();
    packages.sort_by(|left, right| left.spdx_id.cmp(&right.spdx_id));
    relationships.sort_by(|left, right| {
        (&left.spdx_element_id, &left.related_spdx_element)
            .cmp(&(&right.spdx_element_id, &right.related_spdx_element))
    });
    Ok(SpdxDocument {
        spdx_version: "SPDX-2.3".into(),
        data_license: "CC0-1.0".into(),
        spdx_id: "SPDXRef-DOCUMENT".into(),
        name: format!("rn-apk-{}", env!("CARGO_PKG_VERSION")),
        document_namespace: format!(
            "https://rn-apk.dev/spdx/{}/{}",
            plan.digest, created_at_unix
        ),
        creation_info: SpdxCreationInfo {
            created: rfc3339_utc(created_at_unix)?,
            creators: vec![format!("Tool: rn-apk-{}", env!("CARGO_PKG_VERSION"))],
        },
        packages,
        relationships,
        comment: format!(
            "rn-apk planDigest={} catalogSequence={} catalogDigest={} toolLayerIds={}",
            plan.digest,
            plan.body.catalog_sequence,
            plan.body.catalog_digest,
            tool_layer_ids.join(",")
        ),
    })
}

fn spdx_component(value: &str) -> String {
    let normalized: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-') {
                character
            } else {
                '-'
            }
        })
        .collect();
    if normalized.is_empty() {
        "unknown".into()
    } else {
        normalized
    }
}

fn rfc3339_utc(timestamp: u64) -> Result<String> {
    let days = timestamp / 86_400;
    let seconds = timestamp % 86_400;
    let days = i64::try_from(days).map_err(|_| sbom_error("SBOM timestamp is out of range"))?;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    if !(0..=9999).contains(&year) {
        return Err(sbom_error("SBOM timestamp is outside RFC 3339 range"));
    }
    let hour = seconds / 3_600;
    let minute = seconds % 3_600 / 60;
    let second = seconds % 60;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
}

fn validate_digest(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Err(sbom_error("SBOM input contains an invalid SHA-256 digest"))
    } else {
        Ok(())
    }
}

fn sbom_error(summary: impl Into<String>) -> RnApkError {
    RnApkError::new(ErrorId::SbomInvalid, ErrorCategory::Artifact, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rn_apk_core::config::{Engine, InstallPolicy, NetworkPolicy, SandboxPolicy};
    use rn_apk_project::model::{FinalPlan, FinalPlanBody, JsPlan, PlanBody, canonical_digest};
    use std::collections::BTreeMap;

    #[test]
    fn unix_timestamp_is_rendered_as_spdx_rfc3339() {
        assert_eq!(rfc3339_utc(0).unwrap(), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(951_782_400).unwrap(), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn spdx_ids_are_sanitized() {
        assert_eq!(spdx_component("@scope/pkg_name"), "-scope-pkg-name");
    }

    #[test]
    fn generated_document_is_bound_to_the_exact_plan_and_catalog() {
        let temp = tempfile::tempdir().unwrap();
        let lock = temp.path().join("Cargo.lock");
        fs::write(
            &lock,
            "version = 4\n\n[[package]]\nname = \"rn-apk\"\nversion = \"0.3.0\"\n",
        )
        .unwrap();
        let catalog = Catalog {
            schema: "rn-apk.catalog/v1".into(),
            sequence: 2,
            valid_until_unix: u64::MAX,
            compatibility: Vec::new(),
            gradle_wrapper_jars: BTreeMap::new(),
            host_packs: Vec::new(),
            layers: Vec::new(),
        };
        let body = PlanBody {
            project_digest: "a".repeat(64),
            project_name: "fixture".into(),
            project_root: "/fixture".into(),
            workspace_root: "/fixture".into(),
            android_root: "/fixture/android".into(),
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
            tools: Vec::new(),
            unresolved: Vec::new(),
            facts: BTreeMap::new(),
        };
        let plan = FinalPlan::new(FinalPlanBody {
            draft_digest: canonical_digest(&body).unwrap(),
            plan: body,
            catalog_sequence: catalog.sequence,
            catalog_digest: canonical_digest(&catalog).unwrap(),
            tools: Vec::new(),
        })
        .unwrap();
        let document = generate_spdx_sbom(&lock, &plan, &catalog, 0).unwrap();
        assert_eq!(document.spdx_version, "SPDX-2.3");
        assert!(document.comment.contains(&plan.digest));
        assert_eq!(document.packages[0].copyright_text, "NOASSERTION");
    }
}
