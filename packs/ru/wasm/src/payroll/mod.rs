//! Single-person payroll procedures over a host-prefetched batch and installed release.
#![forbid(unsafe_code)]

pub(super) mod cash_withholding;
pub(super) mod garnishment;
pub(super) mod monthly_contributions;

use crate::json::*;
use crate::math::{PackErr, RoundingMode, checked_gl_i64, parse_rounding_mode};
use crate::osno::{attr_i64, make_delta, money_field, mul_div, parse_iso_date, wire_money};
use crate::vat::DeltaOut;
use alloc::{format, vec::Vec};

struct Policy<'a> {
    catalog: &'a JObj,
    row: &'a JObj,
    tariffs: &'a JObj,
    currency: &'a str,
}

impl<'a> Policy<'a> {
    fn load(batch: &'a JObj, year: &str) -> Result<Self, PackErr> {
        let catalog = req_obj(batch, "catalog_attrs")?;
        let row = req_obj(req_obj(catalog, "payroll_statutory")?, year)?;
        let tariffs = req_obj(req_obj(catalog, "earnings_tariffs")?, year)?;
        let currency = req_str(row, "currency")?;
        if req_str(batch, "currency")? != currency || currency != "RUB" {
            return Err(PackErr::invalid("invalid payroll currency"));
        }
        Ok(Self {
            catalog,
            row,
            tariffs,
            currency,
        })
    }

    fn amount(&self, obj: &JObj, key: &str) -> Result<i64, PackErr> {
        money_field(obj, key, self.currency)
    }

    fn money(&self, value: i64) -> JVal {
        wire_money(value, self.currency)
    }
}

fn string(value: &str) -> JVal {
    JVal::Str(value.into())
}

fn encoded(obj: &JObj, key: &str) -> Result<JVal, PackErr> {
    parse_json(req_str(obj, key)?)
}

fn rate(base: i64, rule: &JObj, required: RoundingMode) -> Result<i64, PackErr> {
    let rounding = parse_rounding_mode(req_str(rule, "rounding_mode")?)?;
    let num = req_i64(rule, "rate_num")?;
    let den = req_i64(rule, "rate_den")?;
    if rounding != required || !(0..=den).contains(&num) {
        return Err(PackErr::invalid("invalid payroll rate or rounding mode"));
    }
    mul_div(base, num, den, rounding, "payroll tax")
}
