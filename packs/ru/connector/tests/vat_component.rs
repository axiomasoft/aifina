//! Executes the real compiled `aifina_pack_ru_wasm.wasm` component inside `aifina-wasm-host`
//! (`validate_wasm_policy` 0-float + `TaxPackHost::from_verified_source` empty-linker batch engine)
//! and verifies the signed `packs/ru/atcp/manifest.jcs.json` + `manifest.jcs.sig`.

#![forbid(unsafe_code)]

#[path = "../release/verification.rs"]
mod verification;

use aifina_core::{BusinessDate, CurrencyCode, Money, TaxId, canonicalize_jcs_bytes};
use aifina_pack_ru_connector::{
    BUNDLED_MANIFEST_JCS, BUNDLED_MANIFEST_SIG, RU_PACK_PUBLISHER_PUBKEY_HEX, bundled_archive,
    release_candidate::prepare_release,
};
use aifina_tax::domain::pack::Coverage;
use aifina_wasm_host::tax_pack_host::{TagAggregate, TaxPackHost};
use aifina_wasm_host::validate_wasm_policy;
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

const ORG: &str = "org_01J00000000000000000000001";

fn resolve_wasm_path() -> PathBuf {
    if let Ok(p) = std::env::var("AIFINA_RU_VAT_COMPONENT")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    if let Ok(target) = std::env::var("CARGO_TARGET_DIR") {
        return PathBuf::from(target).join("wasm32-wasip2/release/aifina_pack_ru_wasm.wasm");
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/aifina-rs/target/wasm32-wasip2/release/aifina_pack_ru_wasm.wasm")
}

#[test]
fn published_manifest_authenticates_the_data_inventory() {
    let digest =
        verification::verified_component_digest().expect("signed RU manifest and file inventory");
    let pub_bytes: [u8; 32] = hex::decode(RU_PACK_PUBLISHER_PUBKEY_HEX)
        .expect("hex")
        .try_into()
        .expect("32b");
    for seed in [0x42_u8, 11, 12, 13, 21, 22, 23, 24, 25, 0] {
        assert_ne!(
            pub_bytes,
            SigningKey::from_bytes(&[seed; 32])
                .verifying_key()
                .to_bytes(),
            "pack must not use repo test fixture key"
        );
    }
    let vk = VerifyingKey::from_bytes(&pub_bytes).expect("vk");
    let sig = Signature::from_slice(BUNDLED_MANIFEST_SIG).expect("sig");
    let mut altered = BUNDLED_MANIFEST_JCS.as_bytes().to_vec();
    altered.push(b' ');
    assert!(vk.verify_strict(&altered, &sig).is_err());
    let manifest: aifina_tax::domain::pack::Manifest =
        serde_json::from_slice(&bundled_archive(None).manifest).expect("published pack identity");
    assert_eq!(manifest.version.to_string(), "2026.9.0");
    assert_eq!(
        manifest.wasm_module_sha256.as_deref(),
        Some(digest.as_str())
    );
}

#[test]
fn candidate_rules_pass_the_live_schema_and_golden_vectors() {
    let wasm = std::fs::read(resolve_wasm_path()).expect("locally built component");
    verification::verify_published_component(&wasm).expect("signed RU component and archive");
    let digest = hex::encode(Sha256::digest(&wasm));
    let archive =
        prepare_release("2026.9.1-test.1", wasm).expect("classified RU release candidate");
    assert!(
        archive.signature.is_empty(),
        "the previous signature must not be used for a new release"
    );
    let (m, d) = archive
        .parse()
        .expect("Archive::parse must accept the RU candidate");
    assert_eq!(
        (
            m.pack_id.as_str(),
            m.jurisdiction.as_str(),
            m.wasm_module_sha256.as_deref()
        ),
        ("pack.ru.vat.2026", "RU", Some(digest.as_str()))
    );
    assert!(
        d.presets.iter().any(|p| p.code == "ru_osno_vat_22")
            && d.presets.iter().any(|p| p.code == "ru_usn_vat_7_2027")
            && d.catalog_attrs.contains_key("usn_year")
            && d.forms.contains_key("KND1151001")
            && d.rules
                .iter()
                .any(|r| r.rule_code == "ru.vat.22.rate_topup")
    );
    assert!(matches!(
        d.coverage.get("RU"),
        Some(Coverage::VerifiedRateActive)
    ));
    let rmap: BTreeMap<TaxId, _> = d
        .rules
        .iter()
        .cloned()
        .map(|r| (TaxId::generate(), r))
        .collect();
    archive
        .golden(&rmap, &|_, _, _| Ok(()))
        .expect("Archive::golden");
    let (date, rub) = (
        BusinessDate::parse("2026-06-15").expect("d"),
        CurrencyCode::parse("RUB").expect("c"),
    );
    let active: BTreeMap<_, _> = rmap
        .into_iter()
        .filter(|(_, r)| r.valid_from <= date && r.valid_to.is_none_or(|t| date < t))
        .collect();
    for (b, want) in [(300_000_i64, 10_000_i64), (-300_000, -10_000)] {
        let amt = Money::new(b, rub).expect("m");
        let basis = aifina_tax::domain::quote::Basis {
            amount: amt,
            reporting_amount: amt,
            exponent: 2,
            reporting_exponent: 2,
        };
        let facts = BTreeMap::from([
            ("base_minor".into(), b.into()),
            ("currency".into(), "RUB".into()),
            ("doc_type".into(), "tourist_stay_zero_rate".into()),
        ]);
        let q =
            aifina_tax::domain::quote::quote(basis, date, &active, &facts, || || false).expect("q");
        assert_eq!((q.legs.len(), q.legs[0].tax.minor), (1, want));
    }
}

#[test]
fn published_release_rejects_an_unrelated_component() {
    let empty_component = b"\0asm\x0d\0\x01\0";
    let error = verification::verify_published_component(empty_component)
        .expect_err("the published manifest requires its exact component");
    assert!(
        error
            .to_string()
            .contains("published component digest mismatch"),
        "{error}"
    );
}

#[test]
fn wasmtime_batch_host_executes_art170_transition_agent_fiscal_and_streaming() {
    let wasm = std::fs::read(resolve_wasm_path()).expect("wasm");
    validate_wasm_policy(&wasm, 16 << 20, true).expect("0-float & zero-IO WASI 0.2 policy");
    let sha = hex::encode(Sha256::digest(&wasm));
    let mut host = TaxPackHost::from_verified_source(&wasm, &sha, ORG, 1_770_000_000_000)
        .expect("empty-linker batch engine");

    let art170 = |items: &str| {
        format!(
            r#"{{"account19_items":[{items}],"barrier_ppm":50000,"coa_profile":{{"cost_adjustment_default":"26","vat_input_os":"19.01","vat_input_overhead":"19.04","vat_payable":"68.02"}},"deduction_mode":"PROPORTIONAL_CREDIT","period":"2026-Q2","policy":{{"apply_5pct_rule":true,"os_monthly_proportion":true,"overhead_expense_split_by_shipment":false}},"ppm_scale":1000000,"quarterly_expenses_ex_vat":{{"direct_exempt_minor":"80000000","direct_taxable_minor":"920000000","general_overhead_minor":"0"}},"quarterly_shipments_ex_vat":{{"exempt_art149_minor":"400000000","monthly_breakdown":[],"taxable_rf_and_art148_minor":"1600000000"}},"rounding_mode":"HALF_UP","share_nano_scale":1000000000}}"#
        )
    };
    let single = art170(
        r#"{"entry_id":"doc_01J00000000000000000000010","is_os_nma":false,"month_in_quarter":3,"pool":"SHARED_OVERHEAD","target_cost_account":"26","vat_minor":"6600000"}"#,
    );
    let ds = host
        .run_period_procedure("ru.vat.art170_5pct", &single)
        .expect("art170");
    assert_eq!(
        (ds.len(), ds[0].tax_minor, ds[1].tax_minor),
        (2, 5_280_000, 1_320_000)
    );
    assert!(host.remaining_fuel().expect("fuel") > 40_000_000);

    let trans = r#"{"coa_profile":{"vat_advance_received":"76.АВ","vat_payable":"68.02"},"kvo_advance_deduction":"22","kvo_shipment":"01","new_calc_rate_den":122,"new_calc_rate_num":22,"open_advance_vat_minor":"2000000","orig_advance_sf_date":"2025-12-15","orig_advance_sf_no":"A-2025-15","rounding_mode":"HALF_UP","scenario":"ADVANCE_FIXED_PRICE_NO_TOPUP","shipment_gross_minor":"12000000"}"#;
    let td = host
        .run_period_procedure("RU_VAT_TRANSITION", trans)
        .expect("transition");
    assert_eq!(
        (td.len(), td[0].tax_minor, td[0].base_minor, td[1].tax_minor),
        (2, 2_163_934, 9_836_066, 2_000_000)
    );

    let boxes = vec![TagAggregate {
        tag_code: "RU:VAT:S3:L010:TAX".into(),
        total_minor: 2_200_000,
    }];
    let knd_batch = r#"{"boxes":{"RU:VAT:S3:L010:TAX":{"currency":"RUB","minor":"2200000"}},"cells":{"S3":{"L010":{"currency":"RUB","minor":"2200000"}}},"history":[],"rows":[]}"#;
    let knd_deltas = host
        .run_period_procedure("ru.vat.knd1151001_rollup", knd_batch)
        .expect("knd1151001_rollup");
    assert!(knd_deltas.is_empty());
    let compact = host
        .compile_return("KND1151001", "5.12", "2026-Q1", &boxes, "[1,2,3]")
        .expect("c");
    let mut streamed = Vec::new();
    host.stream_return(
        "KND1151001",
        "5.12",
        "2026-Q1",
        "{}",
        &boxes,
        [("S8", "[1]"), ("S9", "[2,3]")],
        |ch| {
            streamed.extend_from_slice(ch);
            Ok(())
        },
    )
    .expect("stream");
    assert_eq!(streamed, compact.payload_bytes);

    let items: Vec<String> = (0..500).map(|i| format!(r#"{{"entry_id":"doc_01J000000000000000000{i:05}","is_os_nma":false,"month_in_quarter":3,"pool":"SHARED_OVERHEAD","target_cost_account":"26","vat_minor":"10000"}}"#)).collect();
    let bd = host
        .run_period_procedure("ru.vat.art170_5pct", &art170(&items.join(",")))
        .expect("500");
    assert_eq!((bd[0].tax_minor, bd[1].tax_minor), (4_000_000, 1_000_000));

    let no_def = single.replace(r#""cost_adjustment_default":"26","#, "");
    assert!(
        host.run_period_procedure("ru.vat.art170_5pct", &no_def)
            .is_err()
    );
    let grp = r#"{"account19_items":[{"entry_id":"doc_01J00000000000000000000011","is_os_nma":true,"month_in_quarter":3,"pool":"SHARED_OVERHEAD","target_cost_account":"08.04","vat_minor":"1000000"},{"entry_id":"doc_01J00000000000000000000012","is_os_nma":false,"month_in_quarter":3,"pool":"SHARED_OVERHEAD","target_cost_account":"26","vat_minor":"500000"}],"barrier_ppm":50000,"coa_profile":{"cost_adjustment_default":"26","vat_input_os":"19.01","vat_input_overhead":"19.04","vat_payable":"68.02"},"deduction_mode":"PROPORTIONAL_CREDIT","period":"2026-Q2","policy":{"apply_5pct_rule":true,"os_monthly_proportion":false,"overhead_expense_split_by_shipment":false},"ppm_scale":1000000,"quarterly_expenses_ex_vat":{"direct_exempt_minor":"10","direct_taxable_minor":"90","general_overhead_minor":"100"},"quarterly_shipments_ex_vat":{"exempt_art149_minor":"200","monthly_breakdown":[],"taxable_rf_and_art148_minor":"800"},"rounding_mode":"HALF_UP","share_nano_scale":1000000000}"#;
    let gd = host
        .run_period_procedure("ru.vat.art170_5pct", grp)
        .expect("grouped");
    assert_eq!(
        (
            gd.len(),
            gd[2].gl_account_code.as_deref(),
            gd[3].gl_account_code.as_deref()
        ),
        (4, Some("08.04"), Some("26"))
    );
    assert!(
        gd[2].metadata_json.contains(r#""credit_account":"19.01""#)
            && gd[2]
                .metadata_json
                .contains(r#""allocated_ohr_exempt_minor":"10""#)
    );
    assert!(gd[3].metadata_json.contains(r#""credit_account":"19.04""#));
}

#[test]
fn usn_component_matches_native_deltas_for_each_batch_entrypoint() {
    use serde_json::json;
    let wasm = std::fs::read(resolve_wasm_path()).expect("wasm");
    let sha = hex::encode(Sha256::digest(&wasm));
    let mut host =
        TaxPackHost::from_verified_source(&wasm, &sha, ORG, 1_770_000_000_000).expect("WIT host");
    let archive = bundled_archive(None);
    let (_, parsed) = archive.parse().expect("pack inventory and CEL");
    let amount = |minor: &str| json!({"minor":minor,"currency":"RUB"});
    let lot = json!({"category":"GOODS_RESALE","root_cost_lot_id":"tax_01J00000000000000000000001",
        "event_date":"2026-10-22","is_received_in_stock":true,"qty_rec_micro":"10",
        "sold_qty_cum_micro":"8","written_off_qty_micro":"0","cost_net":amount("10000000"),
        "input_vat":amount("2200000"),"paid_cum":amount("6100000"),"recognized_net":amount("0"),
        "recognized_vat":amount("0"),"vat_kudir_mode":"SEPARATE_KUDIR_LINE","cut_to_full_credit":false});
    for (code, mut batch, expected) in [
        (
            "RU_USN_THRESHOLD_EVAL",
            json!({"event_date":"2026-10-22","operation":"ASSESS",
            "current_vat_mode":"USN_VAT_5","chosen_vat_mode":"USN_VAT_5","headcount":1,
            "ytd_before_receipt":amount("2000000001"),"cash_receipt":amount("10500000"),
            "residual_assets":amount("0")}),
            vec![(10_000_000, 500_000)],
        ),
        (
            "RU_USN_TAX_AND_IP_CALC",
            json!({"tax_year":2026,"period":"Q1","basis":"INCOME",
            "ytd_income":amount("10000"),"ytd_expense":amount("0"),"prior_advances":amount("0"),
            "employee_contributions_paid":amount("0"),"additional_carry_in":amount("0"),
            "individual_entrepreneur":false,"has_employees":false}),
            vec![(0, 600)],
        ),
        (
            "RU_USN_KUDIR_LATTICE",
            json!({"rows":[lot]}),
            vec![(5_000_000, 0), (1_100_000, 0)],
        ),
        (
            "ru.kudir.evaluate_lattice",
            json!({"rows":[lot]}),
            vec![(5_000_000, 0), (1_100_000, 0)],
        ),
        (
            "RU_OSNO_PROFIT_25",
            json!({"reporting_date":"2026-12-31","coa_profile":parsed.accounts,
            "ytd_tax_base_before_adjustments":amount("1000000000"),
            "loss_pool_fifo":[{"loss_id":"l25","origin_year":2025,"remaining":amount("800000000")}]}),
            vec![
                (500_000_000, 40_000_000),
                (500_000_000, 85_000_000),
                (500_000_000, 75_000_000),
            ],
        ),
        (
            "RU_TOURIST_TAX",
            json!({"territory_code":"RU-SPE","coa_profile":parsed.accounts,
            "coverage_registry":parsed.coverage,"tax_year":2026,"rate_num":0,"stay_days":3,
            "stay_net_ex_vat":amount("900000")}),
            vec![(900_000, 30_000)],
        ),
    ] {
        batch["catalog_attrs"] = json!(parsed.catalog_attrs);
        let wire = String::from_utf8(canonicalize_jcs_bytes(&batch).expect("canonical input"))
            .expect("UTF-8");
        let native = aifina_pack_ru_wasm::dispatch_procedure(code, &wire).expect("native");
        let guest = host
            .run_period_procedure(code, &wire)
            .expect("real WASI component");
        assert_eq!(
            guest
                .iter()
                .map(|d| (d.base_minor, d.tax_minor))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(native.len(), guest.len());
        for (n, g) in native.iter().zip(guest) {
            assert_eq!(
                (
                    &n.entry_kind,
                    n.sign,
                    &n.tags,
                    &n.gl_account_code,
                    &n.metadata_json
                ),
                (
                    &g.entry_kind,
                    g.sign,
                    &g.tags,
                    &g.gl_account_code,
                    &g.metadata_json
                )
            );
            let metadata: serde_json::Value =
                serde_json::from_str(&g.metadata_json).expect("metadata");
            assert_eq!(
                canonicalize_jcs_bytes(&metadata).expect("JCS"),
                g.metadata_json.as_bytes()
            );
        }
    }
}

#[test]
fn dated_onboarding_presets_run_with_confirmed_income_windows() {
    use aifina_tax::domain::cel::Predicate;
    let (_, pack) = bundled_archive(None).parse().expect("parsed pack");
    for (preset, year, prior, current, expected) in [
        ("ru_usn_vat_5", 2026, None, None, false),
        ("ru_usn_vat_5", 2026, None, Some(2_000_000_000_i64), false),
        ("ru_usn_vat_5", 2026, None, Some(2_400_000_000), true),
        (
            "ru_usn_vat_general",
            2026,
            Some(2_400_000_000_i64),
            None,
            true,
        ),
        ("ru_usn_vat_7_2027", 2027, Some(28_000_000_000), None, true),
        ("ru_usn_vat_5_2027", 2027, Some(28_000_000_000), None, false),
        ("ru_usn_vat_5", 2027, None, Some(2_400_000_000), false),
    ] {
        let p = pack
            .presets
            .iter()
            .find(|p| p.code == preset)
            .expect("preset");
        let facts = BTreeMap::from([
            ("tax_year".into(), i64::from(year).into()),
            ("has_current".into(), current.is_some().into()),
            ("has_prior".into(), prior.is_some().into()),
            ("current_income_minor".into(), current.unwrap_or(0).into()),
            ("prior_income_minor".into(), prior.unwrap_or(0).into()),
        ]);
        let rule = Predicate::compile(&p.eligibility).expect("signed CEL program");
        assert_eq!(
            rule.evaluate(&facts, Default::default(), p.exponent, || || false)
                .expect("eligibility"),
            expected
        );
    }
}
