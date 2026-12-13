//! Pure RU EDO formal XML emitters (`#![forbid(unsafe_code)]`, `no_std` + `alloc`).

#![forbid(unsafe_code)]

pub mod on_docnpno_503_knd1184076;
pub mod reconciliation_act_501;
pub mod universal_messages_us;
pub mod upd_503_ukd_502;

use crate::escape_xml;
use crate::math::PackErr;
use alloc::{format, string::String, vec::Vec};

/// Encode UTF-8 XML text into Windows-1251 bytes, rejecting unrepresentable characters.
pub fn encode_cp1251(xml: &str) -> Result<Vec<u8>, PackErr> {
    let (bytes, _, errors) = encoding_rs::WINDOWS_1251.encode(xml);
    if errors {
        return Err(PackErr::invalid(
            "XML contains characters outside Windows-1251",
        ));
    }
    Ok(bytes.into_owned())
}

/// Format an ISO `YYYY-MM-DD` date into Russian `DD.MM.YYYY` wire format.
pub fn format_dd_mm_yyyy(iso: &str) -> Result<String, PackErr> {
    let b = iso.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b[..4]
            .iter()
            .chain(&b[5..7])
            .chain(&b[8..])
            .all(u8::is_ascii_digit)
    {
        return Err(PackErr::invalid("expected YYYY-MM-DD date"));
    }
    Ok(format!("{}.{}.{}", &iso[8..10], &iso[5..7], &iso[0..4]))
}

/// Format signed minor units (exponent 2) as an exact decimal string without floats.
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

/// Validate a statutory XML file identity (`<prefix>_<tail>`, `<= 255` ASCII chars).
pub fn basename_for_prefix(id: &str, prefix: &str) -> Result<String, PackErr> {
    if !id
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('_') && rest.len() > 1)
        || id.len() > 255
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(PackErr::invalid("invalid statutory file identity"));
    }
    Ok(format!("{id}.xml"))
}

pub(crate) fn push_elem(out: &mut String, tag: &str, attrs: &[(&str, &str)], empty: bool) {
    out.push('<');
    out.push_str(tag);
    for &(k, v) in attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        out.push_str(&escape_xml(v));
        out.push('"');
    }
    if empty {
        out.push_str("/>");
    } else {
        out.push('>');
    }
}

fn push_rnpt(xml: &mut String, line: &upd_503_ukd_502::UpdLine, net: &str) -> Result<(), PackErr> {
    let mut codes = line.trace_codes.iter().filter(|code| {
        let mut fields = code.split('/');
        [8, 6, 7, 3].into_iter().enumerate().all(|(i, n)| {
            fields.next().is_some_and(|s| {
                (s.len() == n || i == 3 && s.len() == 4) && s.bytes().all(|b| b.is_ascii_digit())
            })
        }) && fields.next().is_none()
    });
    let Some(code) = codes.next() else {
        return Ok(());
    };
    if codes.next().is_some() {
        return Err(PackErr::invalid("multiple RNPT require line allocations"));
    }
    let n = line.qty_scaled_11.unsigned_abs();
    let sign = if line.qty_scaled_11 < 0 { "-" } else { "" };
    let qty = format!("{sign}{}.{:011}", n / 100_000_000_000, n % 100_000_000_000);
    let attrs = [
        ("НомТовПрослеж", code.as_str()),
        ("ЕдИзмПрослеж", "796"),
        ("НаимЕдИзмПрослеж", "шт"),
        (
            "КолВЕдПрослеж",
            qty.trim_end_matches('0').trim_end_matches('.'),
        ),
        ("СтТовБезНДСПрослеж", net),
    ];
    push_elem(xml, "ДопСведТов", &[], false);
    push_elem(xml, "СведПрослеж", &attrs, true);
    push_close(xml, "ДопСведТов");
    Ok(())
}

pub(crate) fn push_close(out: &mut String, tag: &str) {
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

pub(crate) fn has_invalid_xml_chars(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}'
        )
    })
}

#[cfg(test)]
mod tests {
    use crate::{LocalizationBatchRequest, evaluate_localization_batch};

    #[test]
    fn localization_2_0_dispatch_covers_edo_bank_and_eaeu() {
        let req = |op: &str, policy: &str, facts: &str| LocalizationBatchRequest {
            operation_code: op.into(),
            effective_date: "2026-12-08".into(),
            policy_snapshot_json: policy.into(),
            batch_facts_jcs: facts.into(),
        };
        let us = evaluate_localization_batch(&req(
            "ru.edo.universal_message.encode",
            "{}",
            r#"{"code":"1999","reasonText":"OK"}"#,
        ))
        .expect("us");
        assert_eq!(us.items[0].item_key, "1999");

        let bic = evaluate_localization_batch(&req(
            "ru.bank.bic_key_515.validate",
            "{}",
            r#"{"account":"40702810200000000001","bic":"044525225","inn":"500100732259","uin":"10000000000000000001"}"#,
        ))
        .expect("bic");
        assert!(bic.items[0].result_jcs.contains("\"innValid\":true"));
        assert!(bic.items[0].result_jcs.contains("\"uinValid\":true"));

        let acq = evaluate_localization_batch(&req(
            "ru.bank.acquiring_5703.settle",
            "{}",
            r#"{"currency":"RUB","feeMinor":"0","grossMinor":"10000","isSbp":true}"#,
        ))
        .expect("acq");
        assert!(acq.items[0].result_jcs.contains("\"entryCount\":1"));
    }
}
