//! Shared decoding of period storage facts and database guard diagnostics.
use crate::domain::periods::statutory_policy::{
    PinnedStatutoryPolicy, PinnedTaxRate, require_sha256_hex,
};
use aifina_core::{
    BusinessDate, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode, jcs_sha256_hex,
};
use serde_json::json;

/// Translate named period guards from either SQL driver; unexpected failures retain status 500.
pub fn storage_problem(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    let (code, status) = match detail.as_str() {
        "ERR_SEALED_BFO_IMMUTABLE" => ("aifina.ledger.sealed_bfo_immutable", 409),
        "ERR_PERIOD_QUARANTINE" => ("aifina.ledger.period_close_blocked_by_quarantine", 409),
        "ERR_VAT_MAIN_PERIOD_FILED" | "ERR_PERIOD_CLOSED" | "ERR_TAX_PERIOD_CLOSED" => {
            ("aifina.ledger.period_closed", 409)
        }
        "ERR_VAT_CONSENT_REQUIRED" => ("aifina.ledger.buyer_consent_required", 422),
        "ERR_CLOSE_RUN_NOT_RUNNING"
        | "ERR_REOPEN_APPROVAL"
        | "ERR_PERIOD_EPOCH"
        | "ERR_PERIOD_TRANSITION"
        | "ERR_VAT_SNAPSHOT_MISMATCH"
        | "ERR_TAX_LOCK_IMMUTABLE"
        | "ERR_AMENDMENT_SOURCE" => ("aifina.ledger.invalid_period_transition", 409),
        "ERR_PERIOD_AUTHORITY" | "ERR_TAX_PERIOD_AUTHORITY" => {
            ("aifina.ledger.invalid_period_transition", 403)
        }
        "I3_STORNO_OVERFLOW" => ("aifina.ledger.storno_overflow", 409),
        _ => ("aifina.ledger.storage_error", 500),
    };
    aifina_core::problem_from_code(code, detail).with_status(status)
}

/// Columns projected by each store's effective tax rule query.
pub type TaxRateRow = (
    String,
    i64,
    i64,
    String,
    String,
    String,
    String,
    Option<String>,
);

/// Validate the policy selected for the requested business and recording dates.
pub fn decode_policy(raw: Option<String>) -> Result<PinnedStatutoryPolicy, ProblemDetails> {
    let raw = raw.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.ledger.missing_statutory_policy",
            "pinned statutory policy is required before late posting",
        )
        .with_status(422)
    })?;
    let policy: PinnedStatutoryPolicy = serde_json::from_str(&raw).map_err(storage_problem)?;
    policy.validate().map_err(|e| storage_problem(e.detail))?;
    Ok(policy)
}

/// Derive the same rule snapshot hash and rounding behavior in both stores.
pub fn decode_tax_rate(
    row: Option<TaxRateRow>,
    tax_code: &str,
    tax_point_date: BusinessDate,
) -> Result<PinnedTaxRate, ProblemDetails> {
    let (id, num, den, rounding_raw, pack_sha256, rule_key, valid_from, valid_to) = row
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.ledger.missing_tax_rate",
                format!("no pinned tax_rule for {tax_code} on {tax_point_date}"),
            )
            .with_status(422)
        })?;
    require_sha256_hex("packSha256", &pack_sha256).map_err(|e| storage_problem(e.detail))?;
    let rounding = parse_rounding(&rounding_raw)?;
    let rate = RationalRate::new(num, den).map_err(storage_problem)?;
    let rule_snapshot_hash = jcs_sha256_hex(&json!({
        "packSha256": pack_sha256,
        "rateDen": den.to_string(),
        "rateNum": num.to_string(),
        "roundingMode": rounding_raw,
        "ruleId": id,
        "ruleKey": rule_key,
        "taxCode": tax_code,
        "validFrom": valid_from,
        "validTo": valid_to,
    }))
    .map_err(storage_problem)?;
    Ok(PinnedTaxRate {
        rule_version_id: PrefixedUlid::parse(&id).map_err(storage_problem)?,
        rate,
        rounding,
        pack_sha256,
        rule_snapshot_hash,
    })
}

fn parse_rounding(raw: &str) -> Result<RoundingMode, ProblemDetails> {
    match raw {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        other => Err(storage_problem(format!(
            "unsupported rounding_mode `{other}`"
        ))),
    }
}
