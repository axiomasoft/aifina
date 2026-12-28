//! KND 1165050 response periods and VAT explanation documents.

use super::invalid;
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails};
use quick_xml::escape::escape;
use std::{
    collections::BTreeSet,
    ops::Bound::{Excluded, Unbounded},
};

/// Legal basis carried by the incoming demand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemandArticle {
    /// Desk audit explanations.
    Art88_3,
    /// Information concerning a counterparty.
    Art93_1,
    /// Production of documents.
    Art93,
}

/// Separately scheduled delivery acknowledgement and substantive response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemandDeadlines {
    /// Sixth working day after delivery.
    pub receipt_due_on: BusinessDate,
    /// Fifth or tenth working day after receipt, depending on the article.
    pub answer_due_on: BusinessDate,
}

/// Counts only the working dates supplied by the production calendar, including transferred Saturdays.
pub fn demand_deadlines(
    delivered_on: BusinessDate,
    received_on: BusinessDate,
    article: DemandArticle,
    working_dates: &BTreeSet<BusinessDate>,
) -> Result<DemandDeadlines, ProblemDetails> {
    if received_on < delivered_on {
        return Err(invalid("receipt predates demand delivery"));
    }
    let due = |start, days: usize| {
        working_dates
            .range((Excluded(start), Unbounded))
            .nth(days - 1)
            .copied()
            .ok_or_else(|| invalid("insufficient pack calendar coverage"))
    };
    let days = match article {
        DemandArticle::Art88_3 | DemandArticle::Art93_1 => 5,
        DemandArticle::Art93 => 10,
    };
    Ok(DemandDeadlines {
        receipt_due_on: due(delivered_on, 6)?,
        answer_due_on: due(received_on, days)?,
    })
}

/// A demand item and the taxpayer's finding for that item.
pub struct DemandItem<'a> {
    /// Item identifier from the agency document.
    pub item_code: &'a str,
    /// Explanation supplied by the taxpayer.
    pub explanation: &'a str,
    /// Finding that the filed return understated tax.
    pub tax_understated: bool,
}

/// Either explanation XML or a request to prepare a numbered amended return.
#[derive(Debug, PartialEq, Eq)]
pub enum DemandAnswer {
    /// ON_OTTRNDS v5.04 in Windows-1251.
    Explanation(Vec<u8>),
    /// Next correction number to prepare for human review.
    AmendedReturn(u32),
}

/// Routes an understatement to correction N+1, otherwise emits the itemized explanation.
pub fn build_answer(
    demand_id: &PrefixedUlid,
    correction_number: u32,
    items: &[DemandItem<'_>],
) -> Result<DemandAnswer, ProblemDetails> {
    if items.is_empty() {
        return Err(invalid("demand answer has no items"));
    }
    if items.iter().any(|item| item.tax_understated) {
        return correction_number
            .checked_add(1)
            .map(DemandAnswer::AmendedReturn)
            .ok_or_else(|| invalid("correction number overflow"));
    }
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="ON_OTTRNDS_{}" ВерсФорм="5.04"><ТаблПоясн>"#,
        demand_id.as_str()
    );
    for item in items {
        for field in [item.item_code, item.explanation] {
            if field.trim().is_empty() || field.chars().any(|c| matches!(c,'\0'..='\u{8}'|'\u{b}'|'\u{c}'|'\u{e}'..='\u{1f}'|'\u{fffe}'|'\u{ffff}')) {
                return Err(invalid("invalid explanation item text"));
            }
        }
        xml.push_str(&format!(
            r#"<Строка НомСтр="{}"><Пояснение>{}</Пояснение></Строка>"#,
            escape(item.item_code),
            escape(item.explanation)
        ));
    }
    xml.push_str("</ТаблПоясн></Файл>");
    let (bytes, _, errors) = encoding_rs::WINDOWS_1251.encode(&xml);
    if errors {
        return Err(invalid("explanation contains text outside Windows-1251"));
    }
    Ok(DemandAnswer::Explanation(bytes.into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::tks::mchd_envelope::MchdFormat;
    use aifina_ports::TaxAgency;
    #[test]
    fn tks_smoke_demand_timers_and_504_payload() -> Result<(), Box<dyn std::error::Error>> {
        let delivered = BusinessDate::parse("2026-03-05")?;
        let received = delivered.checked_add_days(1)?;
        // Includes a working Saturday (7th) and a transferred day off (9th).
        let calendar = [6, 7, 10, 11, 12, 13, 16, 17, 18, 19, 20]
            .into_iter()
            .map(|day| BusinessDate::new(2026, 3, day))
            .collect::<Result<_, _>>()?;
        for (article, answer) in [
            (DemandArticle::Art88_3, 13),
            (DemandArticle::Art93_1, 13),
            (DemandArticle::Art93, 20),
        ] {
            let deadlines = demand_deadlines(delivered, received, article, &calendar)?;
            assert_eq!(deadlines.receipt_due_on, BusinessDate::new(2026, 3, 13)?);
            assert_eq!(deadlines.answer_due_on, BusinessDate::new(2026, 3, answer)?);
        }
        let simultaneous =
            demand_deadlines(delivered, delivered, DemandArticle::Art88_3, &calendar)?;
        assert_eq!(simultaneous.answer_due_on, BusinessDate::new(2026, 3, 12)?);
        assert_eq!(simultaneous.receipt_due_on, BusinessDate::new(2026, 3, 13)?);
        let id = PrefixedUlid::parse("tax_01J00000000000000000000000")?;
        let mut item = DemandItem {
            item_code: "1",
            explanation: "А & Б",
            tax_understated: false,
        };
        let DemandAnswer::Explanation(bytes) = build_answer(&id, 2, std::slice::from_ref(&item))?
        else {
            return Err("expected explanation XML".into());
        };
        let (xml, errors) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&bytes);
        assert!(!errors);
        assert!(xml.contains(r#"ON_OTTRNDS_tax_01J00000000000000000000000" ВерсФорм="5.04"><ТаблПоясн><Строка НомСтр="1"><Пояснение>А &amp; Б</Пояснение>"#));
        item.tax_understated = true;
        assert_eq!(
            build_answer(&id, 2, &[item])?,
            DemandAnswer::AmendedReturn(3)
        );
        let guid = "62eaab76-421a-4a2d-b3ea-ed324731f978";
        for (agency, format, version) in [
            (TaxAgency::Fns, MchdFormat::Fns502, "FNS_5_02"),
            (TaxAgency::Fns, MchdFormat::Fns503, "FNS_5_03"),
            (TaxAgency::Fns, MchdFormat::Emchd003, "EMCHD_1_003"),
            (TaxAgency::Sfr, MchdFormat::Sfr20, "SFR_2_0"),
        ] {
            let xml = b"<signed/>";
            let attachment = format.attachment(agency, guid, xml.to_vec(), vec![1, 2])?;
            assert_eq!(attachment.format_version, version);
            assert_eq!(attachment.xml_bytes, xml);
            assert_eq!(attachment.signature_bytes, [1, 2]);
        }
        Ok(())
    }
}
