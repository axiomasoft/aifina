//! Add a signed controls inventory to the testkit's installable base pack.
use super::*;
use aifina_core::canonicalize_jcs_bytes;
use aifina_testkit::tax_bundle::{Release, envelope, release};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Write};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const PATH: &str = "rules/month_close_mc16_mc26_cel.json";
const RULES: &[u8] =
    include_bytes!("../../../../../packs/ru/atcp/rules/month_close_mc16_mc26_cel.json");

pub(crate) fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn signed(value: &Value) -> Res<Value> {
    Ok(serde_json::from_str::<Value>(string(value)?)?["signed"].take())
}

pub(crate) fn bundle(at: i64, version: u32) -> Res<Release> {
    let mut pack = release(at, version, 101)?;
    let mut old = ZipArchive::new(Cursor::new(archive(&pack)?))?;
    let mut manifest = String::new();
    old.by_name("manifest.jcs.json")?
        .read_to_string(&mut manifest)?;
    let mut manifest: Value = serde_json::from_str(&manifest)?;
    let mut rules: Value = serde_json::from_slice(RULES)?;
    if version == 2 {
        rules["policy"]["acquiring_days"] = json!(7);
    }
    let rules = canonicalize_jcs_bytes(&rules)?;
    manifest["files"]
        .as_array_mut()
        .ok_or("inventory")?
        .push(json!({"path":PATH,"size_bytes":rules.len(),"sha256":sha(&rules)}));
    let manifest = canonicalize_jcs_bytes(&manifest)?;
    let key = SigningKey::from_bytes(&[11; 32]);
    let signature = key.sign(&manifest).to_bytes();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..old.len() {
        let f = old.by_index(i)?;
        if !matches!(f.name()?.as_ref(), "manifest.jcs.json" | "manifest.jcs.sig") {
            zip.raw_copy_file(f)?;
        }
    }
    for (name, data) in [
        (PATH, rules.as_slice()),
        ("manifest.jcs.json", &manifest),
        ("manifest.jcs.sig", &signature),
    ] {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )?;
        zip.write_all(data)?;
    }
    let bytes = zip.finish()?.into_inner();
    pack.digest = sha(&bytes);
    pack.request["archive"] = json!(STANDARD.encode(&bytes));
    let target = pack.request["target"].as_str().ok_or("target")?.to_owned();
    let metadata = &mut pack.request["metadata"];
    let mut targets = signed(&metadata["targets"])?;
    targets["targets"][target] = json!({"length":bytes.len(),"hashes":{"sha256":pack.digest}});
    let sign = |doc| envelope(doc, &[("a", &key)]);
    metadata["targets"] = json!(sign(targets)?);
    for (parent, child) in [("snapshot", "targets"), ("timestamp", "snapshot")] {
        let mut doc = signed(&metadata[parent])?;
        let raw = string(&metadata[child])?;
        doc["meta"][format!("{child}.json")] =
            json!({"version":version,"length":raw.len(),"hashes":{"sha256":sha(raw.as_bytes())}});
        metadata[parent] = json!(sign(doc)?);
    }
    let mut export = signed(&metadata["export"])?;
    export["targetSha256"] = json!(pack.digest);
    metadata["export"] = json!(sign(export)?);
    Ok(pack)
}

pub(crate) fn archive(pack: &Release) -> Res<Vec<u8>> {
    Ok(STANDARD.decode(string(&pack.request["archive"])?)?)
}

pub(crate) fn install(pack: &Release) -> Call {
    Call::new(
        "tax.install_pack",
        &format!("install-{}", pack.version),
        pack.request.clone(),
    )
}

fn controls(digest: &str, next: bool) -> Res<Value> {
    let zero = rub_json(0);
    let pair = json!({"ledgerMinor":zero,"controlMinor":zero});
    let rules: Value = serde_json::from_slice(RULES)?;
    let money = rules["monetary_facts"].as_array().ok_or("unit inventory")?;
    let mut facts = json!({});
    for key in rules["required_facts"].as_array().ok_or("facts")? {
        facts[string(key)?] = if money.contains(key) {
            rub_json(0)
        } else {
            json!(0)
        };
    }
    if next {
        facts["prohibited_input_credit"] = rub_json(1);
    }
    Ok(json!({
        "packSha256":digest,
        "ledger":{"offBalanceImbalanceMinor":zero,"invertedLiabilities":0,"acquiringAgeDays":6,
            "suspenseBalanceMinor":zero,"unmappedLines":0,"cashLimitExcessMinor":zero,
            "openItems":pair,"payroll":pair,"doubtfulDebt":pair,"supplierAdvanceDays":0,
            "overdueStaffAdvances":0,"debtAgeDays":0},
        "statements":{"missingDepreciation":0,"incompleteLeases":0,"commissionedCapexDays":0,
            "fxExceptions":0,"missingAccruals":0,"openCostAccounts":0,"openResultAccounts":0,
            "pendingAnnualTransfer":false,"identityResidualMinor":zero,"bridgeResidualMinor":zero,
            "pnlLines":[],"annualExceptions":0},
        "tax":{"settlement":facts}
    }))
}

pub(crate) fn inputs(tag: &str, digest: &str, fx: bool, next: bool) -> Res<Call> {
    let mut stage =
        aifina_testkit::month_close_fixtures::december_stage_data(DIR, ART, &Default::default());
    stage["deferredTaxObjects"] = json!([]);
    stage["vat170"]["taxableRevenueMinor"] = rub_json(1_000_000);
    stage["copilot"] = controls(digest, next)?;
    if fx {
        stage["fxSpotTargets"] =
            json!([{"accountCode":"52","currency":"USD","directionId":DIR,"articleId":ART}]);
    }
    Ok(Call::new(
        "ledger.month_close.inputs.set",
        tag,
        json!({"bookCode":"RSBU","postingPeriod":"2026-12","stageData":stage}),
    ))
}

pub(crate) fn expected(pack: &Release, next: bool) -> Res<Value> {
    let (code, object, message) = if next {
        ("MC-18", "settlement", "signed pack control failed")
    } else {
        ("MC-05", "2026-12", "unsettled acquiring batch")
    };
    Ok(
        json!({"postingPeriod":"2026-12","checksEvaluated":36,"passed":false,
        "scheduleSha256":jcs_sha256_hex(&controls(&pack.digest,next)?)?,"packSha256":pack.digest,
        "rows":[{"rule_code":code,"severity":"BLOCKING","message":message,"object_ref":object}]}),
    )
}

// Independently pin a physical read session across both commits.
pub(crate) const ACTIVE_PAIR: &str = "SELECT i.content_sha256 || '|' || s.value
    FROM tax_pack_install i JOIN org_setting s ON s.org_id=i.org_id
    WHERE i.org_id=$1 AND i.status='ACTIVE' AND s.key='ledger.month_close_inputs.RSBU.2026-12'";

pub(crate) fn assert_pinned(row: &str, pack: &Release) -> Res {
    let (active, input) = row.split_once('|').ok_or("release and inputs")?;
    let stage: Value = serde_json::from_str(input)?;
    assert_eq!(active, pack.digest);
    assert_eq!(stage["copilot"]["packSha256"], pack.digest);
    Ok(())
}

pub(crate) async fn rollover(h: &impl Host, old: &Release, new: &Release) -> Res<()> {
    let first = expected(old, false)?;
    let second = expected(new, true)?;
    assert_eq!(h.get(FINDINGS, period()).await?, first);
    let start = tokio::sync::Barrier::new(3);
    let update = async {
        start.wait().await;
        h.write(inputs("renew", &new.digest, true, true)?).await
    };
    let publish = async {
        start.wait().await;
        h.write(install(new)).await
    };
    let observe = async {
        start.wait().await;
        for _ in 0..10 {
            let (status, v) = h.read(FINDINGS, period()).await?;
            match status {
                200 => assert!(v == first || v == second, "torn schedule: {v}"),
                _ => assert_error(status, &v, INVALID_INPUTS),
            }
            tokio::task::yield_now().await;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::try_join!(update, publish, observe)
    })
    .await??;
    assert_eq!(h.get(FINDINGS, period()).await?, second);
    h.write(inputs("stale", &old.digest, true, false)?).await?;
    h.invalid(FINDINGS, period(), INVALID_INPUTS).await?;
    h.write(inputs("missing", &"f".repeat(64), true, false)?)
        .await?;
    h.invalid(FINDINGS, period(), INVALID_INPUTS).await?;
    h.write(inputs("restore", &new.digest, true, true)?).await?;
    assert_eq!(h.get(FINDINGS, period()).await?, second);
    Ok(())
}

// Simulate a damaged restore in a separate organization without updating an
// immutable release. The catalog points at v2 while the stored blob is v1.
pub(crate) const CORRUPT: &str = "INSERT INTO tax_pack_install
    (id,org_id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,
     status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
    SELECT 'tax_01J00000000000000000000777',i.org_id,i.tenant_id,'damaged',
     i.jurisdiction_id,'2.0.0',p.manifest_hash,i.signature_ed25519,'ACTIVE',1,p.id,
     i.manifest_jcs,i.pack_data_jcs,i.pack_bytes,i.trust_state_jcs
    FROM tax_pack_install i JOIN regc_package p ON i.org_id=$1
    WHERE p.manifest_hash=$2 AND i.semver='1.0.0'";

pub(crate) async fn damaged(h: &impl Host) -> Res {
    let (status, value) = h.read(FINDINGS, period()).await?;
    assert_error(status, &value, INVALID_INPUTS);
    assert_eq!(value["detail"], "installed pack digest mismatch");
    Ok(())
}
