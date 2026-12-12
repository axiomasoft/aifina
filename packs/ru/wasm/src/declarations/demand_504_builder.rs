//! KND 1165050 response periods and VAT explanation XML emitter (`ON_OTTRNDS` v5.04).

#![forbid(unsafe_code)]

use crate::edo::{encode_cp1251, has_invalid_xml_chars};
use crate::escape_xml;
use crate::math::PackErr;
use alloc::{collections::BTreeSet, format, string::String, vec::Vec};
use core::ops::Bound::{Excluded, Unbounded};

/// Legal basis carried by the incoming demand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemandArticle {
    /// Desk audit explanations (Art. 88(3), 5 working days).
    Art88_3,
    /// Information concerning a counterparty (Art. 93.1, 5 working days).
    Art93_1,
    /// Production of documents (Art. 93, 10 working days).
    Art93,
}

/// Separately scheduled delivery acknowledgement and substantive response (`YYYY-MM-DD`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemandDeadlines {
    /// Sixth working day after delivery.
    pub receipt_due_on: String,
    /// Fifth or tenth working day after receipt, depending on the article.
    pub answer_due_on: String,
}

/// Counts only the working dates supplied by the production calendar (`YYYY-MM-DD`).
pub fn demand_deadlines(
    delivered_on: &str,
    received_on: &str,
    article: DemandArticle,
    working_dates: &BTreeSet<String>,
) -> Result<DemandDeadlines, PackErr> {
    for date in [delivered_on, received_on]
        .into_iter()
        .chain(working_dates.iter().map(String::as_str))
    {
        crate::osno::parse_iso_date(date)?;
    }
    if received_on < delivered_on {
        return Err(PackErr::invalid("receipt predates demand delivery"));
    }
    let due = |start: &str, days: usize| -> Result<String, PackErr> {
        working_dates
            .range::<str, _>((Excluded(start), Unbounded))
            .nth(days - 1)
            .cloned()
            .ok_or_else(|| PackErr::invalid("insufficient pack calendar coverage"))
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// `ON_OTTRNDS` v5.04 in Windows-1251.
    Explanation(Vec<u8>),
    /// Next correction number to prepare for human review.
    AmendedReturn(u32),
}

/// Routes an understatement to correction N+1, otherwise emits the itemized explanation XML.
pub fn build_answer(
    demand_id: &str,
    correction_number: u32,
    items: &[DemandItem<'_>],
) -> Result<DemandAnswer, PackErr> {
    if items.is_empty() {
        return Err(PackErr::invalid("demand answer has no items"));
    }
    if items.iter().any(|item| item.tax_understated) {
        return correction_number
            .checked_add(1)
            .map(DemandAnswer::AmendedReturn)
            .ok_or_else(|| PackErr::invalid("correction number overflow"));
    }
    let demand_id = super::attribute(demand_id)?;
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="ON_OTTRNDS_{}" ВерсФорм="5.04"><ТаблПоясн>"#,
        demand_id
    );
    for item in items {
        for field in [item.item_code, item.explanation] {
            if field.trim().is_empty() || has_invalid_xml_chars(field) {
                return Err(PackErr::invalid("invalid explanation item text"));
            }
        }
        xml.push_str(&format!(
            r#"<Строка НомСтр="{}"><Пояснение>{}</Пояснение></Строка>"#,
            escape_xml(item.item_code),
            escape_xml(item.explanation)
        ));
    }
    xml.push_str("</ТаблПоясн></Файл>");
    Ok(DemandAnswer::Explanation(encode_cp1251(&xml)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_xml_xsd::transcode_cp1251_xml;

    #[test]
    fn demand_504_routes_understatement_and_emits_cp1251_explanation() {
        let cal = BTreeSet::from([
            "2026-04-01".into(),
            "2026-04-02".into(),
            "2026-04-03".into(),
            "2026-04-06".into(),
            "2026-04-07".into(),
            "2026-04-08".into(),
            "2026-04-09".into(),
            "2026-04-10".into(),
            "2026-04-13".into(),
        ]);
        let dd = demand_deadlines("2026-04-01", "2026-04-02", DemandArticle::Art88_3, &cal)
            .expect("deadlines");
        assert_eq!(dd.receipt_due_on, "2026-04-09");
        assert_eq!(dd.answer_due_on, "2026-04-09");

        let amended = build_answer(
            "doc_01J00000000000000000000001",
            1,
            &[DemandItem {
                item_code: "1",
                explanation: "уточнение",
                tax_understated: true,
            }],
        )
        .expect("amended");
        assert_eq!(amended, DemandAnswer::AmendedReturn(2));

        let DemandAnswer::Explanation(bytes) = build_answer(
            "doc_01J00000000000000000000001",
            0,
            &[DemandItem {
                item_code: "1",
                explanation: "Расхождение < 1 коп.",
                tax_understated: false,
            }],
        )
        .expect("explanation") else {
            panic!("expected explanation");
        };
        let utf8 = String::from_utf8(transcode_cp1251_xml(&bytes)).expect("transcode");
        assert!(utf8.contains("ON_OTTRNDS_doc_01J00000000000000000000001"));
        assert!(utf8.contains("Расхождение &lt; 1 коп."));
    }
}
