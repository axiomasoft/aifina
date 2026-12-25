//! Live encrypted SQLite3MC integration test for `J08b`:
//! local bridge `ledger.month_close.run` receipt preservation, `intentKey` validation,
//! idempotent replay across restart, incompatible-body refusal, `core.action_result.read`
//! epoch/session/digest/version guards, and rollback write-gate disabling (`Z160`, `Z161`,
//! `Z164`, `Z166`).
#![forbid(unsafe_code)]

use std::time::Instant;

use aifina_client_bridge::{api::*, with_client_version, with_month_close_write_enabled};
use aifina_core::{PrefixedUlid, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_store_sqlite::rusqlite::params;
use aifina_testkit::document_scenario::Call;
use aifina_testkit::month_close_fixtures::{
    close_elections_json, rub_json, seed_weekday_production_calendar_sql,
};
use aifina_testkit::month_close_scenario::seed_month_close_tax_pack_sql;
use serde_json::{Value, json};

#[expect(unused_macros, reason = "Reuse shared encrypted local host bootstrap")]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
use encrypted_connection::with_encrypted_conn;

const PASSWORD: &str = "StoreTesting#2026!";

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn denied<T>(r: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Res<ProblemDetailsDto> {
    let e = r.err().ok_or("expected error")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(e)
}

#[tokio::test]
async fn j08b_local_bridge_month_close_receipt_replay_revocation_and_rollback() -> Res {
    let (root, dir, seal, org, init) = initialize().await.map_err(|e| e.to_string())?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);

    let dir_id = PrefixedUlid::generate("dir")?.to_string();
    let art_id = PrefixedUlid::generate("art")?.to_string();
    with_encrypted_conn(&root.path().join("store"), |conn| {
        conn.execute_batch(&seed_month_close_tax_pack_sql())
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO core_organization (id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings) \
             VALUES (?1,1000,'Local Org','RU','RUB','LEGAL_ENTITY',NULL,1,'ACTIVE','{}')",
            params![org.as_str()],
        )
        .map_err(|e| e.to_string())?;
        conn.execute_batch(&seed_weekday_production_calendar_sql("RU", 2026)?)
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO ref_direction (id,org_id,created_at,name,name_sort_key,is_active,hierarchy_path) \
             VALUES (?1,?2,1000,'Main','main',1,'/')",
            params![&dir_id, org.as_str()],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO ref_article (org_id,id,name,name_sort_key,is_sensitive,article_kind,nu_deductible_mode,created_at,is_active,parent_path) \
             VALUES (?1,?2,'Revenue','revenue',0,'PNL_REV','DEDUCTIBLE_100',1000,1,'/')",
            params![org.as_str(), &art_id],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO fin_period_lock (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) \
             VALUES (?1,'RSBU','2026-03','OPEN',1,'usr_01J00000000000000000000001',1000)",
            params![org.as_str()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })?;

    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await?;

    // Bootstrap RSBU CoA, policy, and period inputs through the real local bridge.
    let rsbu_coa = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
    dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "coa.profile.bootstrap",
                "mc-local-coa-rsbu-0001",
                json!({ "profileJcs": rsbu_coa, "currency": "RUB", "effectiveOn": "2024-01-01" }),
            ),
        )?,
    )
    .await?;
    dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.policy.configure",
                "mc-local-policy-0001",
                json!({ "effectiveOn": "2026-03-31", "elections": close_elections_json() }),
            ),
        )?,
    )
    .await?;
    dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.inputs.set",
                "mc-local-inputs-0001",
                json!({
                    "bookCode": "RSBU",
                    "postingPeriod": "2026-03",
                    "stageData": {
                        "defaultDirectionId": dir_id,
                        "defaultArticleId": art_id,
                        "vat170": {
                            "taxableOnlyVatMinor": rub_json(0),
                            "exemptOnlyVatMinor": rub_json(0),
                            "mixedPoolVatMinor": rub_json(0),
                            "taxableRevenueMinor": rub_json(900_000),
                            "exemptRevenueMinor": rub_json(0),
                            "directExemptCostMinor": rub_json(0),
                            "allocatedOhrExemptMinor": rub_json(0),
                            "totalAggregateCostMinor": rub_json(100_000),
                        },
                    },
                }),
            ),
        )?,
    )
    .await?;

    // Z160: v2 consent intentKey mismatch rejected before write TX (0 runs).
    denied(
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new(
                    "ledger.month_close.run",
                    "mc-local-close-mismatch-01",
                    json!({
                        "schemaVersion": "2",
                        "intentKey": "different-intent-key-01",
                        "bookCode": "RSBU",
                        "postingPeriod": "2026-03",
                    }),
                ),
            )?,
        )
        .await,
        422,
        "aifina.ledger.intent_key_mismatch",
    )?;
    let runs_before: Value = serde_json::from_str(
        &query_metadata(
            &core,
            "fin.month_close_run".into(),
            json!({ "bookCode": "RSBU", "postingPeriod": "2026-03" }).to_string(),
        )
        .await?,
    )?;
    assert_eq!(runs_before["runs"].as_array().map(Vec::len), Some(0));

    // Z161: First valid ledger.month_close.run preserves full receipt in result_jcs.
    let close_key = "mc-local-close-c1-0001";
    let full_close_key = format!("metadata-contract-{close_key}");
    let close_payload = json!({
        "bookCode": "RSBU",
        "postingPeriod": "2026-03",
        "functionalCurrency": "RUB",
        "isYearReformation": false,
        "auditReason": "J08b local close",
    });
    let close_digest = format!("sha256:{}", jcs_sha256_hex(&close_payload)?);
    let t0 = Instant::now();
    let rec1 = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new("ledger.month_close.run", close_key, close_payload.clone()),
        )?,
    )
    .await?;
    let close_run_id = rec1.aggregate_id.clone();
    assert!(!rec1.idempotency_replayed);
    assert!(
        close_run_id.starts_with("mcr_"),
        "unexpected {close_run_id}"
    );

    // Lost reply retry with same key returns identical receipt with idempotency_replayed = true.
    let rec2 = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new("ledger.month_close.run", close_key, close_payload.clone()),
        )?,
    )
    .await?;
    let replay_secs = t0.elapsed().as_secs_f64();
    eprintln!("J08b local_commit_and_replay_s={replay_secs:.6}");
    assert!(rec2.idempotency_replayed);
    assert_eq!(rec2.aggregate_id, close_run_id);
    assert_eq!(rec2.cmd_receipt_id, rec1.cmd_receipt_id);

    // Z164: Incompatible body with same key rejected with 409 payload_mismatch.
    let mut tampered = close_payload.clone();
    tampered["auditReason"] = json!("tampered-body");
    denied(
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new("ledger.month_close.run", close_key, tampered),
            )?,
        )
        .await,
        409,
        "aifina.idempotency.payload_mismatch",
    )?;

    // Restart encrypted SQLite3MC host and verify persisted result_jcs, replay, B38 action recovery, and SemanticQuery.
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let stored_result: String = with_encrypted_conn(&root.path().join("store"), |conn| {
        conn.query_row(
            "SELECT result_jcs FROM local_cmd_receipt WHERE org_id = ?1 AND idempotency_key = ?2",
            params![org.as_str(), &full_close_key],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    })?;
    let data1: Value = serde_json::from_str(&stored_result)?;
    assert_eq!(data1["closeRunId"], json!(close_run_id));
    assert_eq!(data1["outcome"], json!("EXECUTED_FRESH"));
    assert!(data1["inputFingerprint"].is_string());
    let core = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await?;

    let rec_restart = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new("ledger.month_close.run", close_key, close_payload.clone()),
        )?,
    )
    .await?;
    assert!(rec_restart.idempotency_replayed);
    assert_eq!(rec_restart.aggregate_id, close_run_id);
    assert_eq!(rec_restart.cmd_receipt_id, rec1.cmd_receipt_id);

    let ar_raw = query_metadata(
        &core,
        "core.action_result.read".into(),
        canonicalize_jcs_string(&json!({
            "attemptKey": full_close_key,
            "action": "ledger.month_close.run",
            "intentDigest": close_digest,
        }))?,
    )
    .await?;
    let ar: Value = serde_json::from_str(&ar_raw)?;
    assert_eq!(ar["result"], json!("accepted"));
    assert_eq!(ar["objectId"], json!(close_run_id));
    assert_eq!(ar["effects"], json!(1));
    assert_eq!(ar["idempotencyReplayed"], json!(true));

    // Negative recovery checks: revoked epoch (403), session mismatch (403), bad digest (409),
    // unknown key (404), incompatible client (426).
    denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            json!({ "attemptKey": full_close_key, "expectedPolicyEpoch": 99 }).to_string(),
        )
        .await,
        403,
        "aifina.auth.permission_revoked",
    )?;
    denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            json!({ "attemptKey": full_close_key, "expectedSessionId": "ses_01J00000000000000000000999" })
                .to_string(),
        )
        .await,
        403,
        "aifina.auth.session_mismatch",
    )?;
    denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            json!({ "attemptKey": full_close_key, "intentDigest": "sha256:0000000000000000000000000000000000000000000000000000000000000000" })
                .to_string(),
        )
        .await,
        409,
        "aifina.idempotency.payload_mismatch",
    )?;
    denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            json!({ "attemptKey": "mc-local-missing-key-0001" }).to_string(),
        )
        .await,
        404,
        "aifina.action_result.not_found",
    )?;
    denied(
        with_client_version(
            "0.1-legacy",
            query_metadata(
                &core,
                "core.action_result.read".into(),
                json!({ "attemptKey": full_close_key }).to_string(),
            ),
        )
        .await,
        426,
        "aifina.contract.incompatible_version",
    )?;

    // Z166 rollback: disable write entry -> new write returns 503, committed replay & reads stay 200.
    denied(
        with_month_close_write_enabled(
            false,
            dispatch_command(
                &core,
                envelope(
                    &org,
                    Call::new(
                        "ledger.month_close.run",
                        "mc-local-close-new-0002",
                        close_payload.clone(),
                    ),
                )?,
            ),
        )
        .await,
        503,
        "aifina.ledger.close_intake_disabled",
    )?;
    let rec_rb = with_month_close_write_enabled(
        false,
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new("ledger.month_close.run", close_key, close_payload),
            )?,
        ),
    )
    .await?;
    assert!(rec_rb.idempotency_replayed);

    let runs_after: Value = serde_json::from_str(
        &query_metadata(
            &core,
            "fin.month_close_run".into(),
            json!({ "bookCode": "RSBU", "postingPeriod": "2026-03" }).to_string(),
        )
        .await?,
    )?;
    assert_eq!(runs_after["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(runs_after["runs"][0]["id"], json!(close_run_id));

    let preflight_raw = query_metadata(
        &core,
        "fin.month_close_preflight".into(),
        json!({ "bookCode": "RSBU", "postingPeriod": "2026-03" }).to_string(),
    )
    .await?;
    let preflight: Value = serde_json::from_str(&preflight_raw)?;
    assert_eq!(preflight["postingPeriod"], json!("2026-03"));

    Ok(())
}
