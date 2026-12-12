//! Signed release, ledger rounding, PDF417 and hardware-bound native refusal after restart.
use aifina_client_bridge::api::*;
use aifina_core::canonicalize_jcs_string;
use aifina_testkit::{
    document_scenario::Call,
    vat_scenario::{fixtures, stage_6v},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "support/filing_factor.rs"]
mod filing_factor;
use encrypted_connection::with_encrypted_conn;
use journal_host::*;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PASSWORD: &str = "StoreTesting#2026!";
const AUTH: &str = "aifina.auth.ai_execution_forbidden";

fn exported_pdf(pdf: &[u8], xml: &[u8]) -> TestResult {
    assert!(pdf.starts_with(b"%PDF-"));
    let doc = lopdf::Document::load_mem(pdf)?;
    assert!(
        doc.objects
            .values()
            .filter_map(|obj| obj.as_stream().ok())
            .any(|s| s.get_plain_content().is_ok_and(|bytes| bytes == xml))
    );
    let pages = doc.get_pages();
    assert_eq!(pages.len(), 1);
    let stream = doc.get_and_decode_page_content(pages[&1])?;
    // Typst emits each filled bar as a three-point-high closed path.
    let mut bars = Vec::new();
    for path in stream.operations.windows(6) {
        if path
            .iter()
            .map(|op| op.operator.as_str())
            .eq(["m", "l", "l", "l", "h", "f"])
            && path[3].operands[1].as_i64().ok() == Some(3)
        {
            let width = path[1].operands[0].as_i64()?;
            assert_eq!(path[2].operands[0].as_i64()?, width);
            assert_eq!(path[2].operands[1].as_i64()?, 3);
            bars.push(width);
        }
    }
    // ISO PDF417 row guards. No interior symbol can have an eight-module bar.
    let rows: Vec<_> = bars.split(|w| *w == 8).collect();
    assert!(
        rows[0].is_empty() && rows.len() > 10,
        "{:?}",
        &bars[..bars.len().min(20)]
    );
    for row in &rows[1..] {
        assert_eq!(&row[..3], [1, 1, 1]);
        assert_eq!(&row[row.len() - 5..], [7, 1, 1, 1, 1]);
        assert_eq!(row.len(), rows[1].len());
        assert_eq!(row.len() % 4, 0);
    }
    Ok(())
}

#[tokio::test]
async fn sealed_export_and_factor_binding() -> TestResult {
    if filing_factor::isolated("sealed_export_and_factor_binding")? {
        return Ok(());
    }
    let (root, dir, seal, org, init) = initialize().await?;
    let path = root.path().join("store");
    let close = async |core| -> TestResult {
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        Ok(())
    };
    close(init.core).await?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    with_encrypted_conn(&path, |db| {
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1000,'Test','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()]).map_err(|e|e.to_string())?;
        db.execute_batch(&aifina_testkit::month_close_fixtures::seed_month_close_tax_pack_sql())
            .map_err(|e| e.to_string())?;
        db.execute_batch(&fixtures::seed_ru_vat_sql(&org, &release, false)?)
            .map_err(|e| e.to_string())
    })?;
    let open = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    let core = open().await?;
    let write = callbacks!(dispatch, core, org);
    let mut query = callbacks!(query, core);
    let bootstrap = async |mut call: Call| -> Result<(String, bool), String> {
        if call.idempotency == "metadata-contract-vat-mc-vat68-2026-03" {
            // Output 8,780,040 less the signed allocation of 5,780,000.
            for entry in call.body["entries"].as_array_mut().ok_or("entries")? {
                for line in entry["lines"].as_array_mut().ok_or("lines")? {
                    for key in ["amount", "baseAmount"] {
                        line["leg"][key]["minor"] = json!("8780040");
                    }
                }
                entry["pairs"][0]["baseAmount"]["minor"] = json!("8780040");
            }
        }
        write(call).await
    };
    let gl = Box::pin(stage_6v::bootstrap_gl(&bootstrap, &mut query)).await?;
    write(Call::new(
        "tax.install_pack",
        "signed-filing",
        release.request,
    ))
    .await?;
    let (unit,_)=write(Call::new("tax.provision_filing_unit","unit",
        json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2025-10-01","end":"2026-06-30"}))).await?;
    let (id, _) = write(Call::new(
        "tax.compile_return",
        "generation",
        json!({"filingUnitId":unit,"period":"2026-Q2","formCode":"KND1151001"}),
    ))
    .await?;
    let checked = async |call: Call| -> Result<(String, bool), String> {
        let first = call.idempotency == "metadata-contract-vat-mc-run-80k";
        let result = write(call).await?;
        if first {
            let tb: Value =
                (callbacks!(query, core))("fin.trial_balance", json!({"currency":"RUB"})).await?;
            let balance = |side: &str| -> Result<i64, String> {
                tb.as_array()
                    .ok_or("trial balance")?
                    .iter()
                    .filter(|r| r["accountVersionId"] == gl.versions["68.02"])
                    .map(|r| {
                        r[side]["minor"]
                            .as_str()
                            .ok_or("minor")?
                            .parse::<i64>()
                            .map_err(|e| e.to_string())
                    })
                    .sum()
            };
            assert_eq!(balance("turnoverCr")?, 8_780_040);
            assert_eq!(balance("turnoverDr")?, 5_780_040);
            assert_eq!(
                (balance("turnoverCr")? - balance("turnoverDr")?) / 100,
                30_000
            );
        }
        Ok(result)
    };
    // This helper also checks the actual 40 minor debit to 68.02 and credit to 91.01.
    Box::pin(stage_6v::exercise_stage_6v_close(&checked, &mut query, &gl)).await?;
    close(core).await?;
    let core = open().await?;
    let read = callbacks!(query, core);
    let xml=br#"<?xml version="1.0" encoding="UTF-8"?><VatReturn form="KND1151001" version="5.12" period="2026-Q2" rows="0"></VatReturn>"#;
    for key in ["ru.tks.prepare", "ru.tks.export"] {
        let data: Value = read(key, json!({"returnId":id})).await?;
        assert_eq!(data["xmlB64"], STANDARD.encode(xml));
        assert_eq!(
            data["digestToSign"],
            hex::encode(aifina_crypto_gost::streebog_256(xml))
        );
        if key == "ru.tks.export" {
            exported_pdf(
                &STANDARD.decode(data["pdfB64"].as_str().ok_or("pdf")?)?,
                xml,
            )?;
        }
    }
    let now = jiff::Timestamp::now().as_second();
    for (tag, status, code) in [
        ("absent", 403, AUTH),
        ("expired", 403, AUTH),
        ("changed", 403, AUTH),
        ("privateKeyPem", 400, "aifina.validation.invalid_payload"),
        ("pfxBytes", 400, "aifina.validation.invalid_payload"),
        ("rollup", 422, "aifina.tax.invalid_input"),
    ] {
        let mut p = json!({"authorityCode":"7701","returnId":id,"signatureB64":aifina_testkit::tks_receipts::signature(),
            "approvalIssuedAt":if tag=="expired"{now-301}else{now}});
        if matches!(tag, "privateKeyPem" | "pfxBytes") {
            p[tag] = json!("prohibited");
        }
        let mut env = filing_factor::approved(&org, p.to_owned())?;
        if tag == "absent" {
            env.actor_proof = None;
        }
        if tag == "changed" {
            p["authorityCode"] = json!("7702");
            env.payload_jcs = canonicalize_jcs_string(&p)?;
        }
        let err = dispatch_command(&core, env)
            .await
            .err()
            .ok_or("unexpected queue")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (status, code),
            "{tag} {err}"
        );
    }
    let outbox: Value = read("ru.tks.outbox", json!({})).await?;
    assert_eq!(outbox, json!([]));
    close(core).await?;
    Ok(())
}
