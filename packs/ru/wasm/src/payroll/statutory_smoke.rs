//! Fast `--lib` smoke tests for `6-НДФЛ`, `РСВ 5.08`, `ПСВ`, `ЕФС-1`, and `RU_PAYROLL_KS_EVAL`.

use crate::json::{as_obj, parse_json, to_jcs_string};
use crate::math::PackErr;
use crate::{compile_return_xml, dispatch_procedure};
use alloc::{format, string::String, vec::Vec};

const KS_RULES_RAW: &str = include_str!("../../../release/payroll_statutory_ks_rules.json");

fn rub(m: i64) -> String {
    format!(r#"{{"currency":"RUB","minor":"{m}"}}"#)
}

fn jcs(raw: &str) -> Result<String, PackErr> {
    Ok(to_jcs_string(&parse_json(raw)?))
}

fn compile_cp1251(form: &str, ver: &str, per: &str, raw: &str) -> Result<String, PackErr> {
    let snap = jcs(raw)?;
    let bytes = compile_return_xml(form, ver, per, &[], &snap)?;
    assert_eq!(bytes, compile_return_xml(form, ver, per, &[], &snap)?);
    let (xml, err) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&bytes);
    assert!(!err);
    Ok(xml.into_owned())
}

fn expect_err(form: &str, ver: &str, per: &str, raw: &str, code: &str) -> Result<(), PackErr> {
    let got = compile_return_xml(form, ver, per, &[], &jcs(raw)?).map_err(|e| e.code);
    assert_eq!(got, Err(String::from(code)));
    Ok(())
}

fn assert_has(xml: &str, needles: &[&str]) {
    for s in needles {
        assert!(xml.contains(s), "missing `{s}`");
    }
}

fn check_ks(knd: &str, body: &str, want: &[&str], min_eval: i64) -> Result<(), PackErr> {
    let all = parse_json(KS_RULES_RAW)?;
    let r = as_obj(&all, "rules")?
        .get(knd)
        .ok_or_else(|| PackErr::invalid("knd"))?;
    let snap = jcs(&format!(
        r#"{{"form_knd":"{knd}","rules":{},{body}}}"#,
        to_jcs_string(r)
    ))?;
    let (mut failed, mut ev, mut cr) = (Vec::new(), 0, 0);
    for d in dispatch_procedure("RU_PAYROLL_KS_EVAL", &snap)? {
        if d.entry_kind == "KS_FINDING" {
            if let Some((id, _)) = d.tags.first() {
                failed.push(id.clone());
            }
        } else if d.entry_kind == "KS_SUMMARY" {
            (ev, cr) = (d.base_minor, d.tax_minor);
        }
    }
    assert!(ev >= min_eval);
    assert_eq!(cr as usize, want.len());
    assert_eq!(failed, want);
    Ok(())
}

fn nr(k: &str, r: i64, w: &str, g: i64, d: i64, t: i64) -> String {
    let (gc, dc, nc, tc) = (rub(g), rub(d), rub(g - d), rub(t));
    format!(
        r#"{{"calculated":{tc},"deduction":{dc},"ens_window":"{w}","gross_base":{gc},"kbk":"18210102{k}0011000110","net_base":{nc},"person_id":"per_01J00000000000000000000001","rate_pct":{r},"withheld":{tc}}}"#
    )
}

fn rsv_m(m: &str, c: &str, v: [i64; 5]) -> String {
    let [l140, l150, ov, l170, cov] = v.map(rub);
    format!(
        r#"{{"base_over_epb":{ov},"category_code":"{c}","contrib_over_epb":{cov},"line_140_total":{l140},"line_150_base_within_epb":{l150},"line_170_contrib_within_epb":{l170},"month_no":"{m}"}}"#
    )
}

fn rsv_sub(code: &str, n: i64, v: [i64; 5]) -> String {
    let [tot, bi, bo, ci, co] = v.map(rub);
    format!(
        r#"{{"base_over_epb":{bo},"base_total":{tot},"base_within_epb":{bi},"contrib_over_epb":{co},"contrib_within_epb":{ci},"insured_count":{n},"tariff_code":"{code}"}}"#
    )
}

#[test]
fn form_6ndfl_7kbk_and_ks_refusal() -> Result<(), PackErr> {
    let rows = [
        nr("01", 13, "21/01", 240_420_000, 420_000, 31_200_000),
        nr("08", 15, "31/01", 260_000_000, 0, 39_000_000),
        nr("15", 18, "33/01", 1_500_000_000, 0, 270_000_000),
        nr("16", 20, "34/01", 3_000_000_000, 0, 600_000_000),
        nr("17", 22, "34/02", 229_580_000, 0, 50_507_600),
        nr("17", 22, "34/13", 270_420_000, 0, 59_492_400),
        nr("21", 13, "34/01", 500_000_000, 0, 65_000_000),
        nr("23", 15, "34/02", 60_000_000, 0, 9_000_000),
        nr("23", 15, "34/13", 40_000_000, 0, 6_000_000),
    ];
    let (d1, g1, b1, t1) = (
        rub(420_000),
        rub(240_420_000),
        rub(240_000_000),
        rub(31_200_000),
    );
    let (b2, t2) = (rub(500_000_000), rub(65_000_000));
    let cert = format!(
        r#"[{{"full_name":"Северов И.П.","inn":"519012345678","kbk_summaries":[{{"kbk":"18210102010011000110","months":[{{"deduction":{d1},"deduction_code":"126","income":{g1},"income_code":"2000","month_no":"01"}}],"rate_pct":13,"tax_base":{b1},"tax_calculated":{t1},"tax_withheld":{t1}}},{{"kbk":"18210102210011000110","months":[{{"income":{b2},"income_code":"2006","month_no":"01"}}],"rate_pct":13,"tax_base":{b2},"tax_calculated":{t2},"tax_withheld":{t2}}}],"person_snils":"112-233-445 95"}}]"#
    );
    let raw = format!(
        r#"{{"certificates":{cert},"currency":"RUB","inn":"5190112233","kpp":"519001001","ledger_rows":[{}],"oktmo":"47701000","quarter_prefix":"34"}}"#,
        rows.join(",")
    );
    let xml = compile_cp1251("1151100", "5.05", "2026", &raw)?;
    assert_eq!(xml.matches("<Раздел2 ").count(), 7);
    assert_has(
        &xml,
        &[
            r#"КБК="18210102010011000110" Ставка="13" Стр110="1" Стр120="2404200.00" Стр130="4200.00" Стр131="2400000.00" Стр140="312000""#,
            r#"КБК="18210102080011000110" Ставка="15" Стр110="1" Стр120="2600000.00" Стр130="0.00" Стр131="2600000.00" Стр140="390000""#,
            r#"КБК="18210102150011000110" Ставка="18" Стр110="1" Стр120="15000000.00" Стр130="0.00" Стр131="15000000.00" Стр140="2700000""#,
            r#"КБК="18210102160011000110" Ставка="20" Стр110="1" Стр120="30000000.00" Стр130="0.00" Стр131="30000000.00" Стр140="6000000""#,
            r#"КБК="18210102170011000110" Ставка="22" Стр110="1" Стр120="5000000.00" Стр130="0.00" Стр131="5000000.00" Стр140="1100000""#,
            r#"КБК="18210102210011000110" Ставка="13" Стр110="1" Стр120="5000000.00" Стр130="0.00" Стр131="5000000.00" Стр140="650000""#,
            r#"КБК="18210102230011000110" Ставка="15" Стр110="1" Стр120="1000000.00" Стр130="0.00" Стр131="1000000.00" Стр140="150000""#,
            r#"Стр026="594924""#,
            r#"Стр166="594924""#,
            r#"Стр026="60000""#,
            r#"Стр166="60000""#,
            r#"КодДоход="2006""#,
        ],
    );
    let ks = |l161: i64, base: i64| {
        format!(
            r#""collections":{{"ndfl6_sec2_pages":[{{"kbk_20":"18210102010011000110","line_120_minor":"240420000","line_130_minor":"420000","line_131_minor":"240000000","line_140_minor":"31200000"}},{{"kbk_20":"18210102210011000110","line_120_minor":"500000000","line_130_minor":"0","line_131_minor":"500000000","line_140_minor":"65000000"}}],"ndfl6_sec1_sec2_windows":[{{"kbk_20":"18210102160011000110","line_020_minor":"600000000","line_021_minor":"600000000","line_022_minor":"0","line_023_minor":"0","line_024_minor":"0","line_025_minor":"0","line_026_minor":"0","line_161_minor":"{l161}","line_162_minor":"0","line_163_minor":"0","line_164_minor":"0","line_165_minor":"0","line_166_minor":"0"}}],"ndfl6_app1_rows":[{{"deduction_minor":"420000","income_minor":"240420000","kbk_20":"18210102010011000110","person_snils":"112-233-445 95","tax_base_minor":"{base}","tax_calc_minor":"31200000","tax_withheld_minor":"31200000"}},{{"deduction_minor":"0","income_minor":"500000000","kbk_20":"18210102210011000110","person_snils":"112-233-445 95","tax_base_minor":"500000000","tax_calc_minor":"65000000","tax_withheld_minor":"65000000"}}]}}"#
        )
    };
    check_ks("1151100", &ks(600_000_000, 240_000_000), &[], 4)?;
    check_ks(
        "1151100",
        &ks(600_000_100, 240_000_000),
        &["KS-NDFL6-1_40"],
        4,
    )?;
    check_ks(
        "1151100",
        &ks(600_000_000, 239_999_900),
        &["KS-NDFL6-APP1-GROUP"],
        4,
    )?;
    Ok(())
}

#[test]
fn form_rsv_psv_efs1_and_group_ks() -> Result<(), PackErr> {
    let m_nr = rsv_m(
        "11",
        "НР",
        [4_063_950, 2_900_000, 1_163_950, 870_000, 175_756],
    );
    let m_pv = rsv_m("11", "ПВ", [5_936_050, 0, 5_936_050, 0, 890_408]);
    let m_eio = rsv_m("11", "НР", [2_709_300, 2_709_300, 0, 812_790, 0]);
    let s01 = rsv_sub(
        "01",
        2,
        [6_773_250, 5_609_300, 1_163_950, 1_682_790, 175_756],
    );
    let s32 = rsv_sub("32", 1, [5_936_050, 0, 5_936_050, 0, 890_408]);
    let [pi, ti] = [84_000_000, 100_000_000].map(rub);
    let rsv_raw = format!(
        r#"{{"appendix3_1":{{"min_share_bps":7000,"okved_code":"26.20","profile_income":{pi},"rounding_mode":"HALF_UP","total_income":{ti}}},"currency":"RUB","inn":"7701123456","kpp":"770101001","oktmo":"45375000","section3":[{{"full_name":"Сотрудников А.","is_eio_imputed":false,"months":[{m_nr},{m_pv}],"person_snils":"112-233-445 95"}},{{"full_name":"Директоров ЕИО","is_eio_imputed":true,"months":[{m_eio}],"person_snils":"223-344-556 01"}}],"subsections":[{s01},{s32}]}}"#
    );
    assert_has(
        &compile_cp1251("1151111", "5.08", "2026", &rsv_raw)?,
        &[
            r#"КодТарифа="01""#,
            r#"КодТарифа="32""#,
            r#"ДоляПрофПроц="84.00""#,
            r#"КодКат="НР" Стр140="40639.50" Стр150="29000.00" СверхЕПБ="11639.50" Стр170="8700.00" ВзнСверх="1757.56""#,
            r#"КодКат="ПВ" Стр140="59360.50" Стр150="0.00" СверхЕПБ="59360.50" Стр170="0.00" ВзнСверх="8904.08""#,
            r#"ПризнЕИО="1"><Месяц НомМес="11" КодКат="НР" Стр140="27093.00""#,
        ],
    );
    let low = rsv_raw.replace("84000000", "69000000");
    expect_err(
        "1151111",
        "5.08",
        "2026",
        &low,
        "aifina.tax.rsv_app31_share_below_threshold",
    )?;
    let psv = format!(
        r#"{{"currency":"RUB","inn":"7701123456","kpp":"770101001","persons":[{{"full_name":"Директоров ЕИО","is_eio_imputed":true,"line_070_payments":{},"person_snils":"223-344-556 01"}}]}}"#,
        rub(2_709_300)
    );
    assert_has(
        &compile_cp1251("1151162", "5.01", "2026-11", &psv)?,
        &[r#"Стр070="27093.00" ПризнЕИО="1""#],
    );
    let [eb, db] = [10_000_000, 0].map(rub);
    let efs = format!(
        r#"{{"inn":"7701123456","kpp":"770101001","section_2":{{"base_rate_den":1000,"base_rate_num":2,"base_total":{eb},"disabled_base":{db},"rounding_mode":"HALF_UP","sfr_adj_bps":0}},"sfr_reg_num":"087-101-000123","subsection_1_1":[{{"event_date":"2026-01-12","event_kind":"ПРИЕМ","full_name":"Сотрудников А.","okz":"25120","person_snils":"112-233-445 95"}},{{"event_date":"2026-02-01","event_kind":"НАЧАЛО ДОГОВОРА ГПХ","full_name":"Подрядчиков О.","gph_trauma_insured":true,"okz":"2512.0","person_snils":"334-455-667 12"}}],"subsection_1_2":[{{"date_from":"2026-01-12","date_to":"2026-12-31","full_name":"Сотрудников А.","person_snils":"112-233-445 95","rk_bps":14000,"sout_class":"3.1","territory_code":"РКС"}}]}}"#
    );
    let efs_bytes = compile_return_xml("EFS_1", "2026", "2026", &[], &jcs(&efs)?)?;
    let efs_xml = core::str::from_utf8(&efs_bytes).map_err(|_| PackErr::invalid("utf8"))?;
    assert_has(
        efs_xml,
        &[
            r#"encoding="UTF-8""#,
            r#"ОКЗ="2512.0""#,
            r#"КодУсл="ДГПХС""#,
            r#"Взносы69_11="200.00""#,
        ],
    );
    for c in ["ДИСТ", "НДОМ"] {
        let bad = format!(
            r#"{{"inn":"7701123456","kpp":"770101001","sfr_reg_num":"087-101-000123","subsection_1_1":[{{"event_date":"2026-03-01","event_kind":"ПЕРЕВОД","full_name":"Иванов","okz":"2512.0","person_snils":"112-233-445 95","work_regime_code":"{c}"}}]}}"#
        );
        expect_err(
            "EFS_1",
            "2026",
            "2026",
            &bad,
            "aifina.tax.efs1_abolished_code_forbidden",
        )?;
    }
    let rsv_ks = |s3_c: i64, nr_v: i64, pv: i64| {
        format!(
            r#""cells":{{"R1_SUB1":{{"030_total":"12709300","061_total":"2748954"}}}},"collections":{{"rsv_section3_rows":[{{"contrib_total_minor":"{s3_c}","line_140_minor":"{nr_v}","month_no":"11","nr_140_minor":"{nr_v}","person_snils":"112-233-445 95","pv_140_minor":"0"}},{{"contrib_total_minor":"890408","line_140_minor":"{pv}","month_no":"11","nr_140_minor":"0","person_snils":"112-233-445 95","pv_140_minor":"{pv}"}},{{"contrib_total_minor":"812790","line_140_minor":"2709300","month_no":"11","nr_140_minor":"2709300","person_snils":"223-344-556 01","pv_140_minor":"0"}}]}}"#
        )
    };
    check_ks("1151111", &rsv_ks(1_045_756, 4_063_950, 5_936_050), &[], 2)?;
    check_ks(
        "1151111",
        &rsv_ks(1_045_757, 4_063_950, 5_936_050),
        &["KS-RSV-SV-0_2_0_4"],
        2,
    )?;
    check_ks(
        "1151111",
        &rsv_ks(1_045_756, 4_000_000, 6_000_000),
        &["KS-RSV-SV-1_152"],
        2,
    )?;
    let psv_ks = |v: i64| {
        format!(
            r#""cells":{{"META":{{"period_month":"2026-11"}},"PSV":{{"070_total":"{v}"}}}},"peers":{{"1151111":{{"2026-11":{{"R3_TOTAL":{{"140_month":"2709300"}}}}}}}}"#
        )
    };
    check_ks("1151162", &psv_ks(2_709_300), &[], 1)?;
    check_ks("1151162", &psv_ks(2_709_299), &["KS-PSV-070-EQ-RSV-140"], 1)?;
    let bad_efs_ks = r#""collections":{"efs1_sub1_1_rows":[{"work_regime_code":"ДИСТ"}]}"#;
    check_ks("EFS_1", bad_efs_ks, &["KS-EFS1-NO-ABOLISHED-CODES"], 1)?;
    Ok(())
}
