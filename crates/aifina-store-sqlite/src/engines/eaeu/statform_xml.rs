//! Offline UTF-8 FTS StatForm XML generator (PP RF No. 891) with integer math and XSD validation.
use super::{EaeuCompliancePolicy, bad422, validate_tnved_and_weight};
use aifina_config_marketplaces::compliance::Direction;
use aifina_core::{
    CurrencyCode, ProblemDetails, RationalRate, RoundingMode, apply_rational_rate, div_rounded,
};
use aifina_ports::{XsdValidationReport, XsdValidator};
use quick_xml::{
    Writer,
    events::{BytesEnd, BytesStart, Event},
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Single direct EAEU export/import item fed into FTS StatForm aggregation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatFormLineInput {
    /// ISO2 or OKSM partner country code.
    pub country_code: String,
    /// Invoice currency code.
    pub currency: CurrencyCode,
    /// Ten-digit TN VED commodity code.
    pub tnved_10: String,
    /// Positive gross weight in milligrams (`> 0`).
    pub gross_weight_mg: i64,
    /// Positive invoice amount in minor units (`> 0`).
    pub invoice_minor: i64,
    /// Signed warehouse quantity in micros (`10^6`).
    pub qty_micro: i64,
    /// Exact rational exchange rate from `currency` minor units to USD minor units.
    pub fx_to_usd: RationalRate,
}
/// One XSD-validated FTS StatForm XML package (`<= 999` lines).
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
    /// SHA-256 hex digest of `xml_bytes`.
    pub sha256_hex: String,
    /// Offline XSD validation receipt.
    pub validation_report: XsdValidationReport,
}
/// Converts positive milligrams to thousandths of a kg (`0.001 kg`) via [`div_rounded`].
pub fn format_mg_as_kg3(mg: i128, mode: RoundingMode) -> Result<(i128, String), ProblemDetails> {
    if mg <= 0 {
        return Err(bad422("gross weight must be positive"));
    }
    let g = div_rounded(mg, 1_000, mode).map_err(bad422)?;
    Ok((g, format!("{}.{:03}", g / 1_000, g % 1_000)))
}
/// Formats signed minor units as an exact 2-decimal string without floating-point math.
#[must_use]
pub fn format_minor_2(minor: i64) -> String {
    let u = minor.unsigned_abs();
    format!(
        "{}{}.{:02}",
        if minor < 0 { "-" } else { "" },
        u / 100,
        u % 100
    )
}
fn elem(
    w: &mut Writer<Vec<u8>>,
    tag: &str,
    attrs: &[(&str, &str)],
    empty: bool,
) -> Result<(), ProblemDetails> {
    let mut e = BytesStart::new(tag);
    attrs.iter().for_each(|&(k, v)| e.push_attribute((k, v)));
    w.write_event(if empty {
        Event::Empty(e)
    } else {
        Event::Start(e)
    })
    .map_err(bad422)
}
/// Aggregates EAEU items by `(country, currency, tnved_10)`, splits at `<= 999` lines,
/// encodes UTF-8 XML, and validates every package offline via [`XsdValidator`].
pub fn generate_statform_packages(
    policy: &EaeuCompliancePolicy,
    declarant: (&str, &str),
    filing: (&str, Direction, Option<&str>),
    items: &[StatFormLineInput],
    validator: &dyn XsdValidator,
) -> Result<Vec<StatFormPackage>, ProblemDetails> {
    let ((inn, name), (month, dir, supersedes)) = (declarant, filing);
    let inn_ok = matches!(inn.len(), 10 | 12) && inn.bytes().all(|b| b.is_ascii_digit());
    let mb = month.as_bytes();
    let m_ok =
        mb.len() == 7 && mb[4] == b'-' && mb[..4].iter().chain(&mb[5..]).all(u8::is_ascii_digit);
    if !inn_ok || name.trim().is_empty() || !m_ok || items.is_empty() {
        return Err(bad422("invalid declarant, reporting month, or empty items"));
    }
    type Agg = (String, i128, i64, i64, RationalRate);
    let mut agg: BTreeMap<(String, CurrencyCode, String), Agg> = BTreeMap::new();
    for x in items {
        let c = policy.normalize_country(&x.country_code)?;
        let (tnved, mg) = validate_tnved_and_weight(Some(&x.tnved_10), Some(x.gross_weight_mg))?;
        if x.invoice_minor <= 0 {
            return Err(bad422("invoice amount must be positive"));
        }
        let key = (c.iso2.clone(), x.currency, tnved.to_owned());
        if let Some(r) = agg.get_mut(&key) {
            if r.4 != x.fx_to_usd {
                return Err(bad422("conflicting FX rate within statform group"));
            }
            r.1 =
                r.1.checked_add(i128::from(mg))
                    .ok_or_else(|| bad422("weight overflow"))?;
            r.2 =
                r.2.checked_add(x.invoice_minor)
                    .ok_or_else(|| bad422("amount overflow"))?;
            r.3 =
                r.3.checked_add(x.qty_micro)
                    .ok_or_else(|| bad422("qty overflow"))?;
        } else {
            agg.insert(
                key,
                (
                    c.oksm.clone(),
                    i128::from(mg),
                    x.invoice_minor,
                    x.qty_micro,
                    x.fx_to_usd,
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
        let mut w = Writer::new(br#"<?xml version="1.0" encoding="UTF-8"?>"#.to_vec());
        let (pi, pc, lc) = (
            (idx + 1).to_string(),
            pkg_cnt.to_string(),
            chunk.len().to_string(),
        );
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
        elem(&mut w, "StatForm", &root, false)?;
        elem(
            &mut w,
            "Declarant",
            &[("inn", inn), ("name", name.trim())],
            true,
        )?;
        elem(&mut w, "Goods", &[], false)?;
        let (mut tg, mut ti, mut ts) = (0i128, 0i64, 0i64);
        for (li, ((iso2, ccy, tnved), (oksm, mg, inv, qty, fx))) in chunk.iter().enumerate() {
            let (g, kg) = format_mg_as_kg3(*mg, policy.windows.rounding_mode)?;
            let st =
                apply_rational_rate(*inv, *fx, policy.windows.rounding_mode).map_err(bad422)?;
            tg = tg.checked_add(g).ok_or_else(|| bad422("weight overflow"))?;
            ti = ti
                .checked_add(*inv)
                .ok_or_else(|| bad422("invoice overflow"))?;
            ts = ts.checked_add(st).ok_or_else(|| bad422("stat overflow"))?;
            let (no, is, ss, qs) = (
                (li + 1).to_string(),
                format_minor_2(*inv),
                format_minor_2(st),
                qty.to_string(),
            );
            let a = [
                ("lineNo", &*no),
                ("countryCode", iso2),
                ("countryOksm", oksm),
                ("tnvedCode", tnved),
                ("currency", ccy.as_str()),
                ("grossWeightKg", &kg),
                ("invoiceAmount", &is),
                ("statValueUsd", &ss),
                ("quantityMicro", &qs),
            ];
            elem(&mut w, "Item", &a, true)?;
        }
        w.write_event(Event::End(BytesEnd::new("Goods")))
            .map_err(bad422)?;
        let (tkg, tinv, tstat) = (
            format!("{}.{:03}", tg / 1_000, tg % 1_000),
            format_minor_2(ti),
            format_minor_2(ts),
        );
        let ta = [
            ("totalLines", &*lc),
            ("totalGrossWeightKg", &tkg),
            ("totalInvoiceAmount", &tinv),
            ("totalStatValueUsd", &tstat),
        ];
        elem(&mut w, "Totals", &ta, true)?;
        w.write_event(Event::End(BytesEnd::new("StatForm")))
            .map_err(bad422)?;
        let xml_bytes = w.into_inner();
        let report = validator.validate(&xml_bytes, &policy.statform_schema_id)?;
        if !report.valid {
            return Err(bad422(
                report
                    .violations
                    .first()
                    .map_or("XSD rejected", |v| v.message.as_str()),
            ));
        }
        out.push(StatFormPackage {
            package_index: idx + 1,
            package_count: pkg_cnt,
            line_count: chunk.len(),
            total_gross_weight_g: tg,
            total_invoice_minor: ti,
            total_stat_value_minor: ts,
            sha256_hex: hex::encode(Sha256::digest(&xml_bytes)),
            xml_bytes,
            validation_report: report,
        });
    }
    Ok(out)
}
