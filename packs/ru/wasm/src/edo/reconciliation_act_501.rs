//! Sender's settlement reconciliation act under order ЕД-7-26/405@, format 5.01.

#![forbid(unsafe_code)]

use super::{basename_for_prefix, encode_cp1251, format_dd_mm_yyyy, format_minor_2};
use crate::escape_xml;
use crate::math::PackErr;
use alloc::{format, string::String, vec::Vec};

/// Offline XSD schema identifier for sender reconciliation act v5.01.
pub const SCHEMA_ID: &str = "ON_AKTSVEROTP_1_972_01_05_01_01";

/// Corporate participant in a reconciliation act.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Company {
    /// Legal entity name.
    pub name: String,
    /// Taxpayer INN.
    pub inn: String,
    /// Registration KPP.
    pub kpp: String,
    /// State registration OGRN.
    pub ogrn: String,
}

impl Company {
    fn element(&self, tag: &str) -> String {
        format!(
            r#"<{tag}><ИдСв><СвЮЛУч НаимОрг="{}" ИННЮЛ="{}" КПП="{}" ОГРН="{}"/></ИдСв><Контакт/></{tag}>"#,
            escape_xml(&self.name),
            escape_xml(&self.inn),
            escape_xml(&self.kpp),
            escape_xml(&self.ogrn)
        )
    }
}

/// Legal title metadata for a single contract reconciliation act.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciliationTitle {
    /// `ON_AKTSVEROTP_...` file identity.
    pub file_id: String,
    /// Act number.
    pub number: String,
    /// ISO `YYYY-MM-DD` date.
    pub date_iso: String,
    /// Time string `HH.MM.SS`.
    pub time: String,
    /// Sender organization.
    pub sender: Company,
    /// Recipient organization.
    pub recipient: Company,
    /// Signer surname.
    pub surname: String,
    /// Signer given name.
    pub given_name: String,
}

/// Debit/credit leg side for settlement movements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovementSide {
    /// Debit turnover.
    Debit,
    /// Credit turnover.
    Credit,
}

/// One authorized settlement entry in RUB minor units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementMovement {
    /// Source journal entry ID.
    pub entry_id: String,
    /// ISO `YYYY-MM-DD` occurrence date.
    pub occurred_on: String,
    /// Debit or credit side.
    pub side: MovementSide,
    /// Signed minor units in `currency`.
    pub amount_minor: i64,
    /// ISO 4217 currency code (must be `"RUB"`).
    pub currency: String,
}

/// Generate CP1251 `ON_AKTSVEROTP` v5.01 XML bytes and archive filename.
pub fn render_cp1251(
    title: &ReconciliationTitle,
    period_start: &str,
    period_end: &str,
    lines: &[SettlementMovement],
) -> Result<(String, Vec<u8>), PackErr> {
    let filename = basename_for_prefix(&title.file_id, "ON_AKTSVEROTP")?;
    let _ = (
        format_dd_mm_yyyy(period_start)?,
        format_dd_mm_yyyy(period_end)?,
        format_dd_mm_yyyy(&title.date_iso)?,
    );
    let (mut opening, mut debit, mut credit) = (0_i128, 0_i128, 0_i128);
    let mut docs = String::new();
    for line in lines {
        if line.currency != "RUB" || line.occurred_on.as_str() > period_end {
            return Err(PackErr::invalid("invalid settlement scope"));
        }
        let dr = line.side == MovementSide::Debit;
        let n = i128::from(line.amount_minor);
        if line.occurred_on.as_str() < period_start {
            opening += if dr { n } else { -n };
            continue;
        }
        if dr {
            debit += n;
        } else {
            credit += n;
        }
        let attr = if dr {
            "СумДебет"
        } else {
            "СумКредит"
        };
        let day = format_dd_mm_yyyy(&line.occurred_on)?;
        docs.push_str(&format!(
            r#"<ДокСв НаимДок="Бухгалтерская запись" НомДок="{}" ДатаДок="{day}"><СвОпер НомСтр="1" ДатаОпер="{day}" НаимОпер="Расчеты" {attr}="{}"/></ДокСв>"#,
            escape_xml(&line.entry_id),
            format_minor_2(line.amount_minor)
        ));
    }
    let closing = opening + debit - credit;
    let fmt_i128 = |v: i128| {
        i64::try_from(v)
            .map(format_minor_2)
            .map_err(|_| PackErr::invalid("reconciliation total overflow"))
    };
    let totals = format!(
        r#"СальдоНачДеб="{}" СальдоНачКр="{}" ОборотДеб="{}" ОборотКр="{}" СальдоКонДеб="{}" СальдоКонКр="{}""#,
        fmt_i128(opening.max(0))?,
        fmt_i128((-opening).max(0))?,
        fmt_i128(debit)?,
        fmt_i128(credit)?,
        fmt_i128(closing.max(0))?,
        fmt_i128((-closing).max(0))?,
    );
    let xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="{}" ВерсФорм="5.01" ВерсПрог="AiFina"><Документ КНД="1110332" ДатаИнфОтпр="{}" ВрИнфОтпр="{}" ДатаНачПер="{}" ДатаОкПер="{}" НомерАкт="{}"><СвДокКрАкт КодОКВ="643">{}{}</СвДокКрАкт><ТаблАкт {totals}><ДогСв {totals}>{docs}</ДогСв></ТаблАкт><Подписант><ФИО Фамилия="{}" Имя="{}"/></Подписант></Документ></Файл>"#,
        escape_xml(&title.file_id),
        format_dd_mm_yyyy(&title.date_iso)?,
        escape_xml(&title.time),
        format_dd_mm_yyyy(period_start)?,
        format_dd_mm_yyyy(period_end)?,
        escape_xml(&title.number),
        title.sender.element("СвОтпр"),
        title.recipient.element("СвПол"),
        escape_xml(&title.surname),
        escape_xml(&title.given_name),
    );
    Ok((filename, encode_cp1251(&xml)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_xml_xsd::transcode_cp1251_xml;

    #[test]
    fn reconciliation_act_computes_opening_and_closing_balances() {
        let title = ReconciliationTitle {
            file_id: "ON_AKTSVEROTP_1_2".into(),
            number: "AKT-01".into(),
            date_iso: "2026-04-05".into(),
            time: "10.00.00".into(),
            sender: Company {
                name: "ООО Поставщик".into(),
                inn: "7707083893".into(),
                kpp: "770701001".into(),
                ogrn: "1027700132195".into(),
            },
            recipient: Company {
                name: "ООО Покупатель".into(),
                inn: "7708004723".into(),
                kpp: "770801001".into(),
                ogrn: "1027700000001".into(),
            },
            surname: "Иванов".into(),
            given_name: "Иван".into(),
        };
        let lines = [
            SettlementMovement {
                entry_id: "e0".into(),
                occurred_on: "2025-12-31".into(),
                side: MovementSide::Debit,
                amount_minor: 50_000,
                currency: "RUB".into(),
            },
            SettlementMovement {
                entry_id: "e1".into(),
                occurred_on: "2026-01-15".into(),
                side: MovementSide::Credit,
                amount_minor: 20_000,
                currency: "RUB".into(),
            },
        ];
        let (filename, bytes) =
            render_cp1251(&title, "2026-01-01", "2026-03-31", &lines).expect("render act");
        assert_eq!(filename, "ON_AKTSVEROTP_1_2.xml");
        let utf8 = String::from_utf8(transcode_cp1251_xml(&bytes)).expect("transcode");
        assert!(utf8.contains(r#"СальдоНачДеб="500.00""#));
        assert!(utf8.contains(r#"ОборотКр="200.00""#));
        assert!(utf8.contains(r#"СальдоКонДеб="300.00""#));
    }
}
