//! Fiscal destination of one traceable operation line from the prefetched pack profile.
#![forbid(unsafe_code)]

use crate::json::{
    JObj, JVal, as_obj, jcs_obj, opt_str, parse_json, req_minor_str, req_obj, req_str,
};
use crate::{math::PackErr, vat::DeltaOut};
use alloc::{vec, vec::Vec};

/// Single reporting destination for the operation, source line and customs batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// Input VAT purchase book.
    Section8,
    /// Output VAT sales book.
    Section9,
    /// Quarterly traceability report.
    Knd1169010,
    /// Notification of import from the Eurasian Economic Union.
    Knd1169008,
}

impl Destination {
    /// Discriminator shared by native persistence and WIT metadata.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Section8 => "VAT_SECTION_8",
            Self::Section9 => "VAT_SECTION_9",
            Self::Knd1169010 => "KND_1169010",
            Self::Knd1169008 => "KND_1169008",
        }
    }
}

fn digits(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit())
}

fn validate_batch(line: &JObj) -> Result<(), PackErr> {
    let mut groups = req_str(line, "rnpt")?.split('/');
    for width in [8, 6, 7] {
        if !groups.next().is_some_and(|s| digits(s, width)) {
            return Err(PackErr::invalid("invalid RNPT group"));
        }
    }
    if !groups.next().is_some_and(|s| digits(s, 3) || digits(s, 4)) || groups.next().is_some() {
        return Err(PackErr::invalid("invalid RNPT item number"));
    }
    let origin = req_str(line, "origin")?;
    if !digits(origin, 3) || origin == "643" || !digits(req_str(line, "commodity_code")?, 10) {
        return Err(PackErr::invalid(
            "invalid imported commodity or origin code",
        ));
    }
    let value = req_obj(line, "ex_vat")?;
    if req_str(value, "currency")? != "RUB" || req_minor_str(value, "minor")? < 0 {
        return Err(PackErr::invalid("expected nonnegative ex-VAT RUB cost"));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VatProfile {
    General,
    Reduced,
    Exempt,
}

/// Route one operation/line/batch snapshot. A WRITE_OFF requires SHORTAGE or DEFECT as its ground.
/// The supplier's rate on a domestic PURCHASE_WITH_VAT does not change the buyer's profile.
pub fn route(snapshot: &str) -> Result<Destination, PackErr> {
    let value = parse_json(snapshot)?;
    let line = as_obj(&value, "traceability line")?;
    validate_batch(line)?;
    let profile = match req_str(line, "profile")? {
        "OSNO" | "GENERAL_22" | "GENERAL_10" => VatProfile::General,
        "USN_VAT_5" | "USN_VAT_7" => VatProfile::Reduced,
        "EXEMPT_145" | "PSN" => VatProfile::Exempt,
        _ => return Err(PackErr::invalid("unknown traceability VAT profile")),
    };
    let operation = req_str(line, "operation")?;
    match (operation, opt_str(line, "ground")?) {
        ("PURCHASE_WITH_VAT", None) if profile == VatProfile::General => Ok(Destination::Section8),
        ("TAXABLE_SALE", None) if profile != VatProfile::Exempt => Ok(Destination::Section9),
        ("EAEU_IMPORT", None) => Ok(Destination::Knd1169008),
        ("PURCHASE_WITH_VAT" | "TAXABLE_SALE" | "NON_TAXABLE_TRANSFER", None)
        | ("WRITE_OFF", Some("SHORTAGE" | "DEFECT")) => Ok(Destination::Knd1169010),
        _ => Err(PackErr::invalid("unknown traceability operation or ground")),
    }
}

pub(super) fn run(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let dest = route(snapshot)?;
    Ok(vec![DeltaOut {
        entry_kind: "TRACEABILITY_ROUTE".into(),
        sign: 1,
        base_minor: 0,
        tax_minor: 0,
        gl_account_code: None,
        tags: vec![],
        metadata_json: jcs_obj(&[("destination", JVal::Str(dest.code().into()))]),
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{CurrencyCode, Money, WireMoney, canonicalize_jcs_string};

    #[test]
    fn hybrid_destinations() {
        let cost = Money::new(1_250_050, CurrencyCode::RUB).expect("ex-VAT value");
        let money = canonicalize_jcs_string(&WireMoney::from(cost)).expect("wire money");
        let snapshot = |profile, operation, ground| {
            let input_vat = if operation == "PURCHASE_WITH_VAT" {
                r#","input_vat_rate":{"den":100,"num":22}"#
            } else {
                ""
            };
            alloc::format!(
                r#"{{"commodity_code":"0123456789","ex_vat":{money},"ground":{ground}{input_vat},"operation":"{operation}","origin":"004","profile":"{profile}","rnpt":"00000001/000002/0000003/0004"}}"#
            )
        };
        use Destination::*;
        let purchase = "PURCHASE_WITH_VAT";
        for (profile, purchase_dest, sale_dest) in [
            ("USN_VAT_5", Knd1169010, Section9),
            ("USN_VAT_7", Knd1169010, Section9),
            ("OSNO", Section8, Section9),
            ("GENERAL_10", Section8, Section9),
            ("GENERAL_22", Section8, Section9),
            ("PSN", Knd1169010, Knd1169010),
            ("EXEMPT_145", Knd1169010, Knd1169010),
        ] {
            for (operation, ground, expected) in [
                (purchase, "null", purchase_dest),
                ("TAXABLE_SALE", "null", sale_dest),
                ("WRITE_OFF", r#""SHORTAGE""#, Knd1169010),
                ("EAEU_IMPORT", "null", Knd1169008),
                ("WRITE_OFF", r#""DEFECT""#, Knd1169010),
                ("NON_TAXABLE_TRANSFER", "null", Knd1169010),
            ] {
                let line = snapshot(profile, operation, ground);
                assert_eq!(route(&line).expect("native route"), expected);
                let deltas =
                    crate::dispatch_procedure("ru.traceability.route", &line).expect("dispatcher");
                assert_eq!(deltas.len(), 1);
                let delta = &deltas[0];
                assert_eq!(
                    delta.metadata_json,
                    alloc::format!(r#"{{"destination":"{}"}}"#, expected.code())
                );
                assert_eq!(
                    (delta.base_minor, delta.tax_minor, &delta.gl_account_code),
                    (0, 0, &None)
                );
                assert!(delta.tags.is_empty());
            }
        }
        let line = snapshot("OSNO", purchase, "null");
        for bad in [
            line.replace("OSNO", "unknown"),
            line.replace("004\"", "643\""),
            line.replace("000002/", "00002/"),
            line.replace("0123456789", "012x456789"),
            line.replace("RUB", "USD"),
            line.replace("\"1250050\"", "1250050"),
            snapshot("OSNO", "WRITE_OFF", r#""unknown""#),
        ] {
            assert!(route(&bad).is_err());
        }
    }
}
