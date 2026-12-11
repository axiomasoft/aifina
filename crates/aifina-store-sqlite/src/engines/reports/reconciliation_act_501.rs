//! Sender's settlement act under order ЕД-7-26/405@, format 5.01.
use crate::engines::upd_503_ukd_502::{invalid, offline_validator, validate};
use aifina_core::{BusinessDate, DateRange, Money, ProblemDetails};
use aifina_ports::XsdValidator;
use aifina_render::format_minor_kopecks as decimal;
use quick_xml::escape::escape;
use serde::Deserialize;
use std::fmt::Write;

const SCHEMA: &str = "ON_AKTSVEROTP_1_972_01_05_01_01";
#[derive(Deserialize)]
struct Company {
    name: String,
    inn: String,
    kpp: String,
    ogrn: String,
}
impl Company {
    fn element(&self, tag: &str) -> String {
        format!(
            r#"<{tag}><ИдСв><СвЮЛУч НаимОрг="{}" ИННЮЛ="{}" КПП="{}" ОГРН="{}"/></ИдСв><Контакт/></{tag}>"#,
            escape(&self.name),
            escape(&self.inn),
            escape(&self.kpp),
            escape(&self.ogrn)
        )
    }
}
/// Legal title metadata for a single contract and the selected counterparty.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Title {
    file_id: String,
    number: String,
    date: BusinessDate,
    time: String,
    sender: Company,
    recipient: Company,
    surname: String,
    given_name: String,
}
/// One authorized settlement entry in the contract's functional currency.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Movement {
    entry_id: String,
    occurred_on: BusinessDate,
    side: aifina_ledger::domain::coa::LegSide,
    amount: Money,
}
fn date(d: BusinessDate) -> String {
    let d = d.inner();
    format!("{:02}.{:02}.{:04}", d.day(), d.month(), d.year())
}
/// Generate the sender title and validate the encoded bytes in the isolated parser.
pub fn render(
    title: &Title,
    period: DateRange,
    lines: &[Movement],
) -> Result<Vec<u8>, ProblemDetails> {
    let (validator, _schemas) = offline_validator()?;
    encode(title, period, lines, &validator)
}
fn encode(
    t: &Title,
    period: DateRange,
    lines: &[Movement],
    validator: &dyn XsdValidator,
) -> Result<Vec<u8>, ProblemDetails> {
    if !t.file_id.starts_with("ON_AKTSVEROTP_") {
        return Err(invalid("invalid sender file identity"));
    }
    let (mut opening, mut debit, mut credit) = (0_i128, 0_i128, 0_i128);
    let mut docs = String::new();
    for line in lines {
        if line.amount.currency != aifina_core::CurrencyCode::RUB || line.occurred_on > period.end()
        {
            return Err(invalid("invalid settlement scope"));
        }
        let dr = line.side == aifina_ledger::domain::coa::LegSide::Debit;
        let n = i128::from(line.amount.minor);
        if line.occurred_on < period.start() {
            opening += if dr { n } else { -n };
            continue;
        }
        if dr {
            debit += n
        } else {
            credit += n
        }
        let attr = if dr {
            "СумДебет"
        } else {
            "СумКредит"
        };
        let day = date(line.occurred_on);
        write!(docs,r#"<ДокСв НаимДок="Бухгалтерская запись" НомДок="{}" ДатаДок="{day}"><СвОпер НомСтр="1" ДатаОпер="{day}" НаимОпер="Расчеты" {attr}="{}"/></ДокСв>"#,escape(&line.entry_id),decimal(line.amount.minor)).map_err(invalid)?;
    }
    let closing = opening + debit - credit;
    let amount = |n: i128| i64::try_from(n).map(decimal).map_err(invalid);
    let totals = format!(
        r#"СальдоНачДеб="{}" СальдоНачКр="{}" ОборотДеб="{}" ОборотКр="{}" СальдоКонДеб="{}" СальдоКонКр="{}""#,
        amount(opening.max(0))?,
        amount((-opening).max(0))?,
        amount(debit)?,
        amount(credit)?,
        amount(closing.max(0))?,
        amount((-closing).max(0))?
    );
    let xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="{}" ВерсФорм="5.01" ВерсПрог="AiFina"><Документ КНД="1110332" ДатаИнфОтпр="{}" ВрИнфОтпр="{}" ДатаНачПер="{}" ДатаОкПер="{}" НомерАкт="{}"><СвДокКрАкт КодОКВ="643">{}{}</СвДокКрАкт><ТаблАкт {totals}><ДогСв {totals}>{docs}</ДогСв></ТаблАкт><Подписант><ФИО Фамилия="{}" Имя="{}"/></Подписант></Документ></Файл>"#,
        escape(&t.file_id),
        date(t.date),
        escape(&t.time),
        date(period.start()),
        date(period.end()),
        escape(&t.number),
        t.sender.element("СвОтпр"),
        t.recipient.element("СвПол"),
        escape(&t.surname),
        escape(&t.given_name)
    );
    let (bytes, _, loss) = encoding_rs::WINDOWS_1251.encode(&xml);
    if loss {
        return Err(invalid("unrepresentable title text"));
    }
    validate(validator, SCHEMA, &bytes)?;
    Ok(bytes.into_owned())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_smoke_sender_title() -> Result<(), Box<dyn std::error::Error>> {
        let d = BusinessDate::parse("2026-03-01")?;
        let company = serde_json::json!({"name":"А & Б","inn":"1234567890","kpp":"123401001","ogrn":"1234567890123"});
        let t = serde_json::from_value(
            serde_json::json!({"date":d,"time":"10:00:00","fileId":"ON_AKTSVEROTP_A_B_20260301_1","number":"1","sender":company,"recipient":company,"surname":"Иванов","givenName":"Иван"}),
        )?;
        let m = Movement {
            entry_id: "1".into(),
            occurred_on: d,
            side: aifina_ledger::domain::coa::LegSide::Debit,
            amount: Money::new(125, aifina_core::CurrencyCode::RUB)?,
        };
        let bytes = render(&t, DateRange::new(d, d)?, &[m])?;
        assert!(
            encoding_rs::WINDOWS_1251
                .decode(&bytes)
                .0
                .contains("ОборотДеб=\"1.25\"")
        );
        Ok(())
    }
}
