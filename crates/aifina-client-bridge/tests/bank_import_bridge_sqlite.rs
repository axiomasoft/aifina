//! Native bridge contract negotiation, channel fallback, restart recovery, and rollback
//! for versioned interactive bank statement imports.
#![forbid(unsafe_code)]

#[expect(dead_code, reason = "Reuse historical bank fixture setup")]
#[path = "../../aifina-api/tests/support/bank_lease.rs"]
mod bank_lease;
#[expect(dead_code, reason = "Reuse organization fixture")]
#[path = "../../aifina-api/tests/support/refresh_catalog.rs"]
mod catalog;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;

use aifina_client_bridge::{BANK_CONNECTOR, BANK_IMPORT_POLICY, api::*};
use aifina_core::{
    PaymentId, ProblemDetails, TenantId, canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::proxyma::Proxyma;
use aifina_treasury::statement_import::{
    ACCEPT_COMMAND, CANCEL_COMMAND, ImportContractPolicy, LOOKUP_BY_INTENT_QUERY,
    READ_RECEIPT_QUERY, REQUEST_SYNC_COMMAND, STAGE_FILE_COMMAND,
};
use bank_lease::{CONN, Check};
use journal_host::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use std::time::Instant;

const PASSWORD: &str = "StoreTesting#2026!";
const ACCOUNT_20: &str = "40702810400000000001";
const DAY: &str = "2026-12-21";
const WRONG_DAY: &str = "2026-12-20";
const SBP_R: &str = "A1000000000000000000000000000001";
const SBP_U: &str = "A1000000000000000000000000000002";
const CAPABILITIES_VIEW: &str = "bank.statements.capabilities";

struct StatementGateway {
    calls: AtomicUsize,
    period_date: String,
    return_wrong_period: std::sync::atomic::AtomicBool,
}

impl EgressPort for StatementGateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let err = || ProblemDetails::from_code("aifina.bank.upstream", "invalid request");
            let body: Value = serde_json::from_slice(r.body_bytes.as_deref().ok_or_else(err)?)
                .map_err(|_| err())?;
            assert_eq!(body["operation"], "statement.fetch");
            self.calls.fetch_add(1, SeqCst);
            let date = if self.return_wrong_period.load(SeqCst) {
                WRONG_DAY
            } else {
                self.period_date.as_str()
            };
            let reply = json!({
                "account20": ACCOUNT_20,
                "period": { "start": date, "end": date },
                "entries": [
                    {
                        "externalEntryId": "ext-r-1",
                        "bookingDate": date,
                        "amount": { "minor": "7000000", "currency": "RUB" },
                        "isCredit": false,
                        "counterpartyName": "Synthetic Lessor",
                        "counterpartyInn": "7707083893",
                        "purpose": "Rent payment R",
                        "status": "POSTED_SETTLED",
                        "sbpTrxId": SBP_R,
                        "settledRail": "SBP",
                        "occurrenceSeq": 0
                    },
                    {
                        "externalEntryId": "ext-u-2",
                        "bookingDate": date,
                        "amount": { "minor": "7000000", "currency": "RUB" },
                        "isCredit": false,
                        "counterpartyName": "Synthetic Lessor",
                        "counterpartyInn": "7707083893",
                        "purpose": "One-off service U",
                        "status": "POSTED_SETTLED",
                        "sbpTrxId": SBP_U,
                        "settledRail": "SBP",
                        "occurrenceSeq": 1
                    }
                ]
            });
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&reply).map_err(|_| err())?,
            })
        })
    }
}

fn entry_json(ext_id: &str, trx_id: &str, purpose: &str, seq: u64) -> Value {
    json!({
        "externalEntryId": ext_id,
        "bookingDate": DAY,
        "amount": { "minor": "7000000", "currency": "RUB" },
        "isCredit": false,
        "counterpartyName": "Synthetic Lessor",
        "counterpartyInn": "7707083893",
        "purpose": purpose,
        "status": "POSTED_SETTLED",
        "sbpTrxId": trx_id,
        "settledRail": "SBP",
        "occurrenceSeq": seq
    })
}

async fn seed_account(
    dir: &str,
    org: &aifina_core::OrgId,
) -> Result<String, Box<dyn std::error::Error>> {
    let tenant = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]);
    let account_id = PaymentId::generate().to_string();
    let acc_clone = account_id.clone();
    encrypted_connection::with_encrypted_conn(dir.as_ref(), |db| {
        let run = || -> Check {
            let tx = aifina_store_sqlite::rusqlite::Transaction::new_unchecked(
                db,
                aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate,
            )?;
            tx.execute(catalog::ORGANIZATION, [org.as_str(), &tenant])?;
            tx.execute(
                "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
                 VALUES(?1,'RUB','643',2,'HALF_EVEN','HALF_EVEN',1) ON CONFLICT(code) DO NOTHING",
                [PaymentId::generate().as_str()],
            )?;
            tx.execute(
                "INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref,expires_at_ms)
                 VALUES(?1,?2,'tochka','sec_01J00000000000000000000001',4000000000000)",
                [CONN, org.as_str()],
            )?;
            tx.execute(
                "INSERT INTO bnk_account(id,org_id,connection_id,account_20,bik_9,currency_code)
                 VALUES(?1,?2,?3,?4,'044525225','RUB')",
                [acc_clone.as_str(), org.as_str(), CONN, ACCOUNT_20],
            )?;
            tx.commit()?;
            Ok(())
        };
        run().map_err(|e| e.to_string())
    })?;
    Ok(account_id)
}

fn count_rows(dir: &str, org: &aifina_core::OrgId) -> Result<(i64, i64, i64), String> {
    encrypted_connection::with_encrypted_conn(dir.as_ref(), |db| {
        let jobs: i64 = db
            .query_row(
                "SELECT count(*) FROM bnk_sync_job WHERE org_id=?1",
                [org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let txs: i64 = db
            .query_row(
                "SELECT count(*) FROM bnk_statement_tx WHERE org_id=?1",
                [org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let receipts: i64 = db
            .query_row(
                "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1",
                [org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok((jobs, txs, receipts))
    })
}

#[tokio::test]
async fn bridge_bank_import_negotiation_recovery_and_rollback() -> Check {
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init.core);

    let account_id = seed_account(&dir, &org).await?;
    let (init_jobs, init_txs, init_receipts) = count_rows(&dir, &org)?;
    assert_eq!((init_jobs, init_txs), (0, 0));
    let open = || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
    };
    let close = async |core| -> Check {
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        Ok(())
    };

    let gateway = Arc::new(StatementGateway {
        calls: AtomicUsize::new(0),
        period_date: DAY.to_owned(),
        return_wrong_period: std::sync::atomic::AtomicBool::new(false),
    });
    let proxy = Arc::new(Proxyma {
        egress: gateway.clone(),
        endpoint: "https://bank.test/statement".into(),
        pin: "cd".repeat(32),
    });

    // 1. Offline profile without BANK_CONNECTOR: explicit capabilities & pre-write refusals.
    let core = open().await?;
    let caps_offline: Value = (callbacks!(query, core))(CAPABILITIES_VIEW, json!({})).await?;
    assert_eq!(caps_offline["channel"], "NATIVE_BRIDGE");
    assert_eq!(caps_offline["bankWorkerAvailable"], false);
    assert_eq!(caps_offline["fileImportAvailable"], true);
    assert_eq!(caps_offline["fallbackToLegacy"], false);
    assert_eq!(caps_offline["lastConfirmedVersion"], "2");
    assert_eq!(
        caps_offline["commands"][REQUEST_SYNC_COMMAND]["available"],
        false
    );
    assert_eq!(
        caps_offline["commands"][REQUEST_SYNC_COMMAND]["unavailableReason"],
        "bank_worker_unavailable"
    );
    assert_eq!(
        caps_offline["commands"][STAGE_FILE_COMMAND]["available"],
        true
    );
    assert_eq!(
        caps_offline["commands"][CANCEL_COMMAND]["implemented"],
        false
    );
    assert_eq!(caps_offline["commands"][CANCEL_COMMAND]["available"], false);

    // Unsupported version rejected before write (426).
    let bad_ver = aifina_testkit::document_scenario::Call::new(
        REQUEST_SYNC_COMMAND,
        "bridge-sync-bad-version",
        json!({
            "connectionId": CONN,
            "account20": ACCOUNT_20,
            "period": { "start": DAY, "end": DAY },
            "contractVersion": "99"
        }),
    );
    let err = dispatch_command(&core, envelope(&org, bad_ver)?)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (426, "aifina.bank.unsupported_import_version")
    );
    assert!(err.detail.contains("fallbackToLegacy=false"));

    // Unimplemented cancel command rejected before write (501).
    let cancel_cmd = aifina_testkit::document_scenario::Call::new(
        CANCEL_COMMAND,
        "bridge-cancel-unsupported",
        json!({ "attemptId": PaymentId::generate(), "contractVersion": "2" }),
    );
    let err = dispatch_command(&core, envelope(&org, cancel_cmd)?)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (501, "aifina.bank.command_not_supported")
    );

    // Missing bank channel rejected before write (503) with offline file import hint.
    let offline_sync = aifina_testkit::document_scenario::Call::new(
        REQUEST_SYNC_COMMAND,
        "bridge-sync-no-channel",
        json!({
            "connectionId": CONN,
            "account20": ACCOUNT_20,
            "period": { "start": DAY, "end": DAY },
            "contractVersion": "2"
        }),
    );
    let err = dispatch_command(&core, envelope(&org, offline_sync)?)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (503, "aifina.bank.channel_unavailable")
    );
    assert!(
        err.hint
            .as_deref()
            .unwrap_or("")
            .contains(STAGE_FILE_COMMAND)
    );

    // Query with incompatible version rejected (426).
    let bad_qry = query_metadata(
        &core,
        READ_RECEIPT_QUERY.into(),
        canonicalize_jcs_string(
            &json!({"intentKey": "missing-key-0001", "contractVersion": "99"}),
        )?,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (bad_qry.status, bad_qry.code.as_str()),
        (426, "aifina.bank.unsupported_import_version")
    );

    close(core).await?;
    assert_eq!(count_rows(&dir, &org)?, (0, 0, init_receipts));
    let core = open().await?;

    // 2. Online profile: capabilities show worker available.
    let caps_online: Value = BANK_CONNECTOR
        .scope(
            proxy.clone(),
            (callbacks!(query, core))(CAPABILITIES_VIEW, json!({})),
        )
        .await?;
    assert_eq!(caps_online["bankWorkerAvailable"], true);
    assert_eq!(
        caps_online["commands"][REQUEST_SYNC_COMMAND]["available"],
        true
    );

    // Foreign-period worker reply is rejected with zero movements written.
    gateway.return_wrong_period.store(true, SeqCst);
    let wrong_period_call = aifina_testkit::document_scenario::Call::new(
        REQUEST_SYNC_COMMAND,
        "bridge-sync-wrong-period",
        json!({
            "connectionId": CONN,
            "account20": ACCOUNT_20,
            "period": { "start": DAY, "end": DAY },
            "contractVersion": "2"
        }),
    );
    let err = BANK_CONNECTOR
        .scope(
            proxy.clone(),
            dispatch_command(&core, envelope(&org, wrong_period_call)?),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "aifina.bank.invalid_request");

    // Valid worker reply stages R and U for review with ZERO auto-applied movements.
    gateway.return_wrong_period.store(false, SeqCst);
    let sync_intent_key = "bridge-sync-z111-valid";
    let sync_payload = json!({
        "connectionId": CONN,
        "account20": ACCOUNT_20,
        "period": { "start": DAY, "end": DAY },
        "contractVersion": "2"
    });
    let sync_receipt = BANK_CONNECTOR
        .scope(
            proxy.clone(),
            dispatch_command(
                &core,
                envelope(
                    &org,
                    aifina_testkit::document_scenario::Call::new(
                        REQUEST_SYNC_COMMAND,
                        sync_intent_key,
                        sync_payload.clone(),
                    ),
                )?,
            ),
        )
        .await
        .map_err(|e| format!("step valid_sync: {e}"))?;
    assert!(!sync_receipt.idempotency_replayed);
    let calls_after_sync = gateway.calls.load(SeqCst);
    assert_eq!(calls_after_sync, 2);

    // 3. Restart bridge; verify zero auto-applied movements and recover ONLY via lookup_by_intent.
    close(core).await?;
    assert_eq!(count_rows(&dir, &org)?.1, 0);
    let restart_start = Instant::now();
    let core = open().await?;
    let sync_request_key = format!("metadata-contract-{sync_intent_key}");
    let found: Value = (callbacks!(query, core))(
        LOOKUP_BY_INTENT_QUERY,
        json!({ "intentKey": sync_request_key, "contractVersion": "2" }),
    )
    .await?;
    let recovery_ms = restart_start.elapsed().as_millis();
    assert_eq!(found["status"], "DONE");
    assert_eq!(found["mode"], "REVIEW_ONLY");
    assert_eq!(found["stageStatus"], "PARSED_AWAITING_REVIEW");
    assert_eq!(
        found["attempt"]["accounts"][0]["items"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(gateway.calls.load(SeqCst), calls_after_sync);

    // Replay same command with identical payload returns existing receipt; modified body yields 409.
    let replay = BANK_CONNECTOR
        .scope(
            proxy.clone(),
            dispatch_command(
                &core,
                envelope(
                    &org,
                    aifina_testkit::document_scenario::Call::new(
                        REQUEST_SYNC_COMMAND,
                        sync_intent_key,
                        sync_payload,
                    ),
                )?,
            ),
        )
        .await
        .map_err(|e| format!("step replay: {e}"))?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, sync_receipt.cmd_receipt_id);
    assert_eq!(gateway.calls.load(SeqCst), calls_after_sync);

    let conflict_err = BANK_CONNECTOR
        .scope(
            proxy.clone(),
            dispatch_command(
                &core,
                envelope(
                    &org,
                    aifina_testkit::document_scenario::Call::new(
                        REQUEST_SYNC_COMMAND,
                        sync_intent_key,
                        json!({
                            "connectionId": CONN,
                            "account20": ACCOUNT_20,
                            "period": { "start": "2026-12-22", "end": "2026-12-22" },
                            "contractVersion": "2"
                        }),
                    ),
                )?,
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (conflict_err.status, conflict_err.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // 4. Atomic accept of R and U -> 2 durable movements + receipt lookup by key.
    let accept_intent_key = "bridge-accept-z119-ru";
    let accept_payload = json!({
        "connectionId": CONN,
        "accountId": account_id,
        "period": { "start": DAY, "end": DAY },
        "sourceSha256": "a".repeat(64),
        "intentKey": accept_intent_key,
        "expectedPreviewVersion": 1,
        "isPartialSource": false,
        "entries": [
            entry_json("ext-r-1", SBP_R, "Rent payment R", 0),
            entry_json("ext-u-2", SBP_U, "One-off service U", 1)
        ],
        "selectedIndices": [0, 1],
        "lineReasons": {},
        "unknownAccounts": [],
        "requestedCoverage": "COMPLETE",
        "acceptedAtMs": 1_766_275_200_000_i64,
        "acceptEnabled": true,
        "contractVersion": "2"
    });
    let accept_receipt = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                ACCEPT_COMMAND,
                accept_intent_key,
                accept_payload.clone(),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("step accept: {e}"))?;
    assert!(!accept_receipt.idempotency_replayed);

    // 5. Rollback posture: disable v2 write announcement; historical lookup & receipt stay readable.
    close(core).await?;
    let (_jobs_after_accept, txs_after_accept, receipts_after_accept) = count_rows(&dir, &org)?;
    assert_eq!(txs_after_accept, 2);
    let core = open().await?;
    let rollback = ImportContractPolicy::v2_enabled().rollback_disable_v2_announcement();

    let caps_rb: Value = BANK_IMPORT_POLICY
        .scope(
            rollback.clone(),
            (callbacks!(query, core))(CAPABILITIES_VIEW, json!({})),
        )
        .await?;
    assert_eq!(caps_rb["announcedVersions"], json!([]));
    assert_eq!(caps_rb["lastConfirmedVersion"], "2");
    assert_eq!(caps_rb["fileImportAvailable"], false);
    assert_eq!(
        caps_rb["queries"][READ_RECEIPT_QUERY]["readOnlyHistorical"],
        true
    );
    assert_eq!(caps_rb["queries"][READ_RECEIPT_QUERY]["available"], true);

    let rb_write = BANK_IMPORT_POLICY
        .scope(
            rollback.clone(),
            dispatch_command(
                &core,
                envelope(
                    &org,
                    aifina_testkit::document_scenario::Call::new(
                        ACCEPT_COMMAND,
                        "bridge-accept-after-rollback",
                        accept_payload,
                    ),
                )?,
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (rb_write.status, rb_write.code.as_str()),
        (409, "aifina.bank.import_version_disabled")
    );

    let rb_receipt: Value = BANK_IMPORT_POLICY
        .scope(
            rollback.clone(),
            (callbacks!(query, core))(
                READ_RECEIPT_QUERY,
                json!({ "intentKey": accept_intent_key, "contractVersion": "2" }),
            ),
        )
        .await?;
    assert_eq!(rb_receipt["contractVersion"], "2");
    assert_eq!(rb_receipt["lastConfirmedVersion"], 2);
    assert_eq!(rb_receipt["addedIds"].as_array().map(Vec::len), Some(2));
    assert_eq!(rb_receipt["report"]["addedCount"], 2);

    let rb_attempt: Value = BANK_IMPORT_POLICY
        .scope(
            rollback,
            (callbacks!(query, core))(
                LOOKUP_BY_INTENT_QUERY,
                json!({ "intentKey": sync_request_key, "contractVersion": "2" }),
            ),
        )
        .await?;
    assert_eq!(rb_attempt["status"], "DONE");
    assert_eq!(rb_attempt["stageStatus"], "PARSED_AWAITING_REVIEW");

    eprintln!(
        "BANK_IMPORT_BRIDGE_METRICS={}",
        json!({
            "recoveryMs": recovery_ms,
            "txsAfterAccept": txs_after_accept,
            "egressCalls": gateway.calls.load(SeqCst),
            "receiptAddedCount": rb_receipt["report"]["addedCount"],
            "lastConfirmedVersion": rb_receipt["lastConfirmedVersion"],
        })
    );

    close(core).await?;
    assert_eq!(count_rows(&dir, &org)?.1, txs_after_accept);
    assert_eq!(count_rows(&dir, &org)?.2, receipts_after_accept);
    Ok(())
}
