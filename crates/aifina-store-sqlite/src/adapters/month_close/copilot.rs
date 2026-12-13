//! Assemble a read-only copilot report from one admitted store snapshot.
use aifina_analytics::month_close::{
    mc_predicates_16_to_26_tax_pack_bridge::{MonthCloseRules, RULE_FILE},
    month_close_copilot_service::MonthCloseSnapshot,
};
use aifina_core::{CurrencyCode, ProblemDetails};
use aifina_ledger::{
    domain::month_close::{inputs::PrecheckFacts, precheck::PrecheckAuditEngine},
    ports::month_close::MonthCloseStageData,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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

/// Both adapters use the same inventory check and finding-to-grid mapping.
pub fn findings(
    period: &str,
    currency: CurrencyCode,
    sd: MonthCloseStageData,
    live: PrecheckFacts,
    bytes: Option<&[u8]>,
) -> Result<Value, ProblemDetails> {
    let invalid = |msg: &str| {
        ProblemDetails::from_code("aifina.copilot.invalid_month_close_inputs", msg).with_status(422)
    };
    let schedule = sd
        .copilot
        .ok_or_else(|| invalid("missing period copilot schedules"))?;
    let bytes = bytes.ok_or_else(|| invalid("missing active month-close pack"))?;
    if hex::encode(Sha256::digest(bytes)) != schedule.pack_sha256 {
        return Err(invalid("installed pack digest mismatch"));
    }
    let schedule_digest =
        aifina_core::jcs_sha256_hex(&schedule).map_err(|_| invalid("invalid schedule digest"))?;
    let archive = aifina_tax_host::atcp_archive::read_pack(bytes)
        .map_err(|_| invalid("invalid installed archive"))?;
    let rules = MonthCloseRules::from_verified_document(
        archive
            .files
            .get(RULE_FILE)
            .ok_or_else(|| invalid("installed pack has no month-close rules"))?,
    )?;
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
    let report = snapshot.evaluate(period, &rules)?;
    let rows = report.findings.into_iter().map(|f| json!({"rule_code":f.rule_code,"severity":f.severity,"object_ref":f.object_ref,"message":f.message})).collect::<Vec<_>>();
    Ok(
        json!({"postingPeriod":period,"scheduleSha256":schedule_digest,"packSha256":pack_digest,"checksEvaluated":report.checks_evaluated,"passed":report.passed,"rows":rows}),
    )
}
