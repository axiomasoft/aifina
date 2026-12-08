//! Executes the real compiled `aifina_pack_ru_wasm.wasm` component inside `aifina-wasm-host`
//! (`validate_wasm_policy` 0-float + `TaxPackHost::from_verified_source` empty-linker batch engine)
//! and verifies the signed `packs/ru/atcp/manifest.jcs.json` + `manifest.jcs.sig`.

#![forbid(unsafe_code)]

use aifina_core::{TaxId, canonicalize_jcs_bytes, scan_json_strict};
use aifina_pack_ru_connector::{
    BUNDLED_MANIFEST_JCS, BUNDLED_MANIFEST_SIG, RU_PACK_PUBLISHER_PUBKEY_HEX, bundled_archive,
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
fn signed_atcp_manifest_matches_data_and_wasm_component_passes_zero_float_policy() {
    let wasm = std::fs::read(resolve_wasm_path()).expect("compiled wasm32-wasip2 component");
    validate_wasm_policy(&wasm, 16 << 20, true).expect("0-float & zero-IO WASI 0.2 policy");
    let wasm_sha = hex::encode(Sha256::digest(&wasm));

    let raw: serde_json::Value = serde_json::from_str(BUNDLED_MANIFEST_JCS).expect("json");
    assert_eq!(
        canonicalize_jcs_bytes(&raw).expect("jcs"),
        BUNDLED_MANIFEST_JCS.as_bytes()
    );
    let pub_bytes: [u8; 32] = hex::decode(RU_PACK_PUBLISHER_PUBKEY_HEX)
        .expect("hex")
        .try_into()
        .expect("32b");
    for seed in [0x42_u8, 11, 12, 13, 0] {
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
    vk.verify_strict(BUNDLED_MANIFEST_JCS.as_bytes(), &sig)
        .expect("ed25519 verify");

    let archive = bundled_archive(Some(wasm));
    let inv = raw["files"].as_array().expect("files");
    assert_eq!(inv.len(), archive.files.len());
    for (rel, content) in &archive.files {
        if rel.ends_with(".json") {
            scan_json_strict(content).expect("strict json");
        }
        let e = inv
            .iter()
            .find(|x| x["path"].as_str() == Some(rel.as_str()))
            .expect("entry");
        assert_eq!(
            e["sha256"].as_str(),
            Some(hex::encode(Sha256::digest(content)).as_str())
        );
        assert_eq!(e["size_bytes"].as_u64(), Some(content.len() as u64));
    }
    let (m, d) = archive.parse().expect("Archive::parse must accept RU pack");
    assert_eq!(
        (
            m.pack_id.as_str(),
            m.jurisdiction.as_str(),
            m.wasm_module_sha256.as_deref()
        ),
        ("pack.ru.vat.2026", "RU", Some(wasm_sha.as_str()))
    );
    assert!(
        (d.rules.len(), d.presets.len()) == (14, 3)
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
}

#[test]
fn wasmtime_batch_host_executes_art170_transition_agent_fiscal_and_streaming() {
    let wasm = std::fs::read(resolve_wasm_path()).expect("wasm");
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
