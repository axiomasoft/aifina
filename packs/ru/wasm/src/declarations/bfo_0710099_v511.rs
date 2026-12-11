//! CP1251 exchange document against the published NO_BUHOTCH 5.11 schema (KND 0710099).

#![forbid(unsafe_code)]

use crate::edo::{encode_cp1251, format_dd_mm_yyyy, push_close, push_elem};
use crate::math::PackErr;
use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec::Vec,
};

/// Offline XSD schema identifier for BFO 5.11.
pub const SCHEMA_ID: &str = "NO_BUHOTCH_1_105_00_05_11_01";

/// Organization identity for BFO 5.11 emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BfoIdentity {
    /// Legal entity name.
    pub name: String,
    /// Taxpayer INN.
    pub inn: String,
    /// Registration KPP.
    pub kpp: String,
    /// Legal address.
    pub address: String,
    /// OKOPF code.
    pub okopf: String,
    /// OKFS code.
    pub okfs: String,
    /// Signer surname.
    pub surname: String,
    /// Signer given name.
    pub given_name: String,
}

/// Input parameters for BFO 5.11 XML compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bfo511Input {
    /// Reporting year (`YYYY`).
    pub year: i32,
    /// Document date (`YYYY-MM-DD`).
    pub document_date_iso: String,
    /// File identifier (`NO_BUHOTCH_...`).
    pub file_id: String,
    /// Explanatory notes filename (`НаимФайлПЗ`).
    pub notes_filename: String,
    /// Organization identity.
    pub identity: BfoIdentity,
    /// Line triples `[current, prior, opening]` keyed by 4-digit line code (`1600`, `1200`, `1230`, `1250`, `1700`, `1300`, `1310`, `3300`, `4500`).
    pub lines: BTreeMap<String, [i64; 3]>,
}

fn req_line(lines: &BTreeMap<String, [i64; 3]>, code: &str) -> Result<[i64; 3], PackErr> {
    lines
        .get(code)
        .copied()
        .ok_or_else(|| PackErr::invalid(format!("missing BFO line `{code}`")))
}

fn push_balance(xml: &mut String, name: &str, values: [i64; 3], empty: bool) {
    let [a, b, c] = values.map(|n| n.to_string());
    push_elem(
        xml,
        name,
        &[("СумОтч", &a), ("СумПрдщ", &b), ("СумПрдшв", &c)],
        empty,
    );
}

fn push_movement(xml: &mut String, name: &str, values: [i64; 2]) {
    let [a, b] = values.map(|n| n.to_string());
    push_elem(xml, name, &[("СумОтч", &a), ("СумПред", &b)], true);
}

fn push_equity(xml: &mut String, name: &str, capital: i64) {
    let n = capital.to_string();
    push_elem(xml, name, &[("УстКапитал", &n), ("Итог", &n)], true);
}

/// Build CP1251 `NO_BUHOTCH` 5.11 XML bytes.
pub fn build_bfo_511(input: &Bfo511Input) -> Result<Vec<u8>, PackErr> {
    let date_ru = format_dd_mm_yyyy(&input.document_date_iso)?;
    let year_s = input.year.to_string();
    let id = &input.identity;
    let mut xml = String::from(r#"<?xml version="1.0" encoding="windows-1251"?>"#);
    push_elem(
        &mut xml,
        "Файл",
        &[
            ("ИдФайл", &input.file_id),
            ("ВерсПрог", "AiFina"),
            ("ВерсФорм", "5.11"),
        ],
        false,
    );
    push_elem(
        &mut xml,
        "Документ",
        &[
            ("КНД", "0710099"),
            ("Период", "34"),
            ("ДатаДок", &date_ru),
            ("ОтчетГод", &year_s),
            ("НомКорр", "0"),
            ("ОКЕИ", "384"),
            ("ПрАудит", "0"),
            ("ПрУтвер", "0"),
        ],
        false,
    );
    push_elem(
        &mut xml,
        "СвНП",
        &[("ОКОПФ", &id.okopf), ("ОКФС", &id.okfs)],
        false,
    );
    push_elem(
        &mut xml,
        "НПЮЛ",
        &[
            ("НаимОрг", &id.name),
            ("ИННЮЛ", &id.inn),
            ("КПП", &id.kpp),
            ("АдрМН", &id.address),
        ],
        true,
    );
    push_close(&mut xml, "СвНП");
    push_elem(&mut xml, "Подписант", &[("ПрПодп", "1")], false);
    push_elem(
        &mut xml,
        "ФИО",
        &[("Фамилия", &id.surname), ("Имя", &id.given_name)],
        true,
    );
    push_close(&mut xml, "Подписант");
    push_elem(&mut xml, "Баланс", &[("ОКУД", "0710001")], false);
    push_balance(&mut xml, "Актив", req_line(&input.lines, "1600")?, false);
    push_balance(&mut xml, "ОбА", req_line(&input.lines, "1200")?, false);
    push_balance(&mut xml, "ДебЗад", req_line(&input.lines, "1230")?, true);
    push_balance(&mut xml, "ДенежнСр", req_line(&input.lines, "1250")?, true);
    push_close(&mut xml, "ОбА");
    push_close(&mut xml, "Актив");
    push_balance(&mut xml, "Пассив", req_line(&input.lines, "1700")?, false);
    push_balance(&mut xml, "Капитал", req_line(&input.lines, "1300")?, false);
    push_balance(
        &mut xml,
        "УставКапитал",
        req_line(&input.lines, "1310")?,
        true,
    );
    push_close(&mut xml, "Капитал");
    push_close(&mut xml, "Пассив");
    push_close(&mut xml, "Баланс");
    push_elem(&mut xml, "ФинРез", &[("ОКУД", "0710002")], false);
    push_movement(&mut xml, "ЧистПрибУб", [0; 2]);
    push_close(&mut xml, "ФинРез");
    let [current, prior, opening] = req_line(&input.lines, "3300")?;
    push_elem(&mut xml, "ОтчетИзмКап", &[("ОКУД", "0710004")], false);
    for (group, end, start, finish) in [
        ("ИзмКапПред", "НаДатуОкон", opening, prior),
        ("ИзмКапОтч", "НаОтчетДат", prior, current),
    ] {
        push_elem(&mut xml, group, &[], false);
        push_equity(&mut xml, "Кап31ДекПред", start);
        if finish != start {
            push_equity(&mut xml, "ИнИзмОпСоб", finish - start);
        }
        push_equity(&mut xml, end, finish);
        push_close(&mut xml, group);
    }
    push_close(&mut xml, "ОтчетИзмКап");
    let [current, prior, opening] = req_line(&input.lines, "4500")?;
    let flow = [current - prior, prior - opening];
    push_elem(&mut xml, "ДвижениеДен", &[("ОКУД", "0710005")], false);
    push_elem(&mut xml, "ФинОпер", &[], false);
    push_movement(&mut xml, "СальдоФин", flow);
    if flow.iter().any(|&v| v > 0) {
        let incoming = flow.map(|v| v.max(0));
        let inc0 = incoming[0].to_string();
        let inc1 = incoming[1].to_string();
        push_elem(
            &mut xml,
            "Поступ",
            &[("СумОтч", &inc0), ("СумПред", &inc1)],
            false,
        );
        push_movement(&mut xml, "ВкладСоб", incoming);
        push_close(&mut xml, "Поступ");
    }
    if flow.iter().any(|&v| v < 0) {
        return Err(PackErr::invalid(
            "capital distribution requires a payment classification",
        ));
    }
    push_close(&mut xml, "ФинОпер");
    push_movement(&mut xml, "СальдоОтч", flow);
    push_movement(&mut xml, "ОстНачОтч", [prior, opening]);
    push_movement(&mut xml, "ОстКонОтч", [current, prior]);
    push_close(&mut xml, "ДвижениеДен");
    push_elem(
        &mut xml,
        "Пояснения",
        &[("НаимФайлПЗ", &input.notes_filename)],
        true,
    );
    push_close(&mut xml, "Документ");
    push_close(&mut xml, "Файл");
    encode_cp1251(&xml)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_ports::XsdValidator;
    use aifina_xml_xsd::Libxml2XsdValidator;
    use std::io::Read;

    #[test]
    fn bfo_511_xml_validates_against_bundled_xsd() {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(include_bytes!(
            "../../../atcp/forms/fns/0710099_511/schema.zip"
        )))
        .expect("open 0710099_511 schema.zip");
        let mut xsd = Vec::new();
        archive
            .by_name(&format!("{SCHEMA_ID}.xsd"))
            .expect("find BFO XSD")
            .read_to_end(&mut xsd)
            .expect("read BFO XSD");
        let mut validator = Libxml2XsdValidator::new();
        validator.register_schema(SCHEMA_ID, xsd);

        let lines = BTreeMap::from([
            ("1600".into(), [100, 100, 100]),
            ("1200".into(), [100, 100, 100]),
            ("1230".into(), [0, 0, 0]),
            ("1250".into(), [100, 100, 100]),
            ("1700".into(), [100, 100, 100]),
            ("1300".into(), [100, 100, 100]),
            ("1310".into(), [100, 100, 100]),
            ("3300".into(), [100, 100, 100]),
            ("4500".into(), [100, 100, 100]),
        ]);
        let bytes = build_bfo_511(&Bfo511Input {
            year: 2025,
            document_date_iso: "2026-03-31".into(),
            file_id: "NO_BUHOTCH_7707_7707_7707083893_20260331_00000001".into(),
            notes_filename: "notes.pdf".into(),
            identity: BfoIdentity {
                name: "ООО Тест".into(),
                inn: "7707083893".into(),
                kpp: "770701001".into(),
                address: "Москва".into(),
                okopf: "12300".into(),
                okfs: "16".into(),
                surname: "Иванов".into(),
                given_name: "Иван".into(),
            },
            lines,
        })
        .expect("build BFO 5.11");
        let report = validator.validate(&bytes, SCHEMA_ID).expect("XSD validate");
        assert!(
            report.valid,
            "BFO 5.11 XSD violations: {:?}",
            report.violations
        );
    }
}
