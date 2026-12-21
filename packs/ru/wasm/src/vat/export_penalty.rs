//! Signed segments are inclusive day ordinals from statutory start, independent of the VAT deadline.
use super::DeltaOut;
use crate::{
    json::{
        JVal, as_obj, jcs_obj, parse_json, req_arr, req_i64, req_minor_str, req_obj, req_str,
        to_jcs_string,
    },
    math::{PackErr, RoundingMode, checked_gl_i64, div_rounded_i128, parse_rounding_mode},
};
use alloc::{string::ToString, vec, vec::Vec};
use sha2::{Digest, Sha256};

fn ordinal(raw: &str) -> Result<i64, PackErr> {
    let (year, month, day) = crate::osno::parse_iso_date(raw)?;
    Ok(crate::osno::days_from_civil(year, month, day))
}

fn segment_amount(
    outstanding: i64,
    rate_num: i64,
    rate_den: i64,
    days: i64,
    band: i64,
    rounding: RoundingMode,
) -> Result<i128, PackErr> {
    let bad = || PackErr::invalid("invalid export penalty schedule or balance");
    let numerator = (i128::from(outstanding) * i128::from(rate_num))
        .checked_mul(i128::from(days))
        .ok_or_else(bad)?;
    let divisor = if band == 2 { 150 } else { 300 };
    div_rounded_i128(numerator, i128::from(rate_den) * divisor, rounding)
}

pub(super) fn run(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let bad = || PackErr::invalid("invalid export penalty schedule or balance");
    let input = parse_json(snapshot)?;
    let root = as_obj(&input, "expiry")?;
    let vat = req_obj(root, "principal")?;
    let principal = req_minor_str(vat, "minor")?;
    let currency = req_str(vat, "currency")?;
    let rule = req_obj(root, "schedule")?;
    let code = req_str(rule, "procedure")?;
    let last = req_i64(root, "eligibleDays")?;
    if code != "ru.vat.export_penalty"
        || currency != "RUB"
        || req_str(rule, "currency")? != currency
        || ordinal(req_str(root, "asOf")?)? - ordinal(req_str(rule, "start")?)? + 1 != last
        || principal < 0
        || last < 1
        || req_arr(rule, "bands")? != [JVal::Int(300), JVal::Int(150), JVal::Int(300)]
    {
        return Err(bad());
    }
    let mut next = 1;
    let mut band = 1;
    let mut total = 0i128;
    let mut amounts = Vec::new();
    for row in req_arr(rule, "segments")? {
        let s = as_obj(row, "segment")?;
        let from = req_i64(s, "fromDay")?;
        let through = req_i64(s, "throughDay")?;
        let index = req_i64(s, "band")?;
        let n = req_i64(s, "rateNum")?;
        let d = req_i64(s, "rateDen")?;
        let rounding = parse_rounding_mode(req_str(s, "rounding")?)?;
        let outstanding = match s.get("outstanding") {
            Some(JVal::Str(basis)) if basis == "RECALCULATED_VAT" => principal,
            Some(JVal::Object(m)) if req_str(m, "currency")? == currency => {
                req_minor_str(m, "minor")?
            }
            _ => return Err(bad()),
        };
        if from != next
            || through < from
            || index < band
            || index > 3
            || index > band + 1
            || (from == 1 && index != 1)
            || !(0..=principal).contains(&outstanding)
            || n < 0
            || d <= 0
        {
            return Err(bad());
        }
        next = through.checked_add(1).ok_or_else(bad)?;
        band = index;
        if from > last {
            continue;
        }
        let days = through.min(last) - from + 1;
        let amount = segment_amount(outstanding, n, d, days, band, rounding)?;
        total = total.checked_add(amount).ok_or_else(bad)?;
        amounts.push(JVal::Str(checked_gl_i64(amount, "segment")?.to_string()));
    }
    if next <= last {
        return Err(bad());
    }
    let digest = crate::hex_encode(&Sha256::digest(to_jcs_string(&root["schedule"])));
    Ok(vec![DeltaOut {
        entry_kind: "PENALTY_ACCRUAL".into(),
        sign: 1,
        base_minor: principal,
        tax_minor: checked_gl_i64(total, "penalty")?,
        gl_account_code: None,
        tags: vec![],
        metadata_json: jcs_obj(&[
            ("currency", JVal::Str(currency.into())),
            ("procedure", JVal::Str(code.into())),
            ("ruleDigest", JVal::Str(digest)),
            ("segmentTotals", JVal::Array(amounts)),
        ]),
    }])
}
