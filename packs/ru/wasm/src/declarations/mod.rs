//! Compact and streaming statutory return compilation.

#![forbid(unsafe_code)]

pub mod bfo_0710099_v511;
pub mod demand_504_builder;
mod xml_return_compiler;

pub use xml_return_compiler::ReturnCompiler;

use crate::{
    json::{JVal, as_obj, parse_json},
    math::{PackErr, RoundingMode, div_rounded_i128},
};
use alloc::{format, string::String, vec::Vec};

/// XML 1.0 text escaped for use inside an attribute.
pub(crate) fn attribute(value: &str) -> Result<String, PackErr> {
    if value.trim().is_empty()
        || value.chars().any(
            |c| matches!(c,'\0'..='\u{8}'|'\u{b}'|'\u{c}'|'\u{e}'..='\u{1f}'|'\u{fffe}'|'\u{ffff}'),
        )
    {
        return Err(PackErr::invalid("invalid XML attribute text"));
    }
    Ok(crate::escape_xml(value))
}

fn form_element(form: &str, version: &str) -> Result<&'static str, PackErr> {
    match (form, version) {
        ("1151001", "5.12") => Ok("НДС"),
        ("1152017", "5.08" | "5.09") => Ok("УСН"),
        ("1151006", "5.13" | "5.14") => Ok("Прибыль"),
        ("1153008", v)
            if v.len() == 4
                && v.starts_with("5.")
                && v[2..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok("ТурНалог")
        }
        _ => Err(PackErr::invalid(
            "unsupported declaration KND or format version",
        )),
    }
}

fn statutory_header(
    knd: &str,
    version: &str,
    period: &str,
    element: &str,
    boxes: &[(String, i64)],
) -> Result<String, PackErr> {
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ВерсФорм="{version}"><Документ КНД="{knd}" Период="{period}"><{element}>"#
    );
    let mut sorted = boxes.iter().collect::<Vec<_>>();
    sorted.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    if sorted.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(PackErr::invalid("duplicate declaration box"));
    }
    for (code, minor) in sorted {
        xml.push_str(&whole_unit_box(code, *minor)?);
    }
    Ok(xml)
}

// Each declaration box is a separately aggregated tax amount with its own rounding remainder.
fn whole_unit_box(code: &str, minor: i64) -> Result<String, PackErr> {
    let code = attribute(code)?;
    let exact = i128::from(minor);
    let rounded = div_rounded_i128(exact, 1, RoundingMode::WholeUnitHalfUp)?;
    let units = rounded / 100;
    let remainder = exact - rounded;
    Ok(format!(
        r#"<Показатель Код="{code}" СумРуб="{units}" ОстКоп="{remainder}"/>"#
    ))
}

fn rollup_header(
    form: &str,
    version: &str,
    period: &str,
    boxes: &[(String, i64)],
) -> Result<(String, String), PackErr> {
    let prefix = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><VatReturn form="{form}" version="{version}" period="{period}" rows=""#
    );
    let mut body = String::new();
    for (code, minor) in boxes {
        let code = attribute(code)?;
        body.push_str(&format!(r#"<Box code="{code}" minor="{minor}"/>"#));
    }
    Ok((prefix, body))
}

pub(crate) fn encode(xml: &str) -> Result<Vec<u8>, PackErr> {
    let (bytes, _, errors) = encoding_rs::WINDOWS_1251.encode(xml);
    if errors {
        return Err(PackErr::invalid(
            "declaration contains text outside Windows-1251",
        ));
    }
    Ok(bytes.into_owned())
}

fn canonical_input(raw: &str) -> Result<JVal, PackErr> {
    let value = parse_json(raw)?;
    if crate::json::to_jcs_string(&value) != raw {
        return Err(PackErr::invalid("declaration input must be canonical JCS"));
    }
    Ok(value)
}

/// Compiles a complete return from a prefetched snapshot. Structured VAT book rows carry
/// `sectionCode`, `invoiceNumber`, `invoiceDate` and currency-tagged `vat`.
pub fn compile_return_xml(
    form: &str,
    version: &str,
    period: &str,
    boxes: &[(String, i64)],
    snapshot_jcs: &str,
) -> Result<Vec<u8>, PackErr> {
    Ok(compact(form, version, period, boxes, snapshot_jcs)?.0)
}

pub(crate) fn compact(
    form: &str,
    version: &str,
    period: &str,
    boxes: &[(String, i64)],
    snapshot_jcs: &str,
) -> Result<(Vec<u8>, &'static str), PackErr> {
    let snapshot = canonical_input(snapshot_jcs)?;
    let input = match &snapshot {
        JVal::Object(map) => map.get("input").unwrap_or(&snapshot),
        _ => &snapshot,
    };
    let knd = form.strip_prefix("KND").unwrap_or(form);
    match knd {
        "1151100" => return crate::payroll::form_6ndfl::compile(version, period, input),
        "1151111" => return crate::payroll::form_rsv_psv::compile_rsv(version, period, input),
        "1151162" => return crate::payroll::form_rsv_psv::compile_psv(version, period, input),
        "EFS_1" => return crate::payroll::form_efs1::compile(version, period, input),
        _ => {}
    }
    let mut compiler = ReturnCompiler::from_input(form, version, period, boxes, input)?;
    let rows = match input {
        JVal::Array(rows) => rows.as_slice(),
        JVal::Object(_) => match as_obj(input, "input")?.get("rows") {
            None => &[],
            Some(JVal::Array(rows)) => rows.as_slice(),
            _ => return Err(PackErr::invalid("filing rows must be an array")),
        },
        _ => return Err(PackErr::invalid("expected filing snapshot")),
    };
    let mut bytes = Vec::new();
    for chunk in rows.chunks(2000) {
        bytes.extend(compiler.rows("main", chunk)?);
    }
    let encoding = compiler.encoding();
    bytes.extend(compiler.finish()?);
    Ok((bytes, encoding))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{CurrencyCode, PrefixedUlid, WireMoney, canonicalize_jcs_string};
    use aifina_ledger::domain::month_close::QuarterVatTurnover;

    #[test]
    fn tks_smoke_knd_1151001_deterministic_rounding() -> Result<(), PackErr> {
        let turnover = QuarterVatTurnover {
            pack_sha256: "ab".repeat(32),
            last_sequence: 4,
            line_count: 1,
            balance: WireMoney::new(3_000_040, CurrencyCode::RUB),
        };
        let id = PrefixedUlid::parse_with_prefix("doc", "doc_01J00000000000000000000000")
            .map_err(|e| PackErr::invalid(e.to_string()))?;
        let amount = canonicalize_jcs_string(&turnover.balance)
            .map_err(|e| PackErr::invalid(e.to_string()))?;
        assert_eq!(amount, r#"{"currency":"RUB","minor":"3000040"}"#);
        let row = format!(
            r#"{{"invoiceDate":"2026-03-31","invoiceNumber":"{}","sectionCode":"NO_NDS.81","vat":{amount}}}"#,
            id.as_str()
        );
        let flags = r#"{"NO_NDS.81":0,"NO_NDS.91":1}"#;
        let batch = format!(
            r#"{{"baseSnapshotId":"tax_01J00000000000000000000001","rows":[{row}],"sectionFlags":{flags}}}"#
        );
        let boxes = [("RU:VAT:S3:L010:TAX".into(), turnover.balance.minor)];
        let compile = || compile_return_xml("1151001", "5.12", "2026-Q1", &boxes, &batch);
        let bytes = compile()?;
        let expected = r#"<?xml version="1.0" encoding="windows-1251"?><Файл ВерсФорм="5.12"><Документ КНД="1151001" Период="2026-Q1"><НДС><Показатель Код="RU:VAT:S3:L010:TAX" СумРуб="30000" ОстКоп="40"/><КнигаПокуп КодРазд="NO_NDS.81" ПризнСвед="0"><СчетФактура Номер="doc_01J00000000000000000000000" Дата="2026-03-31" НДСКоп="3000040"/></КнигаПокуп><КнигаПрод КодРазд="NO_NDS.91" ПризнСвед="1"></КнигаПрод></НДС></Документ></Файл>"#;
        let (xml, errors) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&bytes);
        assert!(!errors);
        assert_eq!(xml, expected);
        let header = format!(
            r#"{{"baseSnapshotId":"tax_01J00000000000000000000001","sectionFlags":{flags}}}"#
        );
        let mut stream = ReturnCompiler::new("1151001", "5.12", "2026-Q1", &boxes, &header)?;
        let mut out = stream.push_chunk("NO_NDS.81", &format!("[{row}]"))?;
        assert!(!out.is_empty());
        out.extend(stream.finish()?);
        let (stream_xml, errors) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&out);
        assert!(!errors);
        assert_eq!(stream_xml, expected);
        for (knd, version) in [
            ("1152017", "5.08"),
            ("1152017", "5.09"),
            ("1151006", "5.13"),
            ("1151006", "5.14"),
            ("1153008", "5.01"),
        ] {
            let bytes = compile_return_xml(knd, version, "2026", &[("total".into(), -150)], "{}")?;
            let (xml, errors) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&bytes);
            assert!(!errors);
            assert!(xml.contains(&format!(r#"ВерсФорм="{version}"><Документ КНД="{knd}""#)));
            assert!(xml.contains(r#"СумРуб="-2" ОстКоп="50""#));
        }
        assert!(compile_return_xml("1151001", "5.09", "2026", &boxes, "{}").is_err());

        Ok(())
    }
}
