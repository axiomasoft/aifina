//! Executes the real compiled `aifina_pack_ru_wasm.wasm` component inside `aifina-wasm-host`
//! (`validate_wasm_policy` 0-float + `TaxPackHost::from_verified_source` empty-linker batch engine)
//! and verifies the signed `packs/ru/atcp/manifest.jcs.json` + `manifest.jcs.sig`.

#![forbid(unsafe_code)]

use aifina_pack_ru_connector::{
    BUNDLED_COA_PROFILE_JSON, BUNDLED_MANIFEST_JCS, BUNDLED_MANIFEST_SIG,
    BUNDLED_VAT_CATALOGS_JSON, BUNDLED_VAT_RULES_JSON,
};
use aifina_wasm_host::tax_pack_host::{TagAggregate, TaxPackHost};
use aifina_wasm_host::validate_wasm_policy;
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

const ORG: &str = "org_01J00000000000000000000001";
const PUBLISHER_PUBKEY_HEX: &str =
    "2152f8d19b791d24453242e15f2eab6cb7cffa7b6a5ed30097960e069881db12";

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
    let wasm_path = resolve_wasm_path();
    let wasm = std::fs::read(&wasm_path).expect("compiled wasm32-wasip2 component must exist");
    validate_wasm_policy(&wasm, 16 << 20, true)
        .expect("aifina_pack_ru_wasm.wasm must pass 0-float and zero-IO WASI 0.2 policy");

    let wasm_sha = hex::encode(Sha256::digest(&wasm));

    // Verify Ed25519 signature over canonical JCS manifest
    let pub_bytes: [u8; 32] = hex::decode(PUBLISHER_PUBKEY_HEX)
        .expect("hex pubkey")
        .try_into()
        .expect("32 bytes");
    let vk = VerifyingKey::from_bytes(&pub_bytes).expect("valid verifying key");
    let sig = Signature::from_slice(BUNDLED_MANIFEST_SIG).expect("64-byte Ed25519 sig");
    vk.verify_strict(BUNDLED_MANIFEST_JCS.as_bytes(), &sig)
        .expect("manifest.jcs.sig must verify against manifest.jcs.json");

    // Verify manifest parses cleanly as P4.1 aifina_tax::domain::pack::Manifest and binds wasm digest
    let manifest: aifina_tax::domain::pack::Manifest =
        serde_json::from_str(BUNDLED_MANIFEST_JCS).expect("P4.1 manifest format");
    assert_eq!(manifest.pack_id, "pack.ru.vat.2026");
    assert_eq!(manifest.jurisdiction, "RU");
    assert_eq!(
        manifest.wasm_module_sha256.as_deref(),
        Some(wasm_sha.as_str())
    );

    // Verify all 3 signed data files match manifest inventory hashes
    let raw: serde_json::Value = serde_json::from_str(BUNDLED_MANIFEST_JCS).expect("json");
    let inv = raw["files"].as_array().expect("files array");
    assert_eq!(inv.len(), 3);
    for (rel, content) in [
        (
            "catalogs/vat_kvo_and_kkt1199.json",
            BUNDLED_VAT_CATALOGS_JSON,
        ),
        ("coa_profile.json", BUNDLED_COA_PROFILE_JSON),
        ("rules/vat_2026_rules.json", BUNDLED_VAT_RULES_JSON),
    ] {
        let entry = inv
            .iter()
            .find(|e| e["path"].as_str() == Some(rel))
            .expect("inventory entry present");
        assert_eq!(
            entry["sha256"].as_str(),
            Some(hex::encode(Sha256::digest(content.as_bytes())).as_str())
        );
        assert_eq!(entry["size_bytes"].as_u64(), Some(content.len() as u64));
    }
}

#[test]
fn wasmtime_batch_host_executes_art170_transition_agent_fiscal_and_streaming() {
    let wasm = std::fs::read(resolve_wasm_path()).expect("compiled wasm component");
    let sha = hex::encode(Sha256::digest(&wasm));
    let mut host = TaxPackHost::from_verified_source(&wasm, &sha, ORG, 1_770_000_000_000)
        .expect("component instantiates on empty-linker batch engine");

    // 1. E2E-08 Art. 170 80,000 ppm over real Wasmtime
    let art170_jcs = r#"{"account19_items":[{"entry_id":"doc_01J00000000000000000000010","is_os_nma":false,"month_in_quarter":3,"pool":"SHARED_OVERHEAD","target_cost_account":"26","vat_minor":"6600000"}],"barrier_ppm":50000,"coa_profile":{"cost_adjustment_default":"26","vat_input_os":"19.01","vat_input_overhead":"19.04","vat_payable":"68.02"},"deduction_mode":"PROPORTIONAL_CREDIT","period":"2026-Q2","policy":{"apply_5pct_rule":true,"os_monthly_proportion":true,"overhead_expense_split_by_shipment":false},"ppm_scale":1000000,"quarterly_expenses_ex_vat":{"direct_exempt_minor":"80000000","direct_taxable_minor":"920000000","general_overhead_minor":"0"},"quarterly_shipments_ex_vat":{"exempt_art149_minor":"400000000","monthly_breakdown":[],"taxable_rf_and_art148_minor":"1600000000"},"rounding_mode":"HALF_UP","share_nano_scale":1000000000}"#;
    let deltas = host
        .run_period_procedure("ru.vat.art170_5pct", art170_jcs)
        .expect("art170 executes in Wasmtime");
    assert_eq!(deltas.len(), 2);
    assert_eq!(deltas[0].tax_minor, 5_280_000);
    assert_eq!(deltas[1].tax_minor, 1_320_000);
    assert!(host.remaining_fuel().expect("fuel") > 40_000_000);

    // 2. Transition Case 2 (fixed price no topup) over real Wasmtime
    let trans_jcs = r#"{"coa_profile":{"vat_advance_received":"76.АВ","vat_payable":"68.02"},"kvo_advance_deduction":"22","kvo_shipment":"01","new_calc_rate_den":122,"new_calc_rate_num":22,"open_advance_vat_minor":"2000000","orig_advance_sf_date":"2025-12-15","orig_advance_sf_no":"A-2025-15","rounding_mode":"HALF_UP","scenario":"ADVANCE_FIXED_PRICE_NO_TOPUP","shipment_gross_minor":"12000000"}"#;
    let t_deltas = host
        .run_period_procedure("RU_VAT_TRANSITION", trans_jcs)
        .expect("transition executes in Wasmtime");
    assert_eq!(t_deltas.len(), 2);
    assert_eq!(t_deltas[0].tax_minor, 2_163_934);
    assert_eq!(t_deltas[0].base_minor, 9_836_066);
    assert_eq!(t_deltas[1].tax_minor, 2_000_000);

    // 3. Compact vs streaming return parity in Wasmtime
    let boxes = vec![TagAggregate {
        tag_code: "RU:VAT:S3:L010:TAX".into(),
        total_minor: 2_200_000,
    }];
    let compact = host
        .compile_return("KND1151001", "5.12", "2026-Q1", &boxes, "[1,2,3]")
        .expect("compile_return succeeds");
    let mut streamed = Vec::new();
    host.stream_return(
        "KND1151001",
        "5.12",
        "2026-Q1",
        "{}",
        &boxes,
        [("S8", "[1]"), ("S9", "[2,3]")],
        |chunk| {
            streamed.extend_from_slice(chunk);
            Ok(())
        },
    )
    .expect("stream_return succeeds");
    assert_eq!(streamed, compact.payload_bytes);

    // 4. Single-call batch with 500 items stays well within fuel & 64 MiB memory cap
    let items: Vec<String> = (0..500)
        .map(|i| {
            format!(
                r#"{{"entry_id":"doc_01J000000000000000000{:05}","is_os_nma":false,"month_in_quarter":3,"pool":"SHARED_OVERHEAD","target_cost_account":"26","vat_minor":"10000"}}"#,
                i
            )
        })
        .collect();
    let batch_500 = format!(
        r#"{{"account19_items":[{}],"barrier_ppm":50000,"coa_profile":{{"cost_adjustment_default":"26","vat_input_os":"19.01","vat_input_overhead":"19.04","vat_payable":"68.02"}},"deduction_mode":"PROPORTIONAL_CREDIT","period":"2026-Q2","policy":{{"apply_5pct_rule":true,"os_monthly_proportion":true,"overhead_expense_split_by_shipment":false}},"ppm_scale":1000000,"quarterly_expenses_ex_vat":{{"direct_exempt_minor":"80000000","direct_taxable_minor":"920000000","general_overhead_minor":"0"}},"quarterly_shipments_ex_vat":{{"exempt_art149_minor":"400000000","monthly_breakdown":[],"taxable_rf_and_art148_minor":"1600000000"}},"rounding_mode":"HALF_UP","share_nano_scale":1000000000}}"#,
        items.join(",")
    );
    let b_deltas = host
        .run_period_procedure("ru.vat.art170_5pct", &batch_500)
        .expect("500-item batch executes in one Wasmtime call");
    assert_eq!(b_deltas[0].tax_minor, 4_000_000);
    assert_eq!(b_deltas[1].tax_minor, 1_000_000);
}
