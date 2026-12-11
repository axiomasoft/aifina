//! Offline UTF-8 FTS StatForm XML generator (PP RF No. 891) with pure integer math.

#![forbid(unsafe_code)]

use super::{Direction, EaeuCompliancePolicy, validate_tnved_and_weight};
use crate::edo::{format_minor_2, push_close, push_elem};
use crate::math::{PackErr, RoundingMode, div_rounded_i128};
use alloc::{
    borrow::ToOwned,
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

/// Single direct EAEU export/import item fed into FTS StatForm aggregation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatFormLineInput {
    /// ISO2 or OKSM partner country code.
    pub country_code: String,
    /// Invoice currency code (3-char uppercase).
    pub currency: String,
    /// Ten-digit TN VED commodity code.
    pub tnved_10: String,
    /// Positive gross weight in milligrams (`> 0`).
    pub gross_weight_mg: i64,
    /// Positive invoice amount in minor units (`> 0`).
    pub invoice_minor: i64,
    /// Signed warehouse quantity in micros (`10^6`).
    pub qty_micro: i64,
    /// Exact rational exchange rate numerator (`> 0`).
    pub fx_num: i64,
    /// Exact rational exchange rate denominator (`> 0`).
    pub fx_den: i64,
}

/// One FTS StatForm XML package (`<= 999` lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatFormPackage {
    /// 1-based package sequence number.
    pub package_index: usize,
    /// Total packages produced for this filing batch.
    pub package_count: usize,
    /// Number of aggregated `<Item>` lines in this package (`1..=999`).
    pub line_count: usize,
    /// Total rounded weight in thousandths of a kilogram (grams).
    pub total_gross_weight_g: i128,
    /// Sum of invoice amounts in minor units across package lines.
    pub total_invoice_minor: i64,
    /// Sum of USD statistical values in minor units across package lines.
    pub total_stat_value_minor: i64,
    /// Canonical UTF-8 XML bytes.
    pub xml_bytes: Vec<u8>,
}

/// Converts positive milligrams to thousandths of a kg (`0.001 kg`) via [`div_rounded_i128`].
pub fn format_mg_as_kg3(mg: i128, mode: RoundingMode) -> Result<(i128, String), PackErr> {
    if mg <= 0 {
        return Err(PackErr::invalid("gross weight must be positive"));
    }
    let g = div_rounded_i128(mg, 1_000, mode)?;
    Ok((g, format!("{}.{:03}", g / 1_000, g % 1_000)))
}

fn apply_fx(amount: i64, num: i64, den: i64, mode: RoundingMode) -> Result<i64, PackErr> {
    if num <= 0 || den <= 0 {
        return Err(PackErr::invalid(
            "FX rate numerator and denominator must be > 0",
        ));
    }
    let prod = i128::from(amount)
        .checked_mul(i128::from(num))
        .ok_or_else(|| PackErr::invalid("FX multiply overflow"))?;
    let rounded = div_rounded_i128(prod, i128::from(den), mode)?;
    i64::try_from(rounded).map_err(|_| PackErr::invalid("FX result overflow"))
}

/// Aggregates EAEU items by `(country, currency, tnved_10)`, splits at `<= 999` lines,
/// and encodes canonical UTF-8 XML bytes.
pub fn generate_statform_packages(
    policy: &EaeuCompliancePolicy,
    declarant: (&str, &str),
    filing: (&str, Direction, Option<&str>),
    items: &[StatFormLineInput],
) -> Result<Vec<StatFormPackage>, PackErr> {
    let ((inn, name), (month, dir, supersedes)) = (declarant, filing);
    let inn_ok = matches!(inn.len(), 10 | 12) && inn.bytes().all(|b| b.is_ascii_digit());
    let mb = month.as_bytes();
    let m_ok =
        mb.len() == 7 && mb[4] == b'-' && mb[..4].iter().chain(&mb[5..]).all(u8::is_ascii_digit);
    if !inn_ok || name.trim().is_empty() || !m_ok || items.is_empty() {
        return Err(PackErr::invalid(
            "invalid declarant, reporting month, or empty items",
        ));
    }
    type Agg = (String, i128, i64, i64, i64, i64);
    let mut agg: BTreeMap<(String, String, String), Agg> = BTreeMap::new();
    for x in items {
        let c = policy.normalize_country(&x.country_code)?;
        let (tnved, mg) = validate_tnved_and_weight(Some(&x.tnved_10), Some(x.gross_weight_mg))?;
        if x.invoice_minor <= 0 || x.currency.len() != 3 {
            return Err(PackErr::invalid(
                "invoice amount must be positive and currency 3 chars",
            ));
        }
        let key = (c.iso2.clone(), x.currency.clone(), tnved.to_owned());
        if let Some(r) = agg.get_mut(&key) {
            if r.4 != x.fx_num || r.5 != x.fx_den {
                return Err(PackErr::invalid(
                    "conflicting FX rate within statform group",
                ));
            }
            r.1 =
                r.1.checked_add(i128::from(mg))
                    .ok_or_else(|| PackErr::invalid("weight overflow"))?;
            r.2 =
                r.2.checked_add(x.invoice_minor)
                    .ok_or_else(|| PackErr::invalid("amount overflow"))?;
            r.3 =
                r.3.checked_add(x.qty_micro)
                    .ok_or_else(|| PackErr::invalid("qty overflow"))?;
        } else {
            agg.insert(
                key,
                (
                    c.oksm.clone(),
                    i128::from(mg),
                    x.invoice_minor,
                    x.qty_micro,
                    x.fx_num,
                    x.fx_den,
                ),
            );
        }
    }
    let rows: Vec<_> = agg.into_iter().collect();
    let pkg_cnt = rows.len().div_ceil(policy.statform_max_lines);
    let dir_s = if dir == Direction::Export {
        "EXPORT"
    } else {
        "IMPORT"
    };
    let mut out = Vec::with_capacity(pkg_cnt);
    for (idx, chunk) in rows.chunks(policy.statform_max_lines).enumerate() {
        let (pi, pc, lc) = (
            (idx + 1).to_string(),
            pkg_cnt.to_string(),
            chunk.len().to_string(),
        );
        let mut xml = String::from(r#"<?xml version="1.0" encoding="UTF-8"?>"#);
        let mut root = vec![
            ("formatVersion", policy.statform_format_version.as_str()),
            ("reportingMonth", month),
            ("direction", dir_s),
            ("packageIndex", &pi),
            ("packageCount", &pc),
            ("lineCount", &lc),
        ];
        if let Some(sup) = supersedes.map(str::trim).filter(|s| !s.is_empty()) {
            root.push(("supersedesRegNo", sup));
        }
        push_elem(&mut xml, "StatForm", &root, false);
        push_elem(
            &mut xml,
            "Declarant",
            &[("inn", inn), ("name", name.trim())],
            true,
        );
        push_elem(&mut xml, "Goods", &[], false);
        let (mut tg, mut ti, mut ts) = (0_i128, 0_i64, 0_i64);
        for (li, ((iso2, ccy, tnved), (oksm, mg, inv, qty, fx_num, fx_den))) in
            chunk.iter().enumerate()
        {
            let (g, kg) = format_mg_as_kg3(*mg, policy.rounding_mode)?;
            let st = apply_fx(*inv, *fx_num, *fx_den, policy.rounding_mode)?;
            tg = tg
                .checked_add(g)
                .ok_or_else(|| PackErr::invalid("weight overflow"))?;
            ti = ti
                .checked_add(*inv)
                .ok_or_else(|| PackErr::invalid("invoice overflow"))?;
            ts = ts
                .checked_add(st)
                .ok_or_else(|| PackErr::invalid("stat overflow"))?;
            let (no, is, ss, qs) = (
                (li + 1).to_string(),
                format_minor_2(*inv),
                format_minor_2(st),
                qty.to_string(),
            );
            push_elem(
                &mut xml,
                "Item",
                &[
                    ("lineNo", &no),
                    ("countryCode", iso2),
                    ("countryOksm", oksm),
                    ("tnvedCode", tnved),
                    ("currency", ccy),
                    ("grossWeightKg", &kg),
                    ("invoiceAmount", &is),
                    ("statValueUsd", &ss),
                    ("quantityMicro", &qs),
                ],
                true,
            );
        }
        push_close(&mut xml, "Goods");
        let (tkg, tinv, tstat) = (
            format!("{}.{:03}", tg / 1_000, tg % 1_000),
            format_minor_2(ti),
            format_minor_2(ts),
        );
        push_elem(
            &mut xml,
            "Totals",
            &[
                ("totalLines", &lc),
                ("totalGrossWeightKg", &tkg),
                ("totalInvoiceAmount", &tinv),
                ("totalStatValueUsd", &tstat),
            ],
            true,
        );
        push_close(&mut xml, "StatForm");
        out.push(StatFormPackage {
            package_index: idx + 1,
            package_count: pkg_cnt,
            line_count: chunk.len(),
            total_gross_weight_g: tg,
            total_invoice_minor: ti,
            total_stat_value_minor: ts,
            xml_bytes: xml.into_bytes(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_ports::XsdValidator;
    use aifina_xml_xsd::Libxml2XsdValidator;

    #[test]
    fn statform_xml_validates_against_atcp_xsd() {
        let policy_jcs = r#"{"eaeu_countries":{"BY":{"iso2":"BY","kvo_b2c_art147":"48","oksm":"112"}},"eaeu_policy":{"forms":{"b2c_art147_kvos":"48 49 50 51","import_knd":"1151088","statform_format_version":"1.0","statform_schema_id":"FTS_STATFORM_PP891"},"windows":{"rounding_mode":"HALF_UP","statform_max_lines":999}}}"#;
        let policy = EaeuCompliancePolicy::from_jcs(policy_jcs).expect("parse EAEU policy");
        let items = [StatFormLineInput {
            country_code: "BY".into(),
            currency: "RUB".into(),
            tnved_10: "6109100000".into(),
            gross_weight_mg: 1_250_000,
            invoice_minor: 1_000_000,
            qty_micro: 2_000_000,
            fx_num: 1,
            fx_den: 90,
        }];
        let pkgs = generate_statform_packages(
            &policy,
            ("7707083893", "ООО Экспортер"),
            ("2026-12", Direction::Export, None),
            &items,
        )
        .expect("generate statform");
        assert_eq!(pkgs.len(), 1);
        let mut validator = Libxml2XsdValidator::new();
        validator.register_schema(
            "FTS_STATFORM_PP891",
            include_bytes!("../../../atcp/schemas/fts_statform_pp891.xsd").to_vec(),
        );
        let report = validator
            .validate(&pkgs[0].xml_bytes, "FTS_STATFORM_PP891")
            .expect("XSD validate");
        assert!(
            report.valid,
            "StatForm XSD violations: {:?}",
            report.violations
        );
    }
}
