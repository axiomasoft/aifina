//! RU EAEU dual-track compliance policy loader, country normalizer, and line classifier.
pub mod statform_xml;
pub mod submitter;
#[cfg(test)]
mod tests;

use aifina_config_marketplaces::{
    compliance::{
        CompliancePolicy, ComplianceTrack, DayKind, Direction, QueueStatus, RoutedCompliance,
        route_cross_border,
    },
    invalid,
    report::ReportLine,
};
use aifina_core::{BusinessDate, ProblemDetails, RationalRate, RoundingMode};
use aifina_tax::domain::pack::{Archive, PackData};
use std::collections::{BTreeMap, BTreeSet};

/// Canonical RFC 9457 error code when TN VED (10-digit) or positive gross weight is absent.
pub const MISSING_TNVED_OR_WEIGHT_CODE: &str = "aifina.eaeu.missing_tnved_or_weight";

/// Builds a `422 aifina.eaeu.missing_tnved_or_weight` error with remediation hint.
pub fn missing_tnved_or_weight(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(MISSING_TNVED_OR_WEIGHT_CODE, detail.to_string())
        .with_status(422)
        .with_hint("Provide a 10-digit TN VED commodityCode and grossWeightMg > 0.")
}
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
/// Parsed RU EAEU compliance policy loaded from a verified [`PackData`] or [`Archive`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EaeuCompliancePolicy {
    /// Partner countries keyed by uppercase ISO2 code.
    pub countries: BTreeMap<String, EaeuCountry>,
    /// Neutral window and rounding policy passed to `aifina-config-marketplaces`.
    pub windows: CompliancePolicy,
    /// Max lines per FTS StatForm XML package (`999`).
    pub statform_max_lines: usize,
    /// Registered schema identifier (`FTS_STATFORM_PP891`).
    pub statform_schema_id: String,
    /// Offline XSD 1.0 schema text loaded from the pack inventory.
    pub statform_xsd: String,
    /// Indirect-tax import declaration KND (`1151088`).
    pub import_knd: String,
    pub(crate) statform_format_version: String,
    pub(crate) buyout_kvo: String,
    pub(crate) b2c_art147_ru_vat_applicable: bool,
    pub(crate) b2c_art147_vat_section: String,
    fallback_rates: BTreeMap<String, RationalRate>,
}
/// RU EAEU classification outcome for a single normalized marketplace report line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EaeuClassification {
    /// Normalized partner country (`iso2`, `oksm`, `kvo_b2c_art147`).
    pub country: EaeuCountry,
    /// Neutral routed track, status, and deadlines.
    pub routed: RoutedCompliance,
    /// Applicable VAT book KVO code (`01` or `48..51`).
    pub kvo_code: String,
    /// Whether domestic RU VAT applies immediately.
    pub ru_domestic_vat_applicable: bool,
    /// Whether B2B `0%` export VAT applies (including USN `5%/7%`).
    pub zero_rate_applicable: bool,
    /// VAT declaration section (`"4"` for B2B 0%, `"7"` for B2C Art. 147).
    pub vat_section: Option<String>,
    /// Import indirect-tax KND form code (`"1151088"` for import).
    pub import_knd: Option<String>,
    /// True iff a 180-day Art. 165 NK confirmation tracker must be created.
    pub requires_165nk_tracker: bool,
}
impl EaeuClassification {
    /// Canonical RU track code (`MP_BUYOUT_DOMESTIC_UPD`, etc.).
    #[must_use]
    pub const fn track_code(&self) -> &'static str {
        track_code(self.routed.track)
    }
    /// Canonical RU queue status code (`EXEMPT_FILED_BY_MP`, `PENDING`, etc.).
    #[must_use]
    pub const fn status_code(&self) -> &'static str {
        queue_status_code(self.routed.status)
    }
}
pub(crate) fn bad422(e: impl ToString) -> ProblemDetails {
    invalid(e).with_status(422)
}
fn attr<'a>(d: &'a PackData, grp: &str, sec: &str, k: &str) -> Result<&'a str, ProblemDetails> {
    let v = d
        .catalog_attrs
        .get(grp)
        .and_then(|g| g.get(sec))
        .and_then(|s| s.get(k));
    v.map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| bad422(k))
}
impl EaeuCompliancePolicy {
    /// Parses the EAEU policy and XSD schema from an [`Archive`] via [`Archive::parse`].
    pub fn from_archive(archive: &Archive) -> Result<Self, ProblemDetails> {
        Self::from_pack_data(&archive.parse()?.1)
    }
    /// Parses the EAEU policy and XSD schema from verified [`PackData`].
    pub fn from_pack_data(data: &PackData) -> Result<Self, ProblemDetails> {
        let mut countries = BTreeMap::new();
        for (code, f) in data
            .catalog_attrs
            .get("eaeu_countries")
            .ok_or_else(|| bad422("countries"))?
        {
            let g = |k| {
                f.get(k)
                    .filter(|v| !v.trim().is_empty())
                    .cloned()
                    .ok_or_else(|| bad422(code))
            };
            let (iso2, oksm, kvo) = (g("iso2")?, g("oksm")?, g("kvo_b2c_art147")?);
            countries.insert(
                iso2.clone(),
                EaeuCountry {
                    iso2,
                    oksm,
                    kvo_b2c_art147: kvo,
                },
            );
        }
        let w = |k| attr(data, "eaeu_policy", "windows", k);
        let f = |k| attr(data, "eaeu_policy", "forms", k);
        let xsd = data
            .schemas
            .get(f("statform_schema")?)
            .cloned()
            .ok_or_else(|| bad422("xsd"))?;
        let max_lines: usize = w("statform_max_lines")?.parse().map_err(bad422)?;
        let kvos: BTreeSet<_> = f("b2c_art147_kvos")?.split_whitespace().collect();
        if !(1..=999).contains(&max_lines)
            || countries
                .values()
                .any(|c| !kvos.contains(c.kvo_b2c_art147.as_str()))
        {
            return Err(bad422("invalid EAEU policy bounds or KVO set"));
        }
        let mut fallback_rates = BTreeMap::new();
        let rates = data
            .catalog_attrs
            .get("eaeu_policy")
            .and_then(|g| g.get("fallback_rates"));
        for (k, v) in rates.ok_or_else(|| bad422("rates"))? {
            let (n, d) = v.split_once('/').ok_or_else(|| bad422(v))?;
            let r = RationalRate::new(n.parse().map_err(bad422)?, d.parse().map_err(bad422)?);
            fallback_rates.insert(k.clone(), r.map_err(bad422)?);
        }
        let rm_s = serde_json::Value::String(w("rounding_mode")?.into());
        let windows = CompliancePolicy {
            buyout_invoice_days: w("buyout_upd_days")?.parse().map_err(bad422)?,
            customs_stat_working_days: w("statform_working_days")?.parse().map_err(bad422)?,
            import_declaration_day: w("import_knd1151088_day")?.parse().map_err(bad422)?,
            zero_rate_confirm_days: w("vat_0pct_confirm_days")?.parse().map_err(bad422)?,
            rounding_mode: serde_json::from_value::<RoundingMode>(rm_s).map_err(bad422)?,
            recalc_account_role: attr(data, "eaeu_policy", "accounts", "recalc_vat_role")?.into(),
        };
        Ok(Self {
            countries,
            windows,
            statform_max_lines: max_lines,
            statform_schema_id: f("statform_schema_id")?.into(),
            statform_format_version: f("statform_format_version")?.into(),
            statform_xsd: xsd,
            import_knd: f("import_knd")?.into(),
            buyout_kvo: f("buyout_kvo")?.into(),
            b2c_art147_ru_vat_applicable: f("b2c_art147_ru_vat_applicable")? == "true",
            b2c_art147_vat_section: f("b2c_art147_vat_section")?.into(),
            fallback_rates,
        })
    }
    /// Normalizes an ISO2 (`BY/KZ/AM/KG`) or OKSM (`112/398/051/417`) partner country code.
    pub fn normalize_country(&self, raw: &str) -> Result<&EaeuCountry, ProblemDetails> {
        let c = raw.trim().to_ascii_uppercase();
        let hit = self
            .countries
            .get(&c)
            .or_else(|| self.countries.values().find(|x| x.oksm == c));
        hit.ok_or_else(|| bad422(raw))
    }
    /// Resolves a signed fallback domestic VAT rate (e.g. `USN_5`, `USN_7`, `OSNO_22`).
    pub fn fallback_rate(&self, code: &str) -> Result<RationalRate, ProblemDetails> {
        self.fallback_rates
            .get(code)
            .copied()
            .ok_or_else(|| bad422(code))
    }
}
/// Validates a 10-digit TN VED code and strictly positive `gross_weight_mg`.
pub fn validate_tnved_and_weight(
    tnved: Option<&str>,
    gross_weight_mg: Option<i64>,
) -> Result<(&str, i64), ProblemDetails> {
    let (code, mg) = (
        tnved.map(str::trim).unwrap_or(""),
        gross_weight_mg.unwrap_or(0),
    );
    if code.len() != 10 || !code.bytes().all(|b| b.is_ascii_digit()) || mg <= 0 {
        return Err(missing_tnved_or_weight(
            "10-digit TN VED and gross_weight_mg > 0 required",
        ));
    }
    Ok((code, mg))
}
/// Maps a neutral [`ComplianceTrack`] to its canonical RU statutory track code.
#[must_use]
pub const fn track_code(track: ComplianceTrack) -> &'static str {
    match track {
        ComplianceTrack::MarketplaceBuyoutDomestic => "MP_BUYOUT_DOMESTIC_UPD",
        ComplianceTrack::DirectExportCustoms => "DIRECT_EXPORT_FTS_STATFORM_0VAT",
        ComplianceTrack::DirectExportB2cEcom => "DIRECT_EXPORT_B2C_ART147",
        ComplianceTrack::CrossBorderImport => "EAEU_IMPORT_INDIRECT_TAX_1151088",
    }
}
/// Maps a neutral [`QueueStatus`] to its canonical RU statutory status code.
#[must_use]
pub const fn queue_status_code(status: QueueStatus) -> &'static str {
    match status {
        QueueStatus::Pending => "PENDING",
        QueueStatus::ExemptFiledByMarketplace => "EXEMPT_FILED_BY_MP",
        QueueStatus::Submitted => "SUBMITTED",
        QueueStatus::ConfirmedZeroRate => "CONFIRMED_0VAT",
        QueueStatus::PendingCancellationOnReturn => "PENDING_CANCELLATION_ON_RETURN",
        QueueStatus::ExpiredRecalcTax => "EXPIRED_RECALC_22VAT",
    }
}
/// Classifies a marketplace report line under the signed RU EAEU policy.
pub fn classify_line(
    policy: &EaeuCompliancePolicy,
    line: &ReportLine,
    wb_report_type: Option<u8>,
    calendar: &BTreeMap<BusinessDate, DayKind>,
) -> Result<EaeuClassification, ProblemDetails> {
    let ctry = policy.normalize_country(
        line.destination_country
            .as_deref()
            .ok_or_else(|| bad422("country"))?,
    )?;
    let eco = line
        .economic_date
        .or(line.sale_economic_date)
        .ok_or_else(|| bad422("date"))?;
    let dir = match line.direction.as_deref().map(str::trim) {
        None | Some("EXPORT") => Direction::Export,
        Some("IMPORT") => Direction::Import,
        Some(other) => return Err(bad422(other)),
    };
    let buyout = wb_report_type == Some(2)
        || line.marketplace_buyout == Some(true)
        || line.buyer_segment == "EAEU_BUYOUT_MP";
    let b2b = line.buyer_segment != "B2C_KVO26" || line.buyer_tax_id.is_some();
    let routed = route_cross_border(
        (eco, line.notification_date),
        (buyout, dir, b2b),
        &policy.windows,
        calendar,
    )?;
    if routed.customs_stat_due_on.is_some() {
        validate_tnved_and_weight(line.commodity_code.as_deref(), line.gross_weight_mg)?;
    }
    use ComplianceTrack::*;
    let (kvo, ru_vat, zero, sec, knd, needs_165) = match routed.track {
        MarketplaceBuyoutDomestic => (policy.buyout_kvo.clone(), true, false, None, None, false),
        DirectExportCustoms => (
            policy.buyout_kvo.clone(),
            false,
            true,
            Some("4".into()),
            None,
            true,
        ),
        DirectExportB2cEcom => (
            ctry.kvo_b2c_art147.clone(),
            policy.b2c_art147_ru_vat_applicable,
            false,
            Some(policy.b2c_art147_vat_section.clone()),
            None,
            false,
        ),
        CrossBorderImport => (
            policy.buyout_kvo.clone(),
            true,
            false,
            None,
            Some(policy.import_knd.clone()),
            false,
        ),
    };
    Ok(EaeuClassification {
        country: ctry.clone(),
        routed,
        kvo_code: kvo,
        ru_domestic_vat_applicable: ru_vat,
        zero_rate_applicable: zero,
        vat_section: sec,
        import_knd: knd,
        requires_165nk_tracker: needs_165,
    })
}
