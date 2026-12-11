//! Batch-prefetched simplified tax procedures. The host supplies catalog attributes
//! from the effective installed pack and monetary facts in the filing currency.
#![forbid(unsafe_code)]

pub mod asset_quarter;
pub mod cash;
mod kudir_category_lattice;
pub mod lot;
pub mod onboarding;
mod tax_and_ip_contributions;
mod threshold_state_machine;

use crate::json::{JObj, JVal, as_obj, parse_json, req_minor_str, req_obj, req_str};
use crate::math::{
    PackErr, RoundingMode, checked_gl_i64, div_rounded_i128, parse_i64_str, parse_rounding_mode,
};
use crate::vat::DeltaOut;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub(super) fn run(code: &str, snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let value = parse_json(snapshot)?;
    let batch = as_obj(&value, "batch")?;
    let catalog = req_obj(batch, "catalog_attrs")?;
    let policy = req_obj(req_obj(catalog, "usn")?, "policy")?;
    let currency = req_str(policy, "currency")?;
    let ctx = Context {
        catalog,
        policy,
        currency,
        rounding: parse_rounding_mode(req_str(policy, "rounding_mode")?)?,
    };
    match code {
        "RU_USN_THRESHOLD_EVAL" => threshold_state_machine::run(batch, &ctx),
        "RU_USN_TAX_AND_IP_CALC" => tax_and_ip_contributions::run(batch, &ctx),
        _ => kudir_category_lattice::run(batch, &ctx),
    }
}

struct Context<'a> {
    catalog: &'a JObj,
    policy: &'a JObj,
    currency: &'a str,
    rounding: RoundingMode,
}

impl<'a> Context<'a> {
    fn year(&self, year: i64) -> Result<&'a JObj, PackErr> {
        req_obj(req_obj(self.catalog, "usn_year")?, &year.to_string())
    }
    fn money(&self, row: &JObj, key: &str) -> Result<i64, PackErr> {
        let amount = req_obj(row, key)?;
        if req_str(amount, "currency")? != self.currency {
            return Err(PackErr::invalid(format!("currency mismatch in {key}")));
        }
        req_minor_str(amount, "minor")
    }
    fn wire(&self, amount: i64) -> JVal {
        JVal::Object(JObj::from([
            ("minor".into(), JVal::Str(amount.to_string())),
            ("currency".into(), JVal::Str(self.currency.into())),
        ]))
    }
    fn share(&self, amount: i64, num: i64, den: i64) -> Result<i64, PackErr> {
        checked_gl_i64(
            div_rounded_i128(
                i128::from(amount) * i128::from(num),
                i128::from(den),
                self.rounding,
            )?,
            "share",
        )
    }
}

fn attr(row: &JObj, key: &str) -> Result<i64, PackErr> {
    let value = parse_i64_str(req_str(row, key)?)?;
    if value < 0 {
        return Err(PackErr::invalid(format!("negative policy parameter {key}")));
    }
    Ok(value)
}

fn delta(kind: &str, base: i64, tax: i64, metadata_json: String) -> DeltaOut {
    DeltaOut {
        entry_kind: kind.into(),
        sign: if base < 0 || tax < 0 { -1 } else { 1 },
        base_minor: base.abs(),
        tax_minor: tax.abs(),
        gl_account_code: None,
        tags: Vec::new(),
        metadata_json,
    }
}

// Fixed-width ISO dates sort chronologically in both store snapshots.
pub(crate) fn date_parts(date: &str) -> Result<(i64, u8, u8), PackErr> {
    let bad = || PackErr::invalid("expected YYYY-MM-DD");
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 4 | 7) || b.is_ascii_digit())
    {
        return Err(bad());
    }
    let y: i64 = date[..4].parse().map_err(|_| bad())?;
    let m: u8 = date[5..7].parse().map_err(|_| bad())?;
    let d: u8 = date[8..].parse().map_err(|_| bad())?;
    let last = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return Err(bad()),
    };
    if y == 0 || d == 0 || d > last {
        return Err(bad());
    }
    Ok((y, m, d))
}
