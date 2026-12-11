//! Pure `#![no_std]` RU VAT codec, invariant validation, and rate-code derivation.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, opt_str, req_i64, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::{PackErr, checked_gl_i64};

/// Builds canonical `{ "minor": "...", "currency": "..." }` JCS value.
#[must_use]
pub fn wire_money(minor: i64, currency: &str) -> JVal {
    JVal::Object(JObj::from([
        ("currency".into(), JVal::Str(currency.into())),
        ("minor".into(), JVal::Str(minor.to_string())),
    ]))
}

/// Validates OS/NMA no-partial-split and cumulative ceiling on a deduction cap.
pub fn validate_cap_claim(
    orig_vat_minor: i64,
    cum_deducted_minor: i64,
    claim_minor: i64,
    no_partial_split: bool,
) -> Result<i64, PackErr> {
    if claim_minor <= 0 || orig_vat_minor <= 0 || cum_deducted_minor < 0 {
        return Err(PackErr::invalid("deduction cap amounts must be positive"));
    }
    if no_partial_split && claim_minor < orig_vat_minor {
        return Err(PackErr::new(
            "aifina.tax.vat_os_partial_deduction_forbidden",
            "partial OS/NMA deduction forbidden",
            "Claim the full orig_vat_minor for OS/NMA invoices",
        ));
    }
    let next = cum_deducted_minor
        .checked_add(claim_minor)
        .ok_or_else(|| PackErr::invalid("deduction cap overflow"))?;
    if next > orig_vat_minor {
        return Err(PackErr::new(
            "aifina.tax.vat_deduction_cap_exceeded",
            format!("cum {next} > orig {orig_vat_minor}"),
            "Reduce claim_minor to remaining deductible balance",
        ));
    }
    Ok(next)
}

/// Validates party, currency, and remaining balance before decrementing a `76.AV`/`76.VA` row.
pub fn validate_advance_clear(
    expected_party: &str,
    row_party: &str,
    expected_currency: &str,
    row_currency: &str,
    open_vat_minor: i64,
    clear_vat_minor: i64,
) -> Result<i64, PackErr> {
    if row_party != expected_party {
        return Err(PackErr::new(
            "aifina.tax.counterparty_mismatch",
            "advance ledger party differs",
            "Match buyer/seller party_id on advance ledger row",
        ));
    }
    if row_currency != expected_currency {
        return Err(PackErr::new(
            "aifina.tax.currency_mismatch",
            "advance ledger currency differs",
            "Use matching ISO 4217 currency",
        ));
    }
    if clear_vat_minor <= 0 || open_vat_minor < clear_vat_minor {
        return Err(PackErr::new(
            "aifina.tax.advance_vat_overdraft",
            format!("clear {clear_vat_minor} > open {open_vat_minor}"),
            "Clearing VAT cannot exceed open advance VAT balance",
        ));
    }
    Ok(open_vat_minor - clear_vat_minor)
}

/// Derives canonical VAT rate code from an optional `(rule_code, rate_num, rate_den)`.
pub fn rate_code_from_rule(rule: Option<(&str, i64, i64)>) -> Result<String, PackErr> {
    let Some((rc, num, den)) = rule else {
        return Ok("WITHOUT_VAT".into());
    };
    if num == 0 {
        return Ok("0".into());
    }
    if num == 1 && den == 1 {
        let tag = rc
            .split('.')
            .nth(2)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        return tag.map(ToString::to_string).ok_or_else(|| {
            PackErr::new(
                "aifina.tax.invalid_vat_rate_code",
                format!("bad topup `{rc}`"),
                "Provide numeric rate tag in rule_code segment 2",
            )
        });
    }
    if den == 100 + num {
        Ok(format!("{num}/{den}"))
    } else if den == 100 {
        Ok(num.to_string())
    } else {
        Err(PackErr::new(
            "aifina.tax.invalid_vat_rate_code",
            format!("unsupported rate {num}/{den}"),
            "Use standard N/100 or N/(100+N) rational rate",
        ))
    }
}

/// Derives `(net, vat, gross, vat_rate_code)` algebraically from `(rule, base_minor, tax_minor)`.
pub fn derive_committed_amounts(
    rule: Option<(&str, i64, i64)>,
    base_minor: i64,
    tax_minor: i64,
) -> Result<(i64, i64, i64, String), PackErr> {
    let code = rate_code_from_rule(rule)?;
    let Some((_, num, den)) = rule else {
        return Ok((base_minor, 0, base_minor, code));
    };
    if num == 1 && den == 1 {
        return Ok((0, tax_minor, tax_minor, code));
    }
    let gross = checked_gl_i64(
        i128::from(base_minor) + i128::from(tax_minor),
        "gross_minor",
    )?;
    Ok((base_minor, tax_minor, gross, code))
}

/// Evaluates `ru.vat.codec.derive_amounts` under `aifina:localization@2.0.0`.
pub fn evaluate_derive_amounts(
    req: &BatchEvalRequest,
    _policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let ccy = req_str(facts, "currency")?;
    let base_obj = req_obj(facts, "base")?;
    let tax_obj = req_obj(facts, "tax")?;
    let base_minor = req_minor_str(base_obj, "minor")?;
    let tax_minor = req_minor_str(tax_obj, "minor")?;
    let rule = match opt_str(facts, "rule_code")? {
        Some(rc) => Some((rc, req_i64(facts, "rate_num")?, req_i64(facts, "rate_den")?)),
        None => None,
    };
    let (net, vat, gross, vat_rate_code) = derive_committed_amounts(rule, base_minor, tax_minor)?;
    let res_jcs = jcs_obj(&[
        ("gross", wire_money(gross, ccy)),
        ("net", wire_money(net, ccy)),
        ("vat", wire_money(vat, ccy)),
        ("vat_rate_code", JVal::Str(vat_rate_code.clone())),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "derived_amounts",
        res_jcs,
    );
    let summary = jcs_obj(&[("vat_rate_code", JVal::Str(vat_rate_code))]);
    Ok((vec![item], summary))
}
