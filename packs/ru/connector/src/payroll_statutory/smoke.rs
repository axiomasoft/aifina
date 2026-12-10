//! Fast `--lib` smoke test for `prepare_release`, offline `libxml2` XSD, and `KsRuleAst`/CEL barrier.

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_pack_ru_wasm::{compile_return_xml, dispatch_procedure};
use aifina_tax::ports::CountryTaxPackRunner;
use aifina_xml_xsd::Libxml2XsdValidator;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::precheck::{run_precheck, validate_xml_offline};
use crate::release_candidate::{
    payroll_statutory::{KS_RULES_PATH, STATUTORY_SCHEMAS},
    prepare_release,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct NativeRuPackRunner;

impl CountryTaxPackRunner for NativeRuPackRunner {
    fn run_period_procedure(&mut self, code: &str, batch: &str) -> Result<String, ProblemDetails> {
        let deltas = dispatch_procedure(code, batch)
            .map_err(|e| ProblemDetails::from_code(&e.code, e.detail).with_status(422))?;
        let wire: Vec<Value> = deltas
            .into_iter()
            .map(|d| json!({"entryKind":d.entry_kind,"sign":d.sign,"baseMinor":d.base_minor.to_string(),"taxMinor":d.tax_minor.to_string(),"account":d.gl_account_code,"tags":d.tags,"metadata":d.metadata_json}))
            .collect();
        canonicalize_jcs_string(&wire).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.jcs_error", e.to_string()).with_status(422)
        })
    }

    fn compile_return(
        &mut self,
        f: &str,
        v: &str,
        p: &str,
        b: &[(String, i64)],
        j: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        compile_return_xml(f, v, p, b, j)
            .map_err(|e| ProblemDetails::from_code(&e.code, e.detail).with_status(422))
    }
}

fn j(raw: &str) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(raw)?)
}
fn cel_i(pairs: &[(&str, i64)]) -> BTreeMap<String, cel::Value> {
    pairs
        .iter()
        .map(|&(k, v)| (k.to_owned(), cel::Value::Int(v)))
        .collect()
}

#[test]
fn release_compile_xsd_and_ks_barrier() -> TestResult {
    let archive = prepare_release("2026.12.0", b"ru-payroll-statutory-wasm".to_vec())?;
    let manifest: Value = serde_json::from_slice(&archive.manifest)?;
    let files = manifest["files"].as_array().ok_or("manifest files")?;
    for path in std::iter::once(KS_RULES_PATH).chain(STATUTORY_SCHEMAS.iter().map(|s| s.2)) {
        let bytes = archive.files.get(path).ok_or(path)?;
        let item = files.iter().find(|f| f["path"] == path).ok_or(path)?;
        assert_eq!(item["sha256"], hex::encode(Sha256::digest(bytes)));
    }
    let (_, data) = archive.parse()?;
    let mut runner = NativeRuPackRunner;
    let ks_for = |c: &str| -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        Ok(serde_json::from_str(
            &data.catalog_attrs["payroll_statutory_ks_rules"][c]["rules"],
        )?)
    };

    let ndfl_in = j(
        r#"{"certificates":[{"full_name":"Северов Иван Петрович","inn":"519012345678","kbk_summaries":[{"kbk":"18210102010011000110","months":[{"deduction":{"currency":"RUB","minor":"420000"},"deduction_code":"126","income":{"currency":"RUB","minor":"240420000"},"income_code":"2000","month_no":"01"}],"rate_pct":13,"tax_base":{"currency":"RUB","minor":"240000000"},"tax_calculated":{"currency":"RUB","minor":"31200000"},"tax_withheld":{"currency":"RUB","minor":"31200000"}}],"person_snils":"112-233-445 95"}],"currency":"RUB","inn":"5190112233","kpp":"519001001","ledger_rows":[{"calculated":{"currency":"RUB","minor":"31200000"},"deduction":{"currency":"RUB","minor":"420000"},"ens_window":"34/01","gross_base":{"currency":"RUB","minor":"240420000"},"kbk":"18210102010011000110","net_base":{"currency":"RUB","minor":"240000000"},"person_id":"pty_01J00000000000000000000001","rate_pct":13,"withheld":{"currency":"RUB","minor":"31200000"}}],"oktmo":"47701000","quarter_prefix":"34"}"#,
    )?;
    let ndfl_ks = j(
        r#"{"collections":{"ndfl6_app1_rows":[{"deduction_minor":"420000","income_minor":"240420000","kbk_20":"18210102010011000110","person_snils":"112-233-445 95","tax_base_minor":"240000000","tax_calc_minor":"31200000","tax_withheld_minor":"31200000"}],"ndfl6_sec1_sec2_windows":[{"kbk_20":"18210102010011000110","line_020_minor":"31200000","line_021_minor":"31200000","line_022_minor":"0","line_023_minor":"0","line_024_minor":"0","line_025_minor":"0","line_026_minor":"0","line_161_minor":"31200000","line_162_minor":"0","line_163_minor":"0","line_164_minor":"0","line_165_minor":"0","line_166_minor":"0"}],"ndfl6_sec2_pages":[{"kbk_20":"18210102010011000110","line_120_minor":"240420000","line_130_minor":"420000","line_131_minor":"240000000","line_140_minor":"31200000"}]}}"#,
    )?;
    let rsv_in = j(
        r#"{"appendix3_1":{"min_share_bps":7000,"okved_code":"26.20","profile_income":{"currency":"RUB","minor":"84000000"},"rounding_mode":"HALF_UP","total_income":{"currency":"RUB","minor":"100000000"}},"currency":"RUB","inn":"7701123456","kpp":"770101001","oktmo":"45375000","section3":[{"full_name":"Сотрудников А.","is_eio_imputed":false,"months":[{"base_over_epb":{"currency":"RUB","minor":"0"},"category_code":"НР","contrib_over_epb":{"currency":"RUB","minor":"0"},"line_140_total":{"currency":"RUB","minor":"4063950"},"line_150_base_within_epb":{"currency":"RUB","minor":"4063950"},"line_170_contrib_within_epb":{"currency":"RUB","minor":"1219185"},"month_no":"11"},{"base_over_epb":{"currency":"RUB","minor":"5936050"},"category_code":"ПВ","contrib_over_epb":{"currency":"RUB","minor":"890408"},"line_140_total":{"currency":"RUB","minor":"5936050"},"line_150_base_within_epb":{"currency":"RUB","minor":"0"},"line_170_contrib_within_epb":{"currency":"RUB","minor":"0"},"month_no":"11"}],"person_snils":"112-233-445 95"}],"subsections":[{"base_over_epb":{"currency":"RUB","minor":"0"},"base_total":{"currency":"RUB","minor":"4063950"},"base_within_epb":{"currency":"RUB","minor":"4063950"},"contrib_over_epb":{"currency":"RUB","minor":"0"},"contrib_within_epb":{"currency":"RUB","minor":"1219185"},"insured_count":1,"tariff_code":"01"},{"base_over_epb":{"currency":"RUB","minor":"5936050"},"base_total":{"currency":"RUB","minor":"5936050"},"base_within_epb":{"currency":"RUB","minor":"0"},"contrib_over_epb":{"currency":"RUB","minor":"890408"},"contrib_within_epb":{"currency":"RUB","minor":"0"},"insured_count":1,"tariff_code":"32"}]}"#,
    )?;
    let rsv_ks = j(
        r#"{"cells":{"R1_SUB1":{"030_total":"10000000","061_total":"2109593"}},"collections":{"rsv_section3_rows":[{"contrib_total_minor":"1219185","line_140_minor":"4063950","month_no":"11","nr_140_minor":"4063950","person_snils":"112-233-445 95","pv_140_minor":"0"},{"contrib_total_minor":"890408","line_140_minor":"5936050","month_no":"11","nr_140_minor":"0","person_snils":"112-233-445 95","pv_140_minor":"5936050"}]}}"#,
    )?;
    let psv_in = j(
        r#"{"currency":"RUB","inn":"7701123456","kpp":"770101001","persons":[{"full_name":"Директоров ЕИО","is_eio_imputed":true,"line_070_payments":{"currency":"RUB","minor":"2709300"},"person_snils":"223-344-556 01"}]}"#,
    )?;
    let psv_ks = j(
        r#"{"cells":{"META":{"period_month":"2026-11"},"PSV":{"070_total":"2709300"}},"peers":{"1151111":{"2026-11":{"R3_TOTAL":{"140_month":"2709300"}}}}}"#,
    )?;
    let efs_in = j(
        r#"{"inn":"7701123456","kpp":"770101001","section_2":{"base_rate_den":1000,"base_rate_num":2,"base_total":{"currency":"RUB","minor":"10000000"},"disabled_base":{"currency":"RUB","minor":"0"},"rounding_mode":"HALF_UP","sfr_adj_bps":0},"sfr_reg_num":"087-101-000123","subsection_1_1":[{"event_date":"2026-01-12","event_kind":"ПРИЕМ","full_name":"Сотрудников А.","okz":"25120","person_snils":"112-233-445 95"}]}"#,
    )?;
    let efs_ks = j(r#"{"collections":{"efs1_sub1_1_rows":[{"work_regime_code":""}]}}"#)?;

    let cases = [
        (
            "1151100",
            "5.05",
            "2026",
            &ndfl_in,
            &ndfl_ks,
            cel_i(&[
                ("ndfl6_sec2_140_total", 31_200_000),
                ("ndfl6_app1_calc_total", 31_200_000),
                ("ndfl6_sec2_120_total", 240_420_000),
                ("ndfl6_sec2_130_total", 420_000),
                ("ndfl6_sec2_131_total", 240_000_000),
                ("ndfl6_020_total", 31_200_000),
                ("ndfl6_161_to_166_total", 31_200_000),
                ("ndfl6_app1_income_total", 240_420_000),
                ("ndfl6_app1_deduction_total", 420_000),
                ("ndfl6_app1_base_total", 240_000_000),
            ]),
        ),
        (
            "1151111",
            "5.08",
            "2026",
            &rsv_in,
            &rsv_ks,
            cel_i(&[
                ("rsv_sub1_061_total", 2_109_593),
                ("rsv_s3_contrib_total", 2_109_593),
                ("rsv_sub1_030_total", 10_000_000),
                ("rsv_s3_140_total", 10_000_000),
                ("rsv_s3_pv_violations", 0),
            ]),
        ),
        (
            "1151162",
            "5.01",
            "2026-11",
            &psv_in,
            &psv_ks,
            cel_i(&[
                ("psv_070_total", 2_709_300),
                ("rsv_s3_140_month", 2_709_300),
            ]),
        ),
        (
            "EFS_1",
            "2026",
            "2026",
            &efs_in,
            &efs_ks,
            cel_i(&[("efs1_abolished_code_count", 0)]),
        ),
    ];
    let mut ndfl_xml = Vec::new();
    for (code, ver, per, input, ks, cel_f) in &cases {
        let f = &data.forms[*code];
        let xml = runner.compile_return(code, ver, per, &[], &canonicalize_jcs_string(input)?)?;
        let out = run_precheck(
            &mut runner,
            code,
            &f.schema,
            data.schemas[&f.schema].as_bytes(),
            &xml,
            &ks_for(code)?,
            ks,
            &f.controls,
            cel_f,
        )?;
        assert!(out.xsd_report.valid && out.xsd_report.engine == Libxml2XsdValidator::ENGINE);
        if *code == "1151100" {
            ndfl_xml = xml;
        }
    }

    let fe = &data.forms["EFS_1"];
    let efs_xsd = data.schemas[&fe.schema].as_bytes();
    let xxe =
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE x [<!ENTITY a \"b\">]><x>&a;</x>";
    assert_eq!(
        validate_xml_offline(&fe.schema, efs_xsd, xxe)
            .expect_err("DOCTYPE")
            .code,
        "aifina.parser.doctype_forbidden"
    );
    let bad = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><Broken/>";
    assert_eq!(
        validate_xml_offline(&fe.schema, efs_xsd, bad)
            .expect_err("malformed")
            .code,
        "aifina.parser.xsd_invalid"
    );

    let mut bad_ks = ndfl_ks.clone();
    bad_ks["collections"]["ndfl6_sec1_sec2_windows"][0]["line_161_minor"] = json!("31200100");
    let f6 = &data.forms["1151100"];
    let err = run_precheck(
        &mut runner,
        "1151100",
        &f6.schema,
        data.schemas[&f6.schema].as_bytes(),
        &ndfl_xml,
        &ks_for("1151100")?,
        &bad_ks,
        &f6.controls,
        &cases[0].5,
    )
    .expect_err("KS refusal");
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.tax.ks_critical_refusal")
    );
    Ok(())
}
