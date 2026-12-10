//! Single-person payroll procedures over a host-prefetched batch and installed release.
#![forbid(unsafe_code)]

pub(super) mod cash_withholding;
pub(super) mod form_6ndfl;
pub(super) mod form_efs1;
pub(super) mod form_rsv_psv;
pub(super) mod garnishment;
pub(super) mod ks_evaluator;
pub(super) mod monthly_contributions;
#[cfg(test)]
mod statutory_smoke;

use crate::declarations::attribute as xml_attr;
use crate::json::*;
use crate::math::{PackErr, RoundingMode, checked_gl_i64, div_rounded_i128, parse_rounding_mode};
use crate::osno::{
    attr_i64, make_delta, money_field, mul_div, opt_money_field, parse_iso_date, wire_money,
};
use crate::vat::DeltaOut;
use alloc::{format, string::String, vec::Vec};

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

pub(super) fn format_dec2(minor: i64) -> String {
    let (neg, abs) = (if minor < 0 { "-" } else { "" }, minor.unsigned_abs());
    format!("{neg}{}.{:02}", abs / 100, abs % 100)
}

pub(super) fn whole_rubles_half_up(minor: i64) -> Result<i64, PackErr> {
    checked_gl_i64(
        div_rounded_i128(i128::from(minor), 1, RoundingMode::WholeUnitHalfUp)? / 100,
        "whole rubles",
    )
}

pub(super) fn checked_kbk(raw: &str) -> Result<&str, PackErr> {
    if raw.len() != 20 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PackErr::invalid(format!("invalid 20-digit KBK `{raw}`")));
    }
    Ok(raw)
}

pub(super) fn acc_i128(acc: &mut i128, delta: i64, label: &str) -> Result<(), PackErr> {
    *acc = acc
        .checked_add(i128::from(delta))
        .ok_or_else(|| PackErr::invalid(format!("{label} overflow")))?;
    Ok(())
}

pub(super) fn req_rub(obj: &JObj, key: &str) -> Result<i64, PackErr> {
    money_field(obj, key, "RUB")
}

pub(super) fn opt_rub(obj: &JObj, key: &str) -> Result<i64, PackErr> {
    opt_money_field(obj, key, "RUB")
}

pub(super) fn opt_attr(obj: &JObj, key: &str, attr_name: &str) -> Result<String, PackErr> {
    match opt_str(obj, key)? {
        Some(v) if !v.trim().is_empty() => Ok(format!(r#" {attr_name}="{}""#, xml_attr(v)?)),
        _ => Ok(String::new()),
    }
}
