//! Signed close control inventories and deterministic golden findings.
#![forbid(unsafe_code)]
#[path = "support/month_close_controls.rs"]
mod fixtures;
use aifina_api::copilots::month_close::{
    mc_predicates_01_to_15_gl_ar_ap::Reconciliation,
    mc_predicates_16_to_26_tax_pack_bridge::MonthCloseRules,
    month_close_copilot_service::MonthCloseSnapshot,
};
use aifina_core::{BusinessDate, canonicalize_jcs_bytes};
use aifina_tax_host::atcp_archive::read_pack;
use fixtures::{PATH, RULES, clean_snapshot, signed_pack};
use sha2::{Digest, Sha256};
use std::{error::Error, fs, path::Path};
#[path = "issued_controls/predicates.rs"]
mod predicates;

const INVALID: &str = "aifina.copilot.invalid_month_close_rules";
type TestResult = Result<(), Box<dyn Error>>;

#[test]
fn signed_candidate_predicates_and_required_facts() -> TestResult {
    let key = aifina_testkit::license::test_signing_key();
    let bytes = signed_pack(&key, RULES, RULES)?;
    let rules = MonthCloseRules::from_signed_pack(&bytes, &key.verifying_key())?;
    assert_eq!(
        hex::encode(Sha256::digest(RULES)),
        "1b2cc20eec96d9d9e72e094693acc0a27c7c7dd72091f56debb7a45967747df5"
    );
    predicates::matrix(&rules)?;
    let empty = MonthCloseSnapshot::default()
        .evaluate("2026-03", &rules)
        .err()
        .ok_or("empty snapshot accepted")?;
    assert_eq!(
        (empty.status, empty.code.as_str()),
        (422, "aifina.copilot.missing_tax_facts")
    );
    for fact in clean_snapshot().tax["settlement"].keys() {
        let mut s = clean_snapshot();
        s.tax
            .get_mut("settlement")
            .ok_or("missing inputs")?
            .remove(fact);
        let e = s
            .evaluate("2026-03", &rules)
            .err()
            .ok_or("missing fact accepted")?;
        assert_eq!((e.status, e.code.as_str()), (422, INVALID));
        assert_eq!(
            e.detail,
            format!("missing required month-close fact {fact}")
        );
    }
    rules.validate_fact_unit("income_minor", true)?;
    rules.validate_fact_unit("qualifying_share_bps", false)?;
    for (name, money) in [
        ("income_minor", false),
        ("qualifying_share_bps", true),
        ("unknown", false),
        ("unknown", true),
    ] {
        let e = rules
            .validate_fact_unit(name, money)
            .err()
            .ok_or("unit accepted")?;
        assert_eq!((e.status, e.code.as_str()), (422, INVALID));
    }
    Ok(())
}

#[test]
fn incomplete_signed_rules_and_mismatched_inventory_are_refused() -> TestResult {
    let key = aifina_testkit::license::test_signing_key();
    let mut document: serde_json::Value = serde_json::from_slice(RULES)?;
    document["rules"]
        .as_object_mut()
        .ok_or("rules")?
        .remove("MC-26");
    let incomplete = canonicalize_jcs_bytes(&document)?;
    for (digest, code, detail) in [
        (
            RULES,
            "aifina.tax.atcp_p9_violation",
            "file integrity mismatch",
        ),
        (
            incomplete.as_slice(),
            INVALID,
            "expected MC-16 through MC-26",
        ),
    ] {
        let bytes = signed_pack(&key, &incomplete, digest)?;
        let e = MonthCloseRules::from_signed_pack(&bytes, &key.verifying_key())
            .err()
            .ok_or("bad archive accepted")?;
        assert_eq!(
            (e.status, e.code.as_str(), e.detail.as_str()),
            (422, code, detail)
        );
    }
    Ok(())
}

#[test]
fn issued_inventory_enforces_missing_file_or_complete_matrix() -> TestResult {
    // Targets key 21 pinned independently from the issued development roots.
    let publisher = ed25519_dalek::VerifyingKey::from_bytes(
        &hex::decode("d54207da194977dcf46adbfec2bc2e75b52d5a8a42184fedfdc00024f0e3e8da")?
            .try_into()
            .map_err(|_| "key length")?,
    )?;
    // The three federal inventories were re-signed in 4e1aa5f1 with only
    // wasm_module_sha256 changed. All file entries still predate the controls.
    // Never silently classify a
    // newly issued archive as a historical missing-file case.
    let mut historical = std::collections::BTreeSet::from([
        "e65be873ce2f55726151f7e5ffe4e40b7516e54c2e89a104525f8305c5e5f0d6",
        "abda79158c8e9c5edd3109cdc7b9feda7e5e689aab7adc10905a433ea0d9e064",
        "b0b941b90026382ecd0abf4743f69f40a72cee059dcadcbfe0b29e66b1a0300e",
        "04b39e1c2101aaf7b72f642f14febf0f6155ed3fc4b2a26362964bde0c68a2c6",
        "ca4f8099b451d579b4da2d2d4c957e996c39237dfe9364a06918196e598eb1a8",
        "793edda4502299ad1c14d27ed29cf4548a7544f47e778abcd451f66cf8ce5af6",
        "eaab2aa783cb36e52ff43a424ee8b07a15bb53b577738214807af98e1e0f9836",
        "dea350f24d11a7a0d1f5abff55bba2c90155d172d136387441b8261c09474a8e",
        "f28bfe1310041be01dbf2879a3a3bdd77c4827d5c1fd534ebd454f14aa59835f",
        "967e46cb292a1f32d9a7109c30a6ed5f11331e95031590cced9be2b358d69ede",
        "8df7a97b57976a083ddb81ce81d8ef9672974c2a02b5750b0374fb27f83c7681",
        "7740f513c1fa4df614f81dfda33a6b01378234bda3ccbf1b25ae5f863639a4fc",
        "8128a648dc08731629d0dcf4fa411d3f0d4aeae15f92076129e05d6fde677338",
        "e99ae9b036cda77d16a1ff6fd6774c6c08b0156e0e668ce485f7013d7be1870e",
        "e3ba845bf9e2aa3113d6c5ac2205f5fc5d9be9ae487277bbf567de539c100b42",
        "bb973e0eb7523985a8ecc293b4618880a0f298f7f4e69d62775f3f65d698c6ec",
        "73d9df3ee5d606915f66dbeac1cd955fcdb9e3711e2cd789d1c64b4cf65728f8",
        "cfa0925e1b1510d6c2d7c7a1dd892e76700ce99767462867aab9c594d1de135b",
        "611c26fa1fa575078f7b87234a69343a7f2c351a73add768dcbf7fac903e1cb4",
    ]);
    for pack in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs"))? {
        let releases = pack?.path().join("atcp/releases");
        if !releases.is_dir() {
            continue;
        }
        for version in fs::read_dir(releases)? {
            let dir = version?.path();
            if !dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.extension().is_none_or(|ext| ext != "atcp") {
                    continue;
                }
                let bytes = fs::read(&path)?;
                let archive = read_pack(&bytes)?;
                let rules = MonthCloseRules::from_signed_pack(&bytes, &publisher);
                let file = archive.files.get(PATH);
                let manifest = hex::encode(Sha256::digest(&archive.manifest));
                eprintln!(
                    "{} manifest={} controls={}",
                    path.display(),
                    manifest,
                    file.map_or_else(|| "absent".into(), |data| hex::encode(Sha256::digest(data)))
                );
                if !historical.remove(manifest.as_str()) {
                    predicates::matrix(&rules?)?;
                } else {
                    let e = rules.err().ok_or("missing inventory accepted")?;
                    assert_eq!(
                        (e.status, e.code.as_str(), e.detail.as_str()),
                        (422, INVALID, PATH)
                    );
                }
            }
        }
    }
    assert!(
        historical.is_empty(),
        "missing issued manifests {historical:?}"
    );
    Ok(())
}

#[path = "issued_controls/projections.rs"]
mod projections;
