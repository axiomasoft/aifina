//! Fast signed pack checks with the actual archive reader, rule calculator and WIT guest.
use aifina_core::TaxId;
use aifina_tax::domain::pack::{Archive, Manifest, ParentPack};
use aifina_tax_host::atcp_archive::read_pack;
use aifina_tax_host::tax_pack_host::TaxPackHost;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, error::Error, path::Path};

mod archive_policy;
mod territories;
type Result<T> = std::result::Result<T, Box<dyn Error>>;
fn archive(path: &str) -> Result<Archive> {
    let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path))?;
    let data = read_pack(&bytes)?;
    Ok(Archive {
        bytes,
        manifest: data.manifest,
        signature: data.signature,
        files: data.files,
        module: None,
    })
}

fn no_xml(_: &str, _: &str, _: &[u8]) -> std::result::Result<(), aifina_core::ProblemDetails> {
    Err(aifina_core::ProblemDetails::from_code(
        "unexpected_xml",
        "monetary fixtures only",
    ))
}

#[test]
fn federal_golden_amounts_and_overlay_composition() -> Result<()> {
    let ru = archive("../atcp/releases/2026.4.1/ru-federal-2026.atcp")?;
    let (parent, data) = ru.parse()?;
    let id = TaxId::generate();
    let digest = hex::encode(Sha256::digest(&ru.bytes));
    let ov = archive("../atcp/releases/2026.4.1/ru-reg-77-2026.atcp")?;
    let manifest: Manifest = serde_json::from_slice(&ov.manifest)?;
    assert!(manifest.populated_slots.is_subset(&parent.extension_slots));
    let effective = ov.compose(
        &manifest,
        data,
        ParentPack {
            install_id: id,
            digest,
            component_digest: parent.wasm_module_sha256,
        },
    )?;
    let rules: BTreeMap<_, _> = effective
        .rules
        .into_iter()
        .map(|r| (TaxId::generate(), r))
        .collect();
    ov.golden(&rules, &no_xml)?;
    ru.golden(&rules, &no_xml)?;
    let ae = archive("../../ae/atcp/releases/2026.1.0/ae-federal-2026.atcp")?;
    let (_, ae_data) = ae.parse()?;
    ae.golden(
        &ae_data
            .rules
            .into_iter()
            .map(|r| (TaxId::generate(), r))
            .collect(),
        &no_xml,
    )?;
    Ok(())
}

#[test]
fn signed_guest_executes_both_period_procedures() -> Result<()> {
    let ae = archive("../../ae/atcp/releases/2026.1.0/ae-federal-2026.atcp")?;
    let (manifest, _) = ae.parse()?;
    let bytes = include_bytes!("../../../../ae/ae.wasm");
    aifina_wasm_host::validate_wasm_policy(bytes, 16 << 20, true)?;
    let digest = manifest.wasm_module_sha256.ok_or("missing guest digest")?;
    let mut guest =
        TaxPackHost::from_verified_source(bytes, &digest, "org_01J00000000000000000000001", 0)?;
    let ct = r#"{"elected_sbr":true,"is_qfzp":false,"mne_group":false,"period_end":"2026-12-31","prior_period_sbr_breached":true,"resident":true,"revenue":{"currency":"AED","minor":"100000000"},"taxable_income":{"currency":"AED","minor":"50000000"}}"#;
    let delta = guest
        .run_period_procedure("AE_CT_SBR_COMPUTE", ct)
        .map_err(|e| e.to_string())?;
    assert_eq!((delta.len(), delta[0].tax_minor), (1, 1_125_000));
    let vat = r#"{"boxes":{"AE:VAT201:BOX1B:TAX":{"currency":"AED","minor":"500"},"AE:VAT201:BOX3:TAX":{"currency":"AED","minor":"500"},"AE:VAT201:BOX10:TAX":{"currency":"AED","minor":"500"}}}"#;
    let deltas = guest
        .run_period_procedure("AE_VAT201_COMPILE", vat)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        deltas.iter().map(|d| d.tax_minor).collect::<Vec<_>>(),
        [1000, 500, 500]
    );
    Ok(())
}

#[test]
fn signed_rules_match_sealed_statutory_vat_examples() -> Result<()> {
    use serde_json::{Value, json};
    let mut ru = archive("../atcp/releases/2026.4.1/ru-federal-2026.atcp")?;
    let (_, data) = ru.parse()?;
    let rules = data
        .rules
        .into_iter()
        .map(|r| (TaxId::generate(), r))
        .collect();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tools/statutory_harness/vectors/01_vat_2026_transition");
    let mut selected = Vec::new();
    for file in std::fs::read_dir(dir)? {
        let v: Value = serde_json::from_slice(&std::fs::read(file?.path())?)?;
        let command = &v["commands"][0];
        let kind = match command["op"].as_str() {
            Some("vat.sale") => "shipment",
            Some("vat.advance") => "advance",
            _ => continue,
        };
        let f = &command["facts"];
        let rate = f["rate"]["rate_num"]
            .as_i64()
            .ok_or("missing statutory VAT rate")?;
        let basis = json!({"amount":f["base"],"reporting_amount":f["base"],"exponent":2,"reporting_exponent":2});
        selected.push(json!({"basis":basis,"expected":v["expected_registers"]["tax"],"date":f["tax_point"],"doc_type":format!("vat_{kind}_{rate}")}));
    }
    assert_eq!(selected.len(), 20);
    ru.files.retain(|k, _| !k.starts_with("golden_tests/"));
    ru.files.insert(
        "golden_tests/statutory.json".into(),
        aifina_core::canonicalize_jcs_bytes(&selected)?,
    );
    ru.golden(&rules, &|_, _, _| {
        Err(aifina_core::ProblemDetails::from_code(
            "unexpected_xml",
            "numeric corpus",
        ))
    })?;
    Ok(())
}

#[path = "../../release/verification.rs"]
mod verification;

#[test]
fn release_verification_rejects_tampered_manifest_signature_and_inventory() -> Result<()> {
    use aifina_pack_ru_pack_builder::*;
    let (raw, sig) = (BUNDLED_MANIFEST_JCS.as_bytes(), BUNDLED_MANIFEST_SIG);
    let arch = bundled_archive(None);
    let ok = |m, s, a| verification::verify_release_archive(RU_PACK_PUBLISHER_PUBKEY_HEX, m, s, a);
    assert_eq!(ok(raw, sig, &arch)?.len(), 64);
    assert!(verification::verify_published_component(b"tampered").is_err());
    let (mut bm, mut bs) = (raw.to_vec(), sig.to_vec());
    (bm[0], bs[0]) = (bm[0] ^ 0x01, bs[0] ^ 0x80);
    let (mut bi, mut ex) = (bundled_archive(None), bundled_archive(None));
    let rules = bi.files.get_mut("rules/rules.json").ok_or("rules")?;
    let (orig_len, pat) = (rules.len(), b"\"rate_num\": 20");
    let pos = rules.windows(pat.len()).position(|w| w == pat).ok_or("p")?;
    rules[pos + pat.len() - 1] = b'1';
    assert_eq!(rules.len(), orig_len);
    aifina_core::scan_json_strict(rules)?;
    ex.files.insert("extra.json".into(), b"{}".to_vec());
    assert!(ok(&bm, sig, &arch).is_err() && ok(raw, &bs, &arch).is_err());
    let ie = ok(raw, sig, &bi).expect_err("inv").to_string();
    let ee = ok(raw, sig, &ex).expect_err("ex").to_string();
    assert!(ie.contains("invalid inventory entry 'rules/rules.json'"));
    assert!(ee.contains("undeclared file"));
    Ok(())
}
