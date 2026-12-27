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
    ActorId, CommandReceiptId, OrgId, PaymentId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::proxyma::Proxyma;
use aifina_treasury::statement_import::{
    ACCEPT_COMMAND, CANCEL_COMMAND, ImportContractPolicy, LOOKUP_BY_INTENT_QUERY,
    READ_RECEIPT_QUERY, REQUEST_SYNC_COMMAND, STAGE_FILE_COMMAND,
};
use bank_lease::{CONN, Check};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use journal_host::*;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use std::time::Instant;

const PASSWORD: &str = "StoreTesting#2026!";
const ACCOUNT_20: &str = "40702810400000000001";
const UNKNOWN_ACCOUNT_20: &str = "40702810400000009999";
const DAY: &str = "2026-12-21";
const WRONG_DAY: &str = "2026-12-20";
const SBP_R: &str = "A1000000000000000000000000000001";
const SBP_U: &str = "A1000000000000000000000000000002";
const CAPABILITIES_VIEW: &str = "bank.statements.capabilities";

struct StatementGateway {
    calls: AtomicUsize,
    period_date: String,
    return_wrong_period: std::sync::atomic::AtomicBool,
    on_before_reply: Mutex<Option<Box<dyn Fn() -> Result<(), String> + Send>>>,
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
            let hook = self.on_before_reply.lock().ok().and_then(|mut g| g.take());
            if let Some(hook) = hook {
                hook().map_err(|e| ProblemDetails::from_code("aifina.bank.upstream", e))?;
            }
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

fn with_encrypted_conn_ro<R>(
    store_dir: &std::path::Path,
    f: impl FnOnce(&aifina_store_sqlite::rusqlite::Connection) -> Result<R, String>,
) -> Result<R, String> {
    let ks = aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile::read_from_file(
        &store_dir.join("standalone.aifina.keystore"),
    )
    .map_err(|e| e.to_string())?;
    let bundle = ks
        .unlock_with_master_password(PASSWORD.as_bytes())
        .map_err(|e| e.to_string())?;
    let dek = bundle.dek_zeroizing();
    let (conn, _lock) = aifina_store_sqlite::standalone_db_opener::open_hardened_connection(
        &store_dir.join("standalone.aifina"),
        &dek,
        true,
        aifina_store_sqlite::standalone_db_opener::SyncProfile::Normal,
        aifina_store_sqlite::standalone_db_opener::DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    f(&conn)
}

fn bump_connection_generation_concurrently(
    store_dir: &std::path::Path,
    org_id: &str,
    conn_id: &str,
) -> Result<(), String> {
    let ks = aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile::read_from_file(
        &store_dir.join("standalone.aifina.keystore"),
    )
    .map_err(|e| e.to_string())?;
    let bundle = ks
        .unlock_with_master_password(PASSWORD.as_bytes())
        .map_err(|e| e.to_string())?;
    let dek = bundle.dek_zeroizing();
    let mut key_hex = String::with_capacity(64);
    for b in dek.iter() {
        use std::fmt::Write as _;
        let _ = write!(&mut key_hex, "{b:02x}");
    }
    let db_path = store_dir.join("standalone.aifina.db");
    let target = if db_path.exists() {
        db_path
    } else {
        store_dir.join("standalone.aifina")
    };
    let conn =
        aifina_store_sqlite::rusqlite::Connection::open(target).map_err(|e| e.to_string())?;
    conn.execute_batch(&format!(
        "PRAGMA cipher = 'chacha20'; PRAGMA legacy = 0; PRAGMA key = 'raw:hex:{key_hex}'; PRAGMA busy_timeout = 5000;"
    ))
    .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE bnk_connection SET token_generation = token_generation + 1 WHERE org_id=?1 AND id=?2",
        [org_id, conn_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn count_rows(dir: &str, org: &aifina_core::OrgId) -> Result<(i64, i64, i64), String> {
    with_encrypted_conn_ro(dir.as_ref(), |db| {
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

fn count_extended(dir: &str, org: &aifina_core::OrgId) -> Result<(i64, i64, i64), String> {
    with_encrypted_conn_ro(dir.as_ref(), |db| {
        let imports: i64 = db
            .query_row(
                "SELECT count(*) FROM bnk_statement_import WHERE org_id=?1",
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
        let entries: i64 = db
            .query_row(
                "SELECT count(*) FROM fin_journal_entry WHERE org_id=?1",
                [org.as_str()],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok((imports, txs, entries))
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
        on_before_reply: Mutex::new(None),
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
        true
    );
    assert_eq!(caps_offline["commands"][CANCEL_COMMAND]["available"], true);

    // Write permission checks: org mismatch on dispatch_command and read-only role on shared authorize().
    let mut wrong_org_env = envelope(
        &org,
        aifina_testkit::document_scenario::Call::new(
            ACCEPT_COMMAND,
            "bridge-accept-wrong-org",
            json!({ "contractVersion": "2" }),
        ),
    )?;
    wrong_org_env.org_id = OrgId::generate().to_string();
    let org_err = dispatch_command(&core, wrong_org_env).await.unwrap_err();
    assert_eq!(
        (org_err.status, org_err.code.as_str()),
        (403, "aifina.auth.org_mismatch")
    );

    let ro_ctx: TenantCtx = serde_json::from_value(json!({
        "tenantId": format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]),
        "orgId": org,
        "actorId": ActorId::generate(),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": "cfo",
        "policyEpoch": 1,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": false
    }))?;
    let ro_err = aifina_store_sqlite::adapters::tax::authorize(
        &ro_ctx,
        aifina_treasury::adapters::bank::command_ability(ACCEPT_COMMAND),
        true,
    )
    .unwrap_err();
    assert_eq!(
        (ro_err.status, ro_err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    let mut owner_ctx = ro_ctx;
    owner_ctx.active_role_id = "standalone_owner".to_owned();
    assert!(
        aifina_store_sqlite::adapters::tax::authorize(
            &owner_ctx,
            aifina_treasury::adapters::bank::command_ability(ACCEPT_COMMAND),
            true,
        )
        .is_ok()
    );

    // Z109: Real STAGE_FILE_COMMAND + corrupted container + supersedes + CANCEL_COMMAND via dispatch_command.
    let z109_file = format!(
        "1CClientBankExchange\nКодировка=UTF-8\n\
СекцияРасчСчет\nРасчСчет={ACCOUNT_20}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=420000.00\nКонечныйОстаток=280000.00\nКонецРасчСчет\n\
СекцияДокумент=Платежное поручение\nНомер=1\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticLessor\nНазначениеПлатежа=Rent R\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=2\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticLessor\nНазначениеПлатежа=Service U\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=3\nДата=21.12.2026\nСумма=1000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticBadDate\nНазначениеПлатежа=Broken\nДатаСписано=99.13.2026\nКонецДокумента\n\
СекцияРасчСчет\nРасчСчет={UNKNOWN_ACCOUNT_20}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=100.00\nКонечныйОстаток=100.00\nКонецРасчСчет\n\
КонецФайла\n"
    );
    let stage_receipt = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                STAGE_FILE_COMMAND,
                "bridge-stage-z109-v1",
                json!({
                    "connectionId": CONN,
                    "format": "CLIENT_BANK",
                    "period": { "start": DAY, "end": DAY },
                    "fileBase64": STANDARD.encode(&z109_file),
                    "intentKey": "bridge-z109-v1",
                    "contractVersion": "2"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("step z109 stage v1: {e}"))?;
    assert!(!stage_receipt.aggregate_id.is_empty());
    assert_eq!(count_extended(&dir, &org)?, (0, 0, 0));

    let z109_read: Value = (callbacks!(query, core))(
        LOOKUP_BY_INTENT_QUERY,
        json!({ "intentKey": "bridge-z109-v1", "contractVersion": "2" }),
    )
    .await?;
    let v1_id = z109_read["aggregateId"]
        .as_str()
        .ok_or("missing z109 v1 aggregateId")?
        .to_owned();
    let z109_accounts = z109_read["attempt"]["accounts"]
        .as_array()
        .ok_or("missing z109 accounts")?;
    let acc_s = z109_accounts
        .iter()
        .find(|a| a["account20"] == ACCOUNT_20)
        .ok_or("missing known account S")?;
    let acc_x = z109_accounts
        .iter()
        .find(|a| a["account20"] == UNKNOWN_ACCOUNT_20)
        .ok_or("missing unknown account X")?;
    assert_eq!(acc_s["coverage"], "PARTIAL");
    assert_eq!(
        acc_s["totalsByCurrency"]["RUB"]["newOutflow"]["minor"],
        "14000000"
    );
    assert_eq!(acc_s["items"].as_array().map(Vec::len), Some(3));
    assert_eq!(acc_s["items"][2]["disposition"], "REJECTED");
    assert_eq!(acc_s["items"][2]["reasonCode"], "invalid_booking_date");
    assert_eq!(acc_x["unknownAccount"], true);
    assert_eq!(z109_read["lineErrors"].as_array().map(Vec::len), Some(1));

    // Corrupted container rejected as whole file with zero rows.
    let broken_err = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                STAGE_FILE_COMMAND,
                "bridge-stage-z109-broken",
                json!({
                    "connectionId": CONN,
                    "format": "CLIENT_BANK",
                    "period": { "start": DAY, "end": DAY },
                    "fileBase64": STANDARD.encode("NOT A BANK FILE"),
                    "intentKey": "bridge-z109-broken",
                    "contractVersion": "2"
                }),
            ),
        )?,
    )
    .await
    .unwrap_err();
    assert_eq!(broken_err.status, 422);
    assert_eq!(count_extended(&dir, &org)?, (0, 0, 0));

    // Corrected source links to v1 via supersedesIntentKey (sourceVersion=2) and cancels cleanly.
    let z109_fixed = format!(
        "1CClientBankExchange\nКодировка=UTF-8\n\
СекцияРасчСчет\nРасчСчет={ACCOUNT_20}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=420000.00\nКонечныйОстаток=280000.00\nКонецРасчСчет\n\
СекцияДокумент=Платежное поручение\nНомер=1\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticLessor\nНазначениеПлатежа=Rent R\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=2\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACCOUNT_20}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=SyntheticLessor\nНазначениеПлатежа=Service U\nДатаСписано=21.12.2026\nКонецДокумента\n\
КонецФайла\n"
    );
    let _stage_v2 = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                STAGE_FILE_COMMAND,
                "bridge-stage-z109-v2",
                json!({
                    "connectionId": CONN,
                    "format": "CLIENT_BANK",
                    "period": { "start": DAY, "end": DAY },
                    "fileBase64": STANDARD.encode(&z109_fixed),
                    "intentKey": "bridge-z109-v2",
                    "supersedesIntentKey": "bridge-z109-v1",
                    "contractVersion": "2"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("step z109 stage v2: {e}"))?;
    let v2_read: Value = (callbacks!(query, core))(
        LOOKUP_BY_INTENT_QUERY,
        json!({ "intentKey": "bridge-z109-v2", "contractVersion": "2" }),
    )
    .await?;
    assert_eq!(v2_read["sourceVersion"], 2);
    assert_eq!(v2_read["supersedesAttemptId"], v1_id);
    assert_eq!(v2_read["attempt"]["accounts"][0]["coverage"], "COMPLETE");

    // Cancel preview through real bridge CANCEL_COMMAND (with contractVersion="2" stripped cleanly).
    let cancel_receipt = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                CANCEL_COMMAND,
                "bridge-cancel-z109-v2",
                json!({ "intentKey": "bridge-z109-v2", "contractVersion": "2" }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("step z109 cancel: {e}"))?;
    assert!(!cancel_receipt.aggregate_id.is_empty());
    let cancelled_read: Value = (callbacks!(query, core))(
        LOOKUP_BY_INTENT_QUERY,
        json!({ "intentKey": "bridge-z109-v2", "contractVersion": "2" }),
    )
    .await?;
    assert_eq!(cancelled_read["status"], "CANCELLED");
    assert_eq!(count_extended(&dir, &org)?, (0, 0, 0));

    // Re-opening file selection after cancel succeeds with zero auto-applied movements.
    let _reopen_stage = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                STAGE_FILE_COMMAND,
                "bridge-stage-z109-reopen",
                json!({
                    "connectionId": CONN,
                    "format": "CLIENT_BANK",
                    "period": { "start": DAY, "end": DAY },
                    "fileBase64": STANDARD.encode(&z109_fixed),
                    "intentKey": "bridge-z109-reopen",
                    "contractVersion": "2"
                }),
            ),
        )?,
    )
    .await
    .map_err(|e| format!("step z109 reopen: {e}"))?;
    assert_eq!(count_extended(&dir, &org)?, (0, 0, 0));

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

    let receipts_after_z109 = count_rows(&dir, &org)?.2;
    assert!(receipts_after_z109 >= init_receipts + 4);
    close(core).await?;
    assert_eq!(count_extended(&dir, &org)?, (0, 0, 0));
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

    // Z111: Late response from previous connection generation (token_generation bumped mid-flight)
    // is fenced out with zero movements written and job never marked DONE.
    gateway.return_wrong_period.store(false, SeqCst);
    let dir_for_hook = dir.clone();
    let org_for_hook = org.clone();
    if let Ok(mut guard) = gateway.on_before_reply.lock() {
        *guard = Some(Box::new(move || {
            bump_connection_generation_concurrently(
                dir_for_hook.as_ref(),
                org_for_hook.as_str(),
                CONN,
            )
        }));
    }
    let stale_sync_intent = "bridge-sync-z111-stale-gen";
    let _stale_sync_receipt = BANK_CONNECTOR
        .scope(
            proxy.clone(),
            dispatch_command(
                &core,
                envelope(
                    &org,
                    aifina_testkit::document_scenario::Call::new(
                        REQUEST_SYNC_COMMAND,
                        stale_sync_intent,
                        json!({
                            "connectionId": CONN,
                            "account20": ACCOUNT_20,
                            "period": { "start": DAY, "end": DAY },
                            "contractVersion": "2"
                        }),
                    ),
                )?,
            ),
        )
        .await
        .map_err(|e| format!("step stale_sync: {e}"))?;
    let stale_job_state: String = with_encrypted_conn_ro(dir.as_ref(), |db| {
        db.query_row(
            "SELECT state FROM bnk_sync_job WHERE org_id=?1 AND request_key=?2",
            [
                org.as_str(),
                &format!("metadata-contract-{stale_sync_intent}"),
            ],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    })?;
    assert_ne!(stale_job_state, "DONE");
    assert_eq!(count_rows(&dir, &org)?.1, 0);

    // Valid worker reply stages R and U for review with ZERO auto-applied movements.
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
    assert_eq!(calls_after_sync, 3);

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

    // 4. Z119: Stale preview version rejected before write, then atomic accept R+U,
    //    exact replay, body conflict (409), and stale version after commit (409).
    let accept_intent_key = "bridge-accept-z119-ru";
    let mut stale_payload = json!({
        "connectionId": CONN,
        "accountId": account_id,
        "period": { "start": DAY, "end": DAY },
        "sourceSha256": "a".repeat(64),
        "intentKey": "bridge-accept-stale-before",
        "expectedPreviewVersion": 99,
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
    let stale_err = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                ACCEPT_COMMAND,
                "bridge-accept-stale-before",
                stale_payload.clone(),
            ),
        )?,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (stale_err.status, stale_err.code.as_str()),
        (409, "aifina.bank.stale_preview")
    );
    assert_eq!(count_rows(&dir, &org)?.1, 0);

    stale_payload["intentKey"] = json!(accept_intent_key);
    stale_payload["expectedPreviewVersion"] = json!(1);
    let accept_payload = stale_payload;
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
    assert!(!accept_receipt.aggregate_id.is_empty());

    // Exact replay returns the committed receipt without duplicating movements.
    let accept_replay = dispatch_command(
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
    .map_err(|e| format!("step accept replay: {e}"))?;
    assert!(accept_replay.idempotency_replayed);
    assert_eq!(accept_replay.cmd_receipt_id, accept_receipt.cmd_receipt_id);
    assert_eq!(count_rows(&dir, &org)?.1, 2);

    // Body change under the same idempotency key is rejected (409).
    let mut conflict_payload = accept_payload.clone();
    conflict_payload["selectedIndices"] = json!([0]);
    let accept_conflict = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                ACCEPT_COMMAND,
                accept_intent_key,
                conflict_payload,
            ),
        )?,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (accept_conflict.status, accept_conflict.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );
    assert_eq!(count_rows(&dir, &org)?.1, 2);

    // New key with outdated expectedPreviewVersion=1 after commit is rejected (409 stale_preview).
    let mut stale_after = accept_payload.clone();
    stale_after["intentKey"] = json!("bridge-accept-stale-after");
    let stale_after_err = dispatch_command(
        &core,
        envelope(
            &org,
            aifina_testkit::document_scenario::Call::new(
                ACCEPT_COMMAND,
                "bridge-accept-stale-after",
                stale_after,
            ),
        )?,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (stale_after_err.status, stale_after_err.code.as_str()),
        (409, "aifina.bank.stale_preview")
    );
    assert_eq!(count_rows(&dir, &org)?.1, 2);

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
    let rb_cancel = BANK_IMPORT_POLICY
        .scope(
            rollback.clone(),
            dispatch_command(
                &core,
                envelope(
                    &org,
                    aifina_testkit::document_scenario::Call::new(
                        CANCEL_COMMAND,
                        "bridge-cancel-after-rollback",
                        json!({ "intentKey": "bridge-z109-v1", "contractVersion": "2" }),
                    ),
                )?,
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (rb_cancel.status, rb_cancel.code.as_str()),
        (409, "aifina.bank.import_version_disabled")
    );
    assert_eq!(caps_rb["commands"][CANCEL_COMMAND]["available"], false);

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
