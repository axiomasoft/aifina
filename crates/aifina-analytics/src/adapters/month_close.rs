//! Assemble a read-only copilot report from one admitted store snapshot.
use crate::month_close::{
    mc_predicates_16_to_26_tax_pack_bridge::{MonthCloseRules, RULE_FILE},
    month_close_copilot_service::MonthCloseSnapshot,
};
use aifina_core::{CurrencyCode, ProblemDetails};
use aifina_ledger::{
    domain::month_close::{inputs::PrecheckFacts, precheck::PrecheckAuditEngine},
    ports::month_close::MonthCloseStageData,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Recheck the schedule and its ACTIVE release in one statement. The PG sensitive-read
/// transaction also records an audit event and therefore runs at READ COMMITTED.
pub const PACK_SQL: &str = "SELECT i.pack_bytes FROM tax_pack_install i
 JOIN regc_package p ON p.id=i.package_id AND p.manifest_hash=i.content_sha256
 JOIN org_setting s ON s.org_id=i.org_id
 WHERE i.org_id=$1 AND i.tenant_id=$2 AND i.content_sha256=$3 AND i.status='ACTIVE' AND s.key=$4 AND s.value=$5";

/// Require the period's complete control schedules before resolving its pack.
pub fn schedule(
    sd: &MonthCloseStageData,
) -> Result<&aifina_ledger::ports::month_close::controls::CopilotSchedule, ProblemDetails> {
    sd.copilot.as_ref().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.copilot.invalid_month_close_inputs",
            "missing period copilot schedules",
        )
        .with_status(422)
    })
}

fn invalid(msg: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.copilot.invalid_month_close_inputs", msg).with_status(422)
}

fn load_rules(
    digest: &str,
    bytes: Option<&[u8]>,
    read_files: impl FnOnce(&[u8]) -> Result<BTreeMap<String, Vec<u8>>, ProblemDetails>,
) -> Result<MonthCloseRules, ProblemDetails> {
    let bytes = bytes.ok_or_else(|| invalid("missing active month-close pack"))?;
    if hex::encode(Sha256::digest(bytes)) != digest {
        return Err(invalid("installed pack digest mismatch"));
    }
    let document = read_files(bytes)
        .map_err(|_| invalid("invalid installed archive"))?
        .remove(RULE_FILE)
        .ok_or_else(|| invalid("installed pack has no month-close rules"))?;
    MonthCloseRules::from_verified_document(&document)
}

/// Typed month-close copilot findings row.
#[derive(Debug, Clone, Serialize)]
pub struct MonthCloseFindingRow {
    /// Control rule identifier.
    pub rule_code: String,
    /// Finding severity level.
    pub severity: aifina_ledger::domain::month_close::precheck::PrecheckSeverity,
    /// Referenced domain object key.
    pub object_ref: String,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Optional versioned v2 provenance reference preserving origin across catalog translation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_ref: Option<aifina_ledger::domain::month_close::finding_ref::FindingReferenceV2>,
}

/// Typed month-close copilot report returned to store adapters.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthCloseFindingsReport {
    /// Evaluated accounting period (`YYYY-MM`).
    pub posting_period: String,
    /// Canonical JCS SHA-256 digest of the period schedule.
    pub schedule_sha256: String,
    /// SHA-256 digest of the active signed pack archive.
    pub pack_sha256: String,
    /// Number of control checks evaluated.
    pub checks_evaluated: u8,
    /// Whether all blocking controls (including unmapped ledger blockers) passed.
    pub passed: bool,
    /// Evaluated finding rows.
    pub rows: Vec<MonthCloseFindingRow>,
    /// Unmapped blocking ledger findings retained so missing pairs never lift a book block.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmapped_ledger_blockers: Vec<MonthCloseFindingRow>,
}

/// Both adapters use the same inventory check and finding-to-grid mapping.
/// The host supplies its ATCP decoder. Never open an archive before checking
/// the period's pinned digest, even if the storage query matched a release.
pub fn findings(
    period: &str,
    currency: CurrencyCode,
    sd: MonthCloseStageData,
    live: PrecheckFacts,
    bytes: Option<&[u8]>,
    read_files: impl FnOnce(&[u8]) -> Result<BTreeMap<String, Vec<u8>>, ProblemDetails>,
) -> Result<MonthCloseFindingsReport, ProblemDetails> {
    findings_with_scope(period, "", "", currency, sd, live, bytes, read_files)
}

/// Scoped variant attaching explicit `(org_id, book_code, schedule_sha256)` origin metadata.
#[expect(
    clippy::too_many_arguments,
    reason = "scoped copilot entry preserves existing findings() signature while accepting org and book"
)]
pub fn findings_with_scope(
    period: &str,
    org_id: &str,
    book_code: &str,
    currency: CurrencyCode,
    sd: MonthCloseStageData,
    live: PrecheckFacts,
    bytes: Option<&[u8]>,
    read_files: impl FnOnce(&[u8]) -> Result<BTreeMap<String, Vec<u8>>, ProblemDetails>,
) -> Result<MonthCloseFindingsReport, ProblemDetails> {
    let schedule = sd
        .copilot
        .ok_or_else(|| invalid("missing period copilot schedules"))?;
    let rules = load_rules(&schedule.pack_sha256, bytes, read_files)?;
    let schedule_digest =
        aifina_core::jcs_sha256_hex(&schedule).map_err(|_| invalid("invalid schedule digest"))?;
    for facts in schedule.tax.values() {
        for (key, value) in facts {
            rules.validate_fact_unit(
                key,
                matches!(
                    value,
                    aifina_ledger::ports::month_close::controls::ControlValue::Money(_)
                ),
            )?;
        }
    }
    let pack_digest = schedule.pack_sha256.clone();
    let controls = schedule
        .resolve(currency)
        .map_err(|e| invalid(&e.to_string()))?;
    let snapshot = MonthCloseSnapshot {
        precheck: PrecheckAuditEngine::merge_sources(&sd.precheck, live, &sd.assets),
        ledger: controls.ledger,
        statements: controls.statements,
        tax: controls.tax,
    };
    let scope = aifina_ledger::domain::month_close::finding_ref::FindingScope {
        org_id,
        book_code,
        posting_period: period,
        check_version: &schedule_digest,
    };
    let outcome = snapshot.evaluate_with_scope(period, &rules, &scope)?;
    let to_row =
        |f: aifina_ledger::domain::month_close::precheck::PrecheckFinding| MonthCloseFindingRow {
            rule_code: f.rule_code,
            severity: f.severity,
            object_ref: f.object_ref,
            message: f.message,
            finding_ref: f.finding_ref,
        };
    let rows = outcome.report.findings.into_iter().map(to_row).collect();
    let unmapped_ledger_blockers = outcome
        .unmapped_ledger_blockers
        .into_iter()
        .map(to_row)
        .collect();
    Ok(MonthCloseFindingsReport {
        posting_period: period.to_owned(),
        schedule_sha256: schedule_digest,
        pack_sha256: pack_digest,
        checks_evaluated: outcome.report.checks_evaluated,
        passed: outcome.effective_passed,
        rows,
        unmapped_ledger_blockers,
    })
}

#[test]
fn period_pack_is_checked_before_decoding() {
    let bytes = b"period release";
    let digest = hex::encode(Sha256::digest(bytes));
    let mut decoded = false;
    let mut read = |_: &[u8]| {
        decoded = true;
        Ok(BTreeMap::new())
    };
    for (input, message) in [
        (None, "missing active month-close pack"),
        (
            Some(&b"other release"[..]),
            "installed pack digest mismatch",
        ),
    ] {
        let error = load_rules(&digest, input, &mut read)
            .err()
            .expect("invalid pack");
        assert_eq!((error.status, error.detail.as_str()), (422, message));
    }
    assert!(!decoded);
    let error = load_rules(&digest, Some(bytes), |raw| {
        assert_eq!(raw, bytes);
        Ok(BTreeMap::new())
    })
    .err()
    .expect("missing rule file");
    assert_eq!(error.detail, "installed pack has no month-close rules");
}
