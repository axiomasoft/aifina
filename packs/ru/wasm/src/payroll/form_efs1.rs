//! Pure `no_std` compiler for `ЕФС-1` (`EFS_1` v`2026`, `UTF-8`, subsections `1.1`/`1.2`/`2`).

use super::*;
use crate::osno::opt_i64;

fn reject_abolished_code(raw: &str) -> Result<(), PackErr> {
    let trimmed = raw.trim();
    if matches!(trimmed, "ДИСТ" | "НДОМ")
        || trimmed
            .split([',', ';', ' '])
            .any(|tok| matches!(tok, "ДИСТ" | "НДОМ"))
    {
        return Err(PackErr::new(
            "aifina.tax.efs1_abolished_code_forbidden",
            format!("abolished 2026 EFS-1 work-regime code `{trimmed}` is forbidden"),
            "Remove ДИСТ/НДОМ codes from EFS-1 subsection 1.1 events under 2026 SFR format",
        ));
    }
    Ok(())
}

fn format_okz(raw: &str) -> Result<String, PackErr> {
    let b = raw.as_bytes();
    if b.len() == 6
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'.'
        && b[5].is_ascii_digit()
    {
        return Ok(String::from(raw));
    }
    if b.len() == 5 && b.iter().all(u8::is_ascii_digit) {
        return Ok(format!("{}.{}", &raw[..4], &raw[4..]));
    }
    Err(PackErr::invalid(format!(
        "OKZ code must be 5 digits (`XXXX.X`), got `{raw}`"
    )))
}

fn format_rate_pct_4(num: i128, den: i128, rm: RoundingMode) -> Result<String, PackErr> {
    let scaled = div_rounded_i128(
        num.checked_mul(1_000_000)
            .ok_or_else(|| PackErr::invalid("tariff pct overflow"))?,
        den,
        rm,
    )?;
    let val = checked_gl_i64(scaled, "tariff pct")?;
    let abs = val.unsigned_abs();
    Ok(format!("{}.{:04}", abs / 10_000, abs % 10_000))
}

fn emit_sub1_1(xml: &mut String, rows: &[JVal]) -> Result<(), PackErr> {
    if rows.is_empty() {
        return Ok(());
    }
    xml.push_str("<Подразд1_1>");
    for val in rows {
        let ev = as_obj(val, "efs1_sub1_1_event")?;
        let snils = xml_attr(req_str(ev, "person_snils")?)?;
        let fio = xml_attr(req_str(ev, "full_name")?)?;
        let date = req_str(ev, "event_date")?;
        parse_iso_date(date)?;
        let kind = req_str(ev, "event_kind")?;
        for v in [
            Some(kind),
            opt_str(ev, "work_regime_code")?,
            opt_str(ev, "special_conditions")?,
        ]
        .into_iter()
        .flatten()
        {
            reject_abolished_code(v)?;
        }
        if !matches!(
            kind,
            "ПРИЕМ" | "ПЕРЕВОД" | "УВОЛЬНЕНИЕ" | "НАЧАЛО ДОГОВОРА ГПХ" | "ОКОНЧАНИЕ ДОГОВОРА ГПХ"
        ) {
            return Err(PackErr::invalid(format!(
                "unsupported EFS-1 event `{kind}`"
            )));
        }
        let okz = format_okz(req_str(ev, "okz")?)?;
        let regime = if kind == "НАЧАЛО ДОГОВОРА ГПХ" {
            Some(if opt_bool(ev, "gph_trauma_insured", false)? {
                "ДГПХС"
            } else {
                "ДГПХ"
            })
        } else if let Some(c) = opt_str(ev, "work_regime_code")?.filter(|s| !s.is_empty()) {
            if !matches!(c, "НЕПД" | "НЕПН" | "ДГПХ" | "ДГПХС") {
                return Err(PackErr::invalid(format!(
                    "unsupported work_regime_code `{c}`"
                )));
            }
            Some(c)
        } else {
            None
        };
        let tk = opt_str(ev, "tk_article_code")?;
        if kind == "УВОЛЬНЕНИЕ" && tk.is_none_or(|s| s.trim().is_empty()) {
            return Err(PackErr::invalid(
                "EFS-1 УВОЛЬНЕНИЕ requires tk_article_code",
            ));
        }
        let cond_attr = regime.map_or_else(String::new, |c| format!(r#" КодУсл="{c}""#));
        let basis_attr = opt_attr(ev, "tk_article_code", "Основание")?;
        xml.push_str(&format!(
            r#"<Мероприятие СНИЛС="{snils}" ФИО="{fio}" Дата="{date}" Вид="{kind}" ОКЗ="{okz}"{cond_attr}{basis_attr}/>"#
        ));
    }
    xml.push_str("</Подразд1_1>");
    Ok(())
}

fn emit_sub1_2(xml: &mut String, rows: &[JVal]) -> Result<(), PackErr> {
    if rows.is_empty() {
        return Ok(());
    }
    xml.push_str("<Подразд1_2>");
    for val in rows {
        let r = as_obj(val, "efs1_sub1_2_row")?;
        let (snils, fio) = (
            xml_attr(req_str(r, "person_snils")?)?,
            xml_attr(req_str(r, "full_name")?)?,
        );
        let (from, to) = (req_str(r, "date_from")?, req_str(r, "date_to")?);
        parse_iso_date(from)?;
        parse_iso_date(to)?;
        if from > to {
            return Err(PackErr::invalid("EFS-1 1.2 date_from > date_to"));
        }
        let rk = match opt_i64(r, "rk_bps", 0)? {
            0 => String::new(),
            bps if bps > 0 => format!(r#" РК="{}.{:02}""#, bps / 10_000, (bps % 10_000) / 100),
            _ => return Err(PackErr::invalid("negative rk_bps")),
        };
        let (terr, sout, spec) = (
            opt_attr(r, "territory_code", "КодТерр")?,
            opt_attr(r, "sout_class", "СОУТ")?,
            opt_attr(r, "special_code", "ДопКод")?,
        );
        xml.push_str(&format!(
            r#"<Стаж СНИЛС="{snils}" ФИО="{fio}" ДатаНач="{from}" ДатаОконч="{to}"{terr}{rk}{sout}{spec}/>"#
        ));
    }
    xml.push_str("</Подразд1_2>");
    Ok(())
}

fn emit_section2(xml: &mut String, sec2: &JObj) -> Result<(), PackErr> {
    let (base_total, disabled_base) = (
        req_rub(sec2, "base_total")?,
        opt_rub(sec2, "disabled_base")?,
    );
    if base_total < 0 || disabled_base < 0 || disabled_base > base_total {
        return Err(PackErr::invalid("invalid EFS-1 section 2 injury bases"));
    }
    let (r_num, r_den) = (
        req_i64(sec2, "base_rate_num")?,
        req_i64(sec2, "base_rate_den")?,
    );
    let adj = opt_i64(sec2, "sfr_adj_bps", 0)?;
    let (b_num, b_den) = (
        opt_i64(sec2, "disabled_benefit_num", 60)?,
        opt_i64(sec2, "disabled_benefit_den", 100)?,
    );
    let rm = parse_rounding_mode(req_str(sec2, "rounding_mode")?)?;
    if r_num < 0
        || r_den <= 0
        || !(-4_000..=4_000).contains(&adj)
        || b_num < 0
        || b_den <= 0
        || b_num > b_den
    {
        return Err(PackErr::invalid(
            "invalid EFS-1 section 2 tariff parameters",
        ));
    }
    let (eff_num, eff_den) = (
        i128::from(r_num) * i128::from(10_000 + adj),
        i128::from(r_den) * 10_000,
    );
    let reg = div_rounded_i128(
        i128::from(base_total - disabled_base) * eff_num,
        eff_den,
        rm,
    )?;
    let dis = div_rounded_i128(
        i128::from(disabled_base) * eff_num * i128::from(b_num),
        eff_den * i128::from(b_den),
        rm,
    )?;
    let total = checked_gl_i64(reg + dis, "section 2 contrib")?;
    let pct = format_rate_pct_4(eff_num, eff_den, rm)?;
    xml.push_str(&format!(
        r#"<Раздел2 БазаВсего="{}" БазаИнв="{}" ТарифПроц="{pct}" Взносы69_11="{}"/>"#,
        format_dec2(base_total),
        format_dec2(disabled_base),
        format_dec2(total)
    ));
    Ok(())
}

pub(crate) fn compile(
    version: &str,
    period: &str,
    input: &JVal,
) -> Result<(Vec<u8>, &'static str), PackErr> {
    if version != "2026" {
        return Err(PackErr::invalid("EFS-1 requires format version 2026"));
    }
    let root = as_obj(input, "efs1_snapshot")?;
    let inn = xml_attr(req_str(root, "inn")?)?;
    let kpp = xml_attr(req_str(root, "kpp")?)?;
    let sfr_reg = xml_attr(req_str(root, "sfr_reg_num")?)?;
    let period_attr = xml_attr(period)?;
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><ЕФС-1 ВерсФорм="{version}" Период="{period_attr}" ИНН="{inn}" КПП="{kpp}" РегНомСФР="{sfr_reg}">"#
    );
    if let Some(JVal::Array(rows)) = root.get("subsection_1_1") {
        emit_sub1_1(&mut xml, rows)?;
    }
    if let Some(JVal::Array(rows)) = root.get("subsection_1_2") {
        emit_sub1_2(&mut xml, rows)?;
    }
    if let Some(JVal::Object(sec2)) = root.get("section_2") {
        emit_section2(&mut xml, sec2)?;
    }
    xml.push_str("</ЕФС-1>");
    Ok((xml.into_bytes(), "UTF-8"))
}
