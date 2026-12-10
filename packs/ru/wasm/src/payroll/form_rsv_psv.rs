//! Pure `no_std` compilers for `РСВ` (`1151111` v`5.08`) and `ПСВ` (`1151162` v`5.01`).

use super::*;
use crate::declarations::encode;
use crate::osno::opt_i64;

fn validate_and_emit_app31(xml: &mut String, app: &JObj) -> Result<(), PackErr> {
    let okved = xml_attr(req_str(app, "okved_code")?)?;
    let total = req_rub(app, "total_income")?;
    let profile = req_rub(app, "profile_income")?;
    let min_bps = opt_i64(app, "min_share_bps", 7_000)?;
    if total <= 0 || profile < 0 || profile > total || !(7_000..=10_000).contains(&min_bps) {
        return Err(PackErr::new(
            "aifina.tax.rsv_app31_invalid",
            "invalid Appendix 3.1 income totals or share floor",
            "Provide positive total_income, 0 <= profile_income <= total_income, min_share_bps >= 7000",
        ));
    }
    if i128::from(profile) * 10_000 < i128::from(total) * i128::from(min_bps) {
        return Err(PackErr::new(
            "aifina.tax.rsv_app31_share_below_threshold",
            "profile OKVED income share is below 70% threshold",
            "Tariff 32/30 requires >= 70% qualifying revenue",
        ));
    }
    let rm = parse_rounding_mode(opt_str(app, "rounding_mode")?.unwrap_or("HALF_UP"))?;
    let share_bps = div_rounded_i128(i128::from(profile) * 10_000, i128::from(total), rm)?;
    let share_i64 = checked_gl_i64(share_bps, "app31 share bps")?;
    xml.push_str(&format!(
        r#"<Прил3_1 ОКВЭД="{okved}" ДоходВсего="{}" ДоходПроф="{}" ДоляПрофПроц="{}"/>"#,
        format_dec2(total),
        format_dec2(profile),
        format_dec2(share_i64)
    ));
    Ok(())
}

pub(crate) fn compile_rsv(
    version: &str,
    period: &str,
    input: &JVal,
) -> Result<(Vec<u8>, &'static str), PackErr> {
    if version != "5.08" {
        return Err(PackErr::invalid("RSV requires format version 5.08"));
    }
    let root = as_obj(input, "rsv_snapshot")?;
    if req_str(root, "currency")? != "RUB" {
        return Err(PackErr::invalid("RSV currency must be RUB"));
    }
    let inn = xml_attr(req_str(root, "inn")?)?;
    let kpp = xml_attr(req_str(root, "kpp")?)?;
    let oktmo = xml_attr(req_str(root, "oktmo")?)?;
    let period_attr = xml_attr(period)?;

    let subsections = req_arr(root, "subsections")?;
    if subsections.is_empty() {
        return Err(PackErr::invalid("RSV requires at least one subsection"));
    }
    let mut requires_app31 = false;
    let mut total_contrib_s1 = 0i128;
    let mut sub_xml = String::new();
    for sub_val in subsections {
        let sub = as_obj(sub_val, "rsv_subsection")?;
        let tariff = req_str(sub, "tariff_code")?;
        if !matches!(tariff, "01" | "06" | "22" | "30" | "32") {
            return Err(PackErr::invalid(format!(
                "unsupported RSV tariff `{tariff}`"
            )));
        }
        if matches!(tariff, "30" | "32") {
            requires_app31 = true;
        }
        let insured = req_i64(sub, "insured_count")?;
        let [b_tot, b_in, b_ov, c_in, c_ov] = [
            req_rub(sub, "base_total")?,
            req_rub(sub, "base_within_epb")?,
            req_rub(sub, "base_over_epb")?,
            req_rub(sub, "contrib_within_epb")?,
            req_rub(sub, "contrib_over_epb")?,
        ];
        if insured < 0 || [b_tot, b_in, b_ov, c_in, c_ov].iter().any(|&v| v < 0) {
            return Err(PackErr::invalid("negative RSV subsection aggregate"));
        }
        let c_sum = checked_gl_i64(i128::from(c_in) + i128::from(c_ov), "subsection contrib")?;
        acc_i128(&mut total_contrib_s1, c_sum, "section 1 total")?;
        sub_xml.push_str(&format!(
            r#"<Подраздел1 КодТарифа="{tariff}" КолЗЛ="{insured}" Стр030="{}" Стр050="{}" Стр051="{}" Стр060="{}" Стр061="{}" Стр062="{}"/>"#,
            format_dec2(b_tot), format_dec2(b_in), format_dec2(b_ov),
            format_dec2(c_sum), format_dec2(c_in), format_dec2(c_ov)
        ));
    }

    let mut xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ВерсФорм="{version}"><Документ КНД="1151111" Период="{period_attr}" ИНН="{inn}" КПП="{kpp}" ОКТМО="{oktmo}"><РасчетСВ><Раздел1 СумСВВсего="{}"/>{sub_xml}"#,
        format_dec2(checked_gl_i64(total_contrib_s1, "section 1 total")?)
    );
    match root.get("appendix3_1") {
        Some(JVal::Object(app)) => validate_and_emit_app31(&mut xml, app)?,
        None | Some(JVal::Null) if requires_app31 => {
            return Err(PackErr::new(
                "aifina.tax.rsv_app31_required",
                "Appendix 3.1 is mandatory for SME tariff 32/30",
                "Include verified appendix3_1 income share data in RSV snapshot",
            ));
        }
        None | Some(JVal::Null) => {}
        _ => return Err(PackErr::invalid("appendix3_1 must be object")),
    }

    let cards = req_arr(root, "section3")?;
    xml.push_str("<Раздел3>");
    for card_val in cards {
        let card = as_obj(card_val, "rsv_section3_card")?;
        let is_eio = u8::from(opt_bool(card, "is_eio_imputed", false)?);
        xml.push_str(&format!(
            r#"<КарточкаЗЛ СНИЛС="{}"{} ФИО="{}" ПризнЕИО="{is_eio}">"#,
            xml_attr(req_str(card, "person_snils")?)?,
            opt_attr(card, "inn", "ИННФЛ")?,
            xml_attr(req_str(card, "full_name")?)?,
        ));
        for m_val in req_arr(card, "months")? {
            let m = as_obj(m_val, "section3_month")?;
            let cat = req_str(m, "category_code")?;
            if !matches!(cat, "НР" | "ПВ" | "МС" | "ПО" | "ЭКБ") {
                return Err(PackErr::invalid(format!("unsupported category `{cat}`")));
            }
            let vals = [
                req_rub(m, "line_140_total")?,
                req_rub(m, "line_150_base_within_epb")?,
                opt_rub(m, "base_over_epb")?,
                req_rub(m, "line_170_contrib_within_epb")?,
                opt_rub(m, "contrib_over_epb")?,
            ];
            if vals.iter().any(|&v| v < 0) {
                return Err(PackErr::invalid("negative RSV Section 3 amount"));
            }
            xml.push_str(&format!(
                r#"<Месяц НомМес="{}" КодКат="{cat}" Стр140="{}" Стр150="{}" СверхЕПБ="{}" Стр170="{}" ВзнСверх="{}"/>"#,
                xml_attr(req_str(m, "month_no")?)?,
                format_dec2(vals[0]), format_dec2(vals[1]), format_dec2(vals[2]),
                format_dec2(vals[3]), format_dec2(vals[4])
            ));
        }
        xml.push_str("</КарточкаЗЛ>");
    }
    xml.push_str("</Раздел3></РасчетСВ></Документ></Файл>");
    Ok((encode(&xml)?, "windows-1251"))
}

pub(crate) fn compile_psv(
    version: &str,
    period: &str,
    input: &JVal,
) -> Result<(Vec<u8>, &'static str), PackErr> {
    if version != "5.01" {
        return Err(PackErr::invalid("PSV requires format version 5.01"));
    }
    let root = as_obj(input, "psv_snapshot")?;
    if req_str(root, "currency")? != "RUB" {
        return Err(PackErr::invalid("PSV currency must be RUB"));
    }
    let (inn, kpp, per) = (
        xml_attr(req_str(root, "inn")?)?,
        xml_attr(req_str(root, "kpp")?)?,
        xml_attr(period)?,
    );
    let persons = req_arr(root, "persons")?;
    if persons.is_empty() {
        return Err(PackErr::invalid("PSV requires at least one insured person"));
    }
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="windows-1251"?><Файл ВерсФорм="{version}"><Документ КНД="1151162" Период="{per}" ИНН="{inn}" КПП="{kpp}"><ПерсСвФЛ>"#
    );
    for p_val in persons {
        let p = as_obj(p_val, "psv_person")?;
        let l070 = req_rub(p, "line_070_payments")?;
        if l070 < 0 {
            return Err(PackErr::invalid("negative PSV line 070 amount"));
        }
        let eio = u8::from(opt_bool(p, "is_eio_imputed", false)?);
        xml.push_str(&format!(
            r#"<СведФЛ СНИЛС="{}"{} ФИО="{}" Стр070="{}" ПризнЕИО="{eio}"/>"#,
            xml_attr(req_str(p, "person_snils")?)?,
            opt_attr(p, "inn", "ИННФЛ")?,
            xml_attr(req_str(p, "full_name")?)?,
            format_dec2(l070)
        ));
    }
    xml.push_str("</ПерсСвФЛ></Документ></Файл>");
    Ok((encode(&xml)?, "windows-1251"))
}
