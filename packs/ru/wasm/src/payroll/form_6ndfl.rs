//! Pure `no_std` compiler for `6-НДФЛ` (`1151100` v`5.05`, `windows-1251`).

use super::*;
use crate::declarations::encode;
use alloc::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct KbkPage {
    rate_pct: i64,
    persons: BTreeSet<String>,
    gross_120: i128,
    deduction_130: i128,
    net_131: i128,
    calc_140: i128,
    withheld_160: i128,
    overwithheld_180: i128,
    refunded_190: i128,
    win_withheld: [i128; 6],
    win_refunded: [i128; 6],
}

fn ens_window_slot(window: &str, quarter_prefix: &str) -> Result<Option<usize>, PackErr> {
    let Some((prefix, suffix)) = window.split_once('/') else {
        return Err(PackErr::invalid(format!("invalid ens_window `{window}`")));
    };
    let slot = match suffix {
        "01" => 0,
        "11" => 1,
        "02" => 2,
        "12" => 3,
        "03" => 4,
        "13" => 5,
        _ => {
            return Err(PackErr::invalid(format!(
                "unknown window suffix `{window}`"
            )));
        }
    };
    Ok((prefix == quarter_prefix).then_some(slot))
}

fn append_certificates(xml: &mut String, certs: &[JVal]) -> Result<(), PackErr> {
    if certs.is_empty() {
        return Ok(());
    }
    xml.push_str("<Прил1>");
    for cert_val in certs {
        let cert = as_obj(cert_val, "certificate")?;
        xml.push_str(&format!(
            r#"<СправДох СНИЛС="{}"{} ФИО="{}"{}>"#,
            xml_attr(req_str(cert, "person_snils")?)?,
            opt_attr(cert, "inn", "ИННФЛ")?,
            xml_attr(req_str(cert, "full_name")?)?,
            opt_attr(cert, "birth_date", "ДатаРожд")?,
        ));
        for kbk_val in req_arr(cert, "kbk_summaries")? {
            let ks = as_obj(kbk_val, "kbk_summary")?;
            xml.push_str(&format!(
                r#"<СведДохКБК КБК="{}" Ставка="{}" НалБаза="{}" НалИсчисл="{}" НалУдерж="{}">"#,
                checked_kbk(req_str(ks, "kbk")?)?,
                req_i64(ks, "rate_pct")?,
                format_dec2(req_rub(ks, "tax_base")?),
                whole_rubles_half_up(req_rub(ks, "tax_calculated")?)?,
                whole_rubles_half_up(req_rub(ks, "tax_withheld")?)?,
            ));
            for m_val in req_arr(ks, "months")? {
                let m = as_obj(m_val, "income_month")?;
                let code = req_str(m, "income_code")?;
                if code.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(PackErr::invalid(format!("invalid income_code `{code}`")));
                }
                let ded_code = opt_attr(m, "deduction_code", "КодВычет")?;
                let ded = opt_rub(m, "deduction")?;
                let ded_attr = if ded != 0 || !ded_code.is_empty() {
                    format!(r#" СумВычет="{}""#, format_dec2(ded))
                } else {
                    String::new()
                };
                xml.push_str(&format!(
                    r#"<ДохМес Месяц="{}" КодДоход="{code}" СумДоход="{}"{ded_code}{ded_attr}/>"#,
                    xml_attr(req_str(m, "month_no")?)?,
                    format_dec2(req_rub(m, "income")?)
                ));
            }
            xml.push_str("</СведДохКБК>");
        }
        xml.push_str("</СправДох>");
    }
    xml.push_str("</Прил1>");
    Ok(())
}

pub(crate) fn compile(
    version: &str,
    period: &str,
    input: &JVal,
) -> Result<(Vec<u8>, &'static str), PackErr> {
    if version != "5.05" {
        return Err(PackErr::invalid("6-NDFL requires format version 5.05"));
    }
    let root = as_obj(input, "ndfl6_snapshot")?;
    if req_str(root, "currency")? != "RUB" {
        return Err(PackErr::invalid("6-NDFL currency must be RUB"));
    }
    let inn = xml_attr(req_str(root, "inn")?)?;
    let kpp = xml_attr(req_str(root, "kpp")?)?;
    let oktmo = xml_attr(req_str(root, "oktmo")?)?;
    let period_attr = xml_attr(period)?;
    let quarter_prefix = opt_str(root, "quarter_prefix")?.unwrap_or("34");

    let rows = req_arr(root, "ledger_rows")?;
    if rows.is_empty() {
        return Err(PackErr::invalid("6-NDFL requires at least one ledger row"));
    }
    let mut pages: BTreeMap<String, KbkPage> = BTreeMap::new();
    for row_val in rows {
        let row = as_obj(row_val, "ndfl_ledger_row")?;
        let person = req_str(row, "person_id")?;
        let kbk = checked_kbk(req_str(row, "kbk")?)?;
        let rate_pct = req_i64(row, "rate_pct")?;
        let window = req_str(row, "ens_window")?;
        let (gross, ded, net) = (
            req_rub(row, "gross_base")?,
            opt_rub(row, "deduction")?,
            req_rub(row, "net_base")?,
        );
        if i128::from(gross) - i128::from(ded) != i128::from(net) {
            return Err(PackErr::invalid("net_base != gross_base - deduction"));
        }
        let (calc, wh, credit, refunded) = (
            req_rub(row, "calculated")?,
            req_rub(row, "withheld")?,
            opt_rub(row, "credit")?,
            opt_rub(row, "refunded")?,
        );
        if wh < 0 || credit < 0 || refunded < 0 {
            return Err(PackErr::invalid("negative withheld/credit/refunded"));
        }
        let slot = ens_window_slot(window, quarter_prefix)?;
        let e = pages.entry(String::from(kbk)).or_default();
        if e.rate_pct == 0 {
            e.rate_pct = rate_pct;
        } else if e.rate_pct != rate_pct {
            return Err(PackErr::invalid("conflicting rate_pct for same KBK"));
        }
        e.persons.insert(String::from(person));
        for (dst, v) in [
            (&mut e.gross_120, gross),
            (&mut e.deduction_130, ded),
            (&mut e.net_131, net),
            (&mut e.calc_140, calc),
            (&mut e.withheld_160, wh),
            (&mut e.overwithheld_180, credit),
            (&mut e.refunded_190, refunded),
        ] {
            acc_i128(dst, v, "6-NDFL line")?;
        }
        if let Some(idx) = slot {
            acc_i128(&mut e.win_withheld[idx], wh, "window withheld")?;
            acc_i128(&mut e.win_refunded[idx], refunded, "window refunded")?;
        }
    }

    let mut xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ВерсФорм="{version}"><Документ КНД="1151100" Период="{period_attr}" ИНН="{inn}" КПП="{kpp}" ОКТМО="{oktmo}"><НДФЛ6_2>"#
    );
    let mut s2_xml = String::new();
    for (kbk, p) in &pages {
        let mut w = [0i64; 6];
        let mut r = [0i64; 6];
        for i in 0..6 {
            w[i] = whole_rubles_half_up(checked_gl_i64(p.win_withheld[i], "02x")?)?;
            r[i] = whole_rubles_half_up(checked_gl_i64(p.win_refunded[i], "03x")?)?;
        }
        let l020 = checked_gl_i64(w.iter().map(|&v| i128::from(v)).sum(), "020")?;
        let l030 = checked_gl_i64(r.iter().map(|&v| i128::from(v)).sum(), "030")?;
        xml.push_str(&format!(
            r#"<Раздел1 КБК="{kbk}" Стр020="{l020}" Стр021="{}" Стр022="{}" Стр023="{}" Стр024="{}" Стр025="{}" Стр026="{}" Стр030="{l030}" Стр031="{}" Стр032="{}" Стр033="{}" Стр034="{}" Стр035="{}" Стр036="{}"/>"#,
            w[0], w[1], w[2], w[3], w[4], w[5], r[0], r[1], r[2], r[3], r[4], r[5]
        ));
        let rub_i = |v| whole_rubles_half_up(checked_gl_i64(v, "6-NDFL rub")?);
        let (l140, l160, l180, l190) = (
            rub_i(p.calc_140)?,
            rub_i(p.withheld_160)?,
            rub_i(p.overwithheld_180)?,
            rub_i(p.refunded_190)?,
        );
        let l170 = (l140 - l160).max(0);
        s2_xml.push_str(&format!(
            r#"<Раздел2 КБК="{kbk}" Ставка="{}" Стр110="{}" Стр120="{}" Стр130="{}" Стр131="{}" Стр140="{l140}" Стр160="{l160}" Стр161="{}" Стр162="{}" Стр163="{}" Стр164="{}" Стр165="{}" Стр166="{}" Стр170="{l170}" Стр180="{l180}" Стр190="{l190}"/>"#,
            p.rate_pct,
            p.persons.len(),
            format_dec2(checked_gl_i64(p.gross_120, "120")?),
            format_dec2(checked_gl_i64(p.deduction_130, "130")?),
            format_dec2(checked_gl_i64(p.net_131, "131")?),
            w[0], w[1], w[2], w[3], w[4], w[5]
        ));
    }
    xml.push_str(&s2_xml);
    if let Some(JVal::Array(certs)) = root.get("certificates") {
        append_certificates(&mut xml, certs)?;
    }
    xml.push_str("</НДФЛ6_2></Документ></Файл>");
    Ok((encode(&xml)?, "windows-1251"))
}
