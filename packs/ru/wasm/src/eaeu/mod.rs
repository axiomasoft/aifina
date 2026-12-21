//! Pure RU EAEU compliance policy, country normalizer, and FTS StatForm XML compiler.

#![forbid(unsafe_code)]

pub mod statform_xml;
#[cfg(test)]
mod statform_xml_tests;

use crate::json::{JVal, parse_json, req_i64, req_obj, req_str};
use crate::math::{PackErr, RoundingMode};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::{String, ToString},
};

/// Signed EAEU partner country metadata loaded from the RU compliance pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EaeuCountry {
    /// Two-letter ISO 3166-1 alpha-2 code (`BY`, `KZ`, `AM`, `KG`).
    pub iso2: String,
    /// Three-digit OKSM code (`112`, `398`, `051`, `417`).
    pub oksm: String,
    /// Signed KVO code for B2C e-commerce under Art. 147 NK RF (`48..51`).
    pub kvo_b2c_art147: String,
}

/// Direction of cross-border EAEU movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Export from RU to EAEU.
    Export,
    /// Import from EAEU to RU.
    Import,
}

/// Parsed RU EAEU compliance policy loaded from a verified JCS policy snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EaeuCompliancePolicy {
    /// Partner countries keyed by uppercase ISO2 code.
    pub countries: BTreeMap<String, EaeuCountry>,
    /// Max lines per FTS StatForm XML package (`1..=999`).
    pub statform_max_lines: usize,
    /// Registered schema identifier (`FTS_STATFORM_PP891`).
    pub statform_schema_id: String,
    /// Format version for StatForm XML (`1.0`).
    pub statform_format_version: String,
    /// Indirect-tax import declaration KND (`1151088`).
    pub import_knd: String,
    /// Explicit rounding mode from policy snapshot.
    pub rounding_mode: RoundingMode,
}

impl EaeuCompliancePolicy {
    /// Parse EAEU policy from a canonical JCS `policy_snapshot_json`.
    pub fn from_jcs(snapshot_jcs: &str) -> Result<Self, PackErr> {
        let root_val = parse_json(snapshot_jcs)?;
        let JVal::Object(root) = &root_val else {
            return Err(PackErr::invalid("EAEU policy snapshot must be an object"));
        };
        let countries_obj = req_obj(root, "eaeu_countries")?;
        let mut countries = BTreeMap::new();
        for (code, val) in countries_obj {
            let JVal::Object(f) = val else {
                return Err(PackErr::invalid("country entry must be an object"));
            };
            let iso2 = req_str(f, "iso2")?.to_string();
            let oksm = req_str(f, "oksm")?.to_string();
            let kvo = req_str(f, "kvo_b2c_art147")?.to_string();
            if iso2.trim().is_empty() || oksm.trim().is_empty() || kvo.trim().is_empty() {
                return Err(PackErr::invalid(code));
            }
            countries.insert(
                iso2.clone(),
                EaeuCountry {
                    iso2,
                    oksm,
                    kvo_b2c_art147: kvo,
                },
            );
        }
        let policy = req_obj(root, "eaeu_policy")?;
        let windows = req_obj(policy, "windows")?;
        let forms = req_obj(policy, "forms")?;
        let max_lines_i64 = req_i64(windows, "statform_max_lines")?;
        let max_lines = usize::try_from(max_lines_i64)
            .map_err(|_| PackErr::invalid("invalid statform_max_lines"))?;
        let kvos: BTreeSet<&str> = req_str(forms, "b2c_art147_kvos")?
            .split_whitespace()
            .collect();
        if !(1..=999).contains(&max_lines)
            || countries
                .values()
                .any(|c| !kvos.contains(c.kvo_b2c_art147.as_str()))
        {
            return Err(PackErr::invalid("invalid EAEU policy bounds or KVO set"));
        }
        let rounding_mode = match req_str(windows, "rounding_mode")? {
            "HALF_UP" | "half-up" => RoundingMode::HalfUp,
            "HALF_EVEN" | "half-even" => RoundingMode::HalfEven,
            "FLOOR" | "floor" => RoundingMode::Floor,
            "CEIL" | "ceil" => RoundingMode::Ceil,
            "WHOLE_UNIT_HALF_UP" | "whole-unit-half-up" => RoundingMode::WholeUnitHalfUp,
            _ => return Err(PackErr::invalid("unsupported EAEU rounding_mode")),
        };
        Ok(Self {
            countries,
            statform_max_lines: max_lines,
            statform_schema_id: req_str(forms, "statform_schema_id")?.to_string(),
            statform_format_version: req_str(forms, "statform_format_version")?.to_string(),
            import_knd: req_str(forms, "import_knd")?.to_string(),
            rounding_mode,
        })
    }

    /// Normalizes an ISO2 (`BY/KZ/AM/KG`) or OKSM (`112/398/051/417`) partner country code.
    pub fn normalize_country(&self, raw: &str) -> Result<&EaeuCountry, PackErr> {
        let c = raw.trim().to_ascii_uppercase();
        self.countries
            .get(&c)
            .or_else(|| self.countries.values().find(|x| x.oksm == c))
            .ok_or_else(|| PackErr::invalid("unknown EAEU partner country"))
    }
}

/// Validates a 10-digit TN VED code and strictly positive `gross_weight_mg`.
pub fn validate_tnved_and_weight(
    tnved: Option<&str>,
    gross_weight_mg: Option<i64>,
) -> Result<(&str, i64), PackErr> {
    let code = tnved.map(str::trim).unwrap_or("");
    let mg = gross_weight_mg.unwrap_or(0);
    if code.len() != 10 || !code.bytes().all(|b| b.is_ascii_digit()) || mg <= 0 {
        return Err(PackErr::invalid(
            "10-digit TN VED and gross_weight_mg > 0 required",
        ));
    }
    Ok((code, mg))
}
