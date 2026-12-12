//! Assert the signed baseline as distributed. This does not certify local tax concessions.
use super::*;
use aifina_tax::application::activation::check_overlay;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const ACTIVE: [&str; 15] = [
    "02", "16", "23", "24", "47", "50", "52", "54", "59", "61", "63", "66", "74", "77", "78",
];
const SLOT: &str = "ru.osno.profit.25.rb";
fn content(a: &Archive, key: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&a.files[key])?)
}
fn keys(v: &Value) -> Result<String> {
    let keys: BTreeSet<_> = v
        .as_object()
        .ok_or("not an object")?
        .keys()
        .map(String::as_str)
        .collect();
    Ok(keys.into_iter().collect::<Vec<_>>().join(" "))
}
fn check_registry(a: &Archive) -> Result<()> {
    let reg = content(a, "catalogs/coverage_registry.json")?;
    assert_eq!(reg.as_object().ok_or("registry")?.len(), 94);
    for i in (1..=79).chain([83, 86, 87, 89, 90, 91, 92, 93, 94, 95]) {
        let code = format!("{i:02}");
        let status = if ACTIVE.contains(&code.as_str()) {
            "VerifiedRateActive"
        } else {
            "UnverifiedNoPackCoverage"
        };
        assert_eq!(reg[&code], status, "{code}");
    }
    for (alias, status) in [
        ("RU", "VerifiedRateActive"),
        ("RU-KDA", "ConditionalExemption"),
        ("RU-MOW", "VerifiedNotIntroduced"),
        ("RU-PRI", "UnverifiedNoPackCoverage"),
        ("RU-SPE", "VerifiedRateActive"),
    ] {
        assert_eq!(reg[alias], status);
    }
    Ok(())
}

#[test]
fn signed_territory_slots_coverage_and_golden_amounts() -> Result<()> {
    let federal = archive("../atcp/releases/2026.4.1/ru-federal-2026.atcp")?;
    let digest = hex::encode(Sha256::digest(&federal.bytes));
    for code in ACTIVE {
        let overlay = archive(&format!(
            "../atcp/releases/2026.4.1/ru-reg-{code}-2026.atcp"
        ))?;
        let m: Manifest = serde_json::from_slice(&overlay.manifest)?;
        assert_eq!(m.pack_id, format!("ru-reg-{code}-2026"));
        assert_eq!(m.pack_kind, "regional_overlay");
        assert_eq!(m.target_region_code.as_deref(), Some(code));
        assert_eq!(m.parent_base_pack_id.as_deref(), Some("ru-federal-2026"));
        assert_eq!(
            m.parent_base_version_range.as_deref(),
            Some(">=2026.4.1 <2027.0.0")
        );
        assert_eq!(m.populated_slots, BTreeSet::from([SLOT.to_owned()]));
        assert_eq!(
            content(&overlay, "catalogs/coverage_registry.json")?,
            json!({(code):"VerifiedRateActive"})
        );
        let (base, data) = federal.parse()?;
        let range = ">=2026.4.1, <2027.0.0".parse()?;
        check_overlay(
            &base.version,
            &range,
            &base.extension_slots,
            &m.populated_slots,
        )?;
        let effective = overlay.compose(
            &m,
            data,
            ParentPack {
                install_id: TaxId::generate(),
                digest: digest.to_owned(),
                component_digest: base.wasm_module_sha256,
            },
        )?;
        let rules: BTreeMap<_, _> = effective
            .rules
            .into_iter()
            .map(|r| (TaxId::generate(), r))
            .collect();
        let regional = rules
            .values()
            .filter(|r| r.rule_code == SLOT)
            .collect::<Vec<_>>();
        let [rule] = regional.as_slice() else {
            return Err("ambiguous regional rule".into());
        };
        assert_eq!(rule.valid_from.to_string(), "2025-01-01");
        assert_eq!(rule.valid_to, None);
        assert_eq!((rule.rate_num, rule.rate_den), (17, 100));
        assert_eq!(
            rule.rounding_mode,
            aifina_core::RoundingMode::WholeUnitHalfUp
        );
        assert_eq!(rule.legal_source_ref, "176-FZ:NK_RF:art284:p1:rb");
        assert_eq!(
            rule.condition_cel,
            "doc_type == 'osno_profit_25_rb' && base_minor > 0"
        );
        assert_eq!(serde_json::to_value(rule.entry_kind)?, "TREASURY_LIABILITY");
        overlay.golden(&rules, &no_xml)?;
        let mut probes = Vec::new();
        for (date, kind, amount) in [
            ("2024-12-31", "osno_profit_25_rb", "0"),
            ("2025-01-01", "osno_profit_25_rb", "170000"),
            ("2026-12-31", "other", "0"),
        ] {
            probes.push(json!({"date":date,"doc_type":kind,"basis":{"amount":{"minor":"1000000","currency":"RUB"},"reporting_amount":{"minor":"1000000","currency":"RUB"},"exponent":2,"reporting_exponent":2},"expected":{"minor":amount,"currency":"RUB"}}));
        }
        let mut probe = overlay;
        probe.files.insert(
            "golden_tests/boundaries.json".into(),
            aifina_core::canonicalize_jcs_bytes(&probes)?,
        );
        probe.golden(&rules, &no_xml)?;
    }
    Ok(())
}

#[test]
fn federal_editions_preserve_examples_and_catalogs() -> Result<()> {
    for version in ["2026.4.1", "2026.8.0", "2026.12.1"] {
        let a = archive(&format!("../atcp/releases/{version}/ru-federal-2026.atcp"))?;
        let (m, data) = a.parse()?;
        assert_eq!(m.version.to_string(), version);
        assert_eq!(m.extension_slots, BTreeSet::from([SLOT.to_owned()]));
        check_registry(&a)?;
        for (key, n) in [
            ("golden_tests/vat_amounts.json", 336),
            ("golden_tests/vat_2026.json", 3),
        ] {
            assert_eq!(content(&a, key)?.as_array().ok_or("examples")?.len(), n);
        }
        a.golden(
            &data
                .rules
                .into_iter()
                .map(|r| (TaxId::generate(), r))
                .collect(),
            &no_xml,
        )?;
        let attr = content(&a, "catalogs/catalog_attributes.json")?;
        assert_eq!(
            keys(&attr)?,
            "ausn ausn_sfr_year corp_property okved_4176r osno psn psn_cross_cap tourist tourist_year_cap usn usn_vat_mode usn_year"
        );
        assert_eq!(
            attr["okved_4176r"]["classes"]["exclusions"],
            "64.92.6 65.11 65.30 92.1"
        );
        let coa = content(&a, "catalogs/coa_rsbu_94n.json")?;
        let rows = coa["accounts"].as_array().ok_or("accounts")?;
        let codes = rows
            .iter()
            .map(|r| r["code"].as_str().ok_or("code"))
            .collect::<std::result::Result<BTreeSet<_>, _>>()?;
        assert_eq!((codes.len(), rows.len()), (160, 160));
        for r in rows {
            if let Some(parent) = r["parentCode"].as_str() {
                assert!(codes.contains(parent));
            }
        }
        let vat = content(&a, "catalogs/vat_kvo_and_kkt1199.json")?;
        assert_eq!(
            keys(&vat["kvo"])?,
            "01 02 06 16 17 18 19 20 21 22 26 41 42 43 44 45 52 53 54 55 58 59 60 61"
        );
        let district = content(&a, "catalogs/federal_rk_sn_districts.json")?;
        assert_eq!(keys(&district)?, "51");
        assert_eq!(district["51"]["coefficient_bps"], 14000);
        assert_eq!(district["51"]["max_seniority_supplement_bps"], 8000);
        check_payroll(&a)?;
        if version == "2026.12.1" {
            let fx = content(&a, "catalogs/fx_recognition.json")?;
            assert_eq!(fx["monetary_tax_difference"], "ON_SETTLEMENT");
            assert_eq!(fx["advance_revaluation"], false);
        } else {
            assert!(!a.files.contains_key("catalogs/fx_recognition.json"));
        }
    }
    Ok(())
}

fn check_payroll(a: &Archive) -> Result<()> {
    let payroll = content(a, "catalogs/payroll_catalog.json")?;
    assert_eq!(
        keys(&payroll["kbk"])?,
        "MAIN_STEP1_13PCT MAIN_STEP2_15PCT MAIN_STEP3_18PCT MAIN_STEP4_20PCT MAIN_STEP5_22PCT RKSN_2006_STEP1_13PCT RKSN_2006_STEP2_15PCT"
    );
    let mut kbks = BTreeSet::new();
    for value in payroll["kbk"].as_object().ok_or("kbk")?.values() {
        let code = value.as_str().ok_or("kbk code")?;
        assert!(code.len() == 20 && code.bytes().all(|b| b.is_ascii_digit()) && kbks.insert(code));
    }
    for (name, n, d) in [
        ("general", 30, 100),
        ("general_above_limit", 151, 1000),
        ("it", 15, 100),
        ("it_above_limit", 76, 1000),
        ("eligible_sme_above_monthly_slice", 15, 100),
    ] {
        assert_eq!(
            payroll["contribution_rates"][name],
            json!({"rate_num":n,"rate_den":d,"rounding_mode":"HALF_UP"})
        );
    }
    let pit = content(a, "catalogs/pit_schedules.json")?;
    for (name, steps) in [
        (
            "main",
            &[
                ("0", 13),
                ("240000000", 15),
                ("500000000", 18),
                ("2000000000", 20),
                ("5000000000", 22),
            ][..],
        ),
        ("northern", &[("0", 13), ("500000000", 15)][..]),
    ] {
        let rows = pit[name].as_array().ok_or("schedule")?;
        assert_eq!(rows.len(), steps.len());
        for (row, (lower, n)) in rows.iter().zip(steps) {
            assert_eq!(
                *row,
                json!({"lower_bound":{"minor":lower,"currency":"RUB"},"rate_num":n,"rate_den":100,"rounding_mode":"WHOLE_UNIT_HALF_UP"})
            );
        }
    }
    Ok(())
}
