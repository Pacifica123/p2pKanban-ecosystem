use rn_apk_core::error::{ErrorCategory, ErrorId, Result, RnApkError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseBudgets {
    pub schema: String,
    pub host_id: String,
    pub plan_digest: String,
    pub max_launcher_startup_ms: u64,
    pub max_cold_resolve_ms: u64,
    pub max_cold_resolve_bytes: u64,
    pub max_warm_build_ms: u64,
    pub max_peak_disk_bytes: u64,
    pub max_peak_rss_bytes: u64,
    pub max_launcher_bytes: u64,
    pub max_base_layer_compressed_bytes: u64,
    pub max_base_layer_unpacked_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseMeasurements {
    pub schema: String,
    pub host_id: String,
    pub plan_digest: String,
    pub captured_at_unix: u64,
    pub launcher_startup_ms: u64,
    pub cold_resolve_ms: u64,
    pub cold_resolve_bytes: u64,
    pub warm_build_ms: u64,
    pub peak_disk_bytes: u64,
    pub peak_rss_bytes: u64,
    pub launcher_bytes: u64,
    pub base_layer_compressed_bytes: u64,
    pub base_layer_unpacked_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BudgetViolation {
    pub metric: String,
    pub actual: u64,
    pub maximum: u64,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BudgetReport {
    pub schema: String,
    pub host_id: String,
    pub plan_digest: String,
    pub passed: bool,
    pub violations: Vec<BudgetViolation>,
}

pub fn check_budgets(
    budgets: &ReleaseBudgets,
    measured: &ReleaseMeasurements,
) -> Result<BudgetReport> {
    validate_input(budgets, measured)?;
    let mut violations = Vec::new();
    compare(
        &mut violations,
        "launcherStartup",
        measured.launcher_startup_ms,
        budgets.max_launcher_startup_ms,
        "ms",
    );
    compare(
        &mut violations,
        "coldResolveTime",
        measured.cold_resolve_ms,
        budgets.max_cold_resolve_ms,
        "ms",
    );
    compare(
        &mut violations,
        "coldResolveBytes",
        measured.cold_resolve_bytes,
        budgets.max_cold_resolve_bytes,
        "bytes",
    );
    compare(
        &mut violations,
        "warmBuildTime",
        measured.warm_build_ms,
        budgets.max_warm_build_ms,
        "ms",
    );
    compare(
        &mut violations,
        "peakDisk",
        measured.peak_disk_bytes,
        budgets.max_peak_disk_bytes,
        "bytes",
    );
    compare(
        &mut violations,
        "peakRss",
        measured.peak_rss_bytes,
        budgets.max_peak_rss_bytes,
        "bytes",
    );
    compare(
        &mut violations,
        "launcherSize",
        measured.launcher_bytes,
        budgets.max_launcher_bytes,
        "bytes",
    );
    compare(
        &mut violations,
        "baseLayerCompressed",
        measured.base_layer_compressed_bytes,
        budgets.max_base_layer_compressed_bytes,
        "bytes",
    );
    compare(
        &mut violations,
        "baseLayerUnpacked",
        measured.base_layer_unpacked_bytes,
        budgets.max_base_layer_unpacked_bytes,
        "bytes",
    );
    Ok(BudgetReport {
        schema: "rn-apk.release-budget-report/v1".into(),
        host_id: measured.host_id.clone(),
        plan_digest: measured.plan_digest.clone(),
        passed: violations.is_empty(),
        violations,
    })
}

pub fn enforce_budgets(
    budgets: &ReleaseBudgets,
    measured: &ReleaseMeasurements,
) -> Result<BudgetReport> {
    let report = check_budgets(budgets, measured)?;
    if report.passed {
        return Ok(report);
    }
    let summary = report
        .violations
        .iter()
        .map(|violation| {
            format!(
                "{}={}{} > {}{}",
                violation.metric,
                violation.actual,
                violation.unit,
                violation.maximum,
                violation.unit
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    Err(RnApkError::new(
        ErrorId::ReleaseBudgetExceeded,
        ErrorCategory::Verification,
        format!("release budget exceeded: {summary}"),
    ))
}

fn validate_input(budgets: &ReleaseBudgets, measured: &ReleaseMeasurements) -> Result<()> {
    let maxima = [
        budgets.max_launcher_startup_ms,
        budgets.max_cold_resolve_ms,
        budgets.max_cold_resolve_bytes,
        budgets.max_warm_build_ms,
        budgets.max_peak_disk_bytes,
        budgets.max_peak_rss_bytes,
        budgets.max_launcher_bytes,
        budgets.max_base_layer_compressed_bytes,
        budgets.max_base_layer_unpacked_bytes,
    ];
    if budgets.schema != "rn-apk.release-budgets/v1"
        || measured.schema != "rn-apk.release-measurements/v1"
        || budgets.host_id.is_empty()
        || budgets.plan_digest.len() != 64
        || !budgets
            .plan_digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || measured.host_id != budgets.host_id
        || measured.plan_digest != budgets.plan_digest
        || measured.captured_at_unix == 0
        || maxima.contains(&0)
    {
        return Err(RnApkError::new(
            ErrorId::ReleaseManifestInvalid,
            ErrorCategory::Verification,
            "release budgets and measurements are invalid or target different baselines",
        ));
    }
    Ok(())
}

fn compare(output: &mut Vec<BudgetViolation>, metric: &str, actual: u64, maximum: u64, unit: &str) {
    if actual > maximum {
        output.push(BudgetViolation {
            metric: metric.into(),
            actual,
            maximum,
            unit: unit.into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (ReleaseBudgets, ReleaseMeasurements) {
        (
            ReleaseBudgets {
                schema: "rn-apk.release-budgets/v1".into(),
                host_id: "arch-x86_64-ci".into(),
                plan_digest: "a".repeat(64),
                max_launcher_startup_ms: 100,
                max_cold_resolve_ms: 1_000,
                max_cold_resolve_bytes: 10_000,
                max_warm_build_ms: 2_000,
                max_peak_disk_bytes: 20_000,
                max_peak_rss_bytes: 30_000,
                max_launcher_bytes: 40_000,
                max_base_layer_compressed_bytes: 50_000,
                max_base_layer_unpacked_bytes: 60_000,
            },
            ReleaseMeasurements {
                schema: "rn-apk.release-measurements/v1".into(),
                host_id: "arch-x86_64-ci".into(),
                plan_digest: "a".repeat(64),
                captured_at_unix: 1,
                launcher_startup_ms: 90,
                cold_resolve_ms: 900,
                cold_resolve_bytes: 9_000,
                warm_build_ms: 1_900,
                peak_disk_bytes: 19_000,
                peak_rss_bytes: 29_000,
                launcher_bytes: 39_000,
                base_layer_compressed_bytes: 49_000,
                base_layer_unpacked_bytes: 59_000,
            },
        )
    }

    #[test]
    fn exact_baseline_passes_and_regression_has_stable_error() {
        let (budgets, mut measured) = fixture();
        assert!(check_budgets(&budgets, &measured).unwrap().passed);
        measured.peak_rss_bytes = 30_001;
        let report = check_budgets(&budgets, &measured).unwrap();
        assert_eq!(report.violations[0].metric, "peakRss");
        assert_eq!(
            enforce_budgets(&budgets, &measured).unwrap_err().id,
            ErrorId::ReleaseBudgetExceeded
        );
    }
}
