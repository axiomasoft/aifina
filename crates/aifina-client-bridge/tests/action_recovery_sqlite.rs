//! B46a: B38 financial-action-result v1 recovery, restart, binding, and compatibility on SQLite3MC.
#![forbid(unsafe_code)]
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(unused_macros, reason = "Reuse shared encrypted local host bootstrap")]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[expect(dead_code, reason = "Required by payment_delivery fixture")]
#[expect(
    clippy::duplicate_mod,
    reason = "treasury_commitments keeps bank_catalog private"
)]
#[path = "../../aifina-api/tests/support/bank_catalog.rs"]
mod bank_catalog;
#[expect(dead_code, reason = "Reuse validated unsigned payment order fixture")]
#[expect(
    clippy::duplicate_mod,
    reason = "treasury_commitments keeps bank_day private"
)]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[expect(dead_code, reason = "Reuse treasury catalog SQL helper")]
#[path = "../../aifina-api/tests/support/treasury_catalog.rs"]
mod catalog;
#[expect(dead_code, reason = "Reuse scoped beneficiary registry fixture")]
#[expect(
    clippy::duplicate_mod,
    reason = "treasury_commitments keeps payment_delivery private"
)]
#[path = "../../aifina-api/tests/support/payment_delivery.rs"]
mod delivery;
#[expect(
    dead_code,
    reason = "Reuse treasury seed helpers for Z130 budget setup"
)]
#[path = "../../aifina-api/tests/support/treasury_commitments.rs"]
mod scenario;
#[path = "support/transaction_inspection.rs"]
mod transaction_inspection;

use aifina_client_bridge::{api::*, with_client_version};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::engines::bank::treasury_requests::*;
use aifina_testkit::document_scenario::Call;
use catalog::*;
use journal_host::*;
use scenario::*;
use serde_json::{Value, json};
use std::time::Instant;
use transaction_inspection::inspect;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PASSWORD: &str = "StoreTesting#2026!";

fn denied<T>(r: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Check<ProblemDetailsDto> {
    let e = r.err().ok_or("expected error")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(e)
}

fn assert_b38_envelope_shape(val: &Value) -> Check {
    assert_eq!(val["contractVersion"], json!("1"));
    assert_eq!(val["envelopeKind"], json!("action_result"));
    assert_eq!(val["placement"], json!("local_sqlite3mc"));
    assert_eq!(val["action"], json!("read_by_key"));
    let digest = val["intentDigest"].as_str().ok_or("missing intentDigest")?;
    assert!(
        digest.starts_with("sha256:") && digest.len() == 71,
        "{digest}"
    );
    // Strict no-float check across all numeric/money fields.
    for key in ["availableBefore", "over", "reservedAfter", "reservedDelta"] {
        if let Some(m) = val.get(key) {
            assert!(m["minor"].is_string(), "{key}.minor must be decimal string");
            assert!(m["currency"].is_string(), "{key}.currency must be string");
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b46a_z130_z137_z147_z155_action_recovery_and_compatibility_on_sqlite3mc() -> Check {
    let (root, dir, seal, org, init) = initialize().await?;
    let tenant: TenantId = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]).parse()?;
    let close = async |core| -> Check {
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        Ok(())
    };
    close(init.core).await?;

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

    let (sql, install) = seed(&org, false)?;
    inspect(&dir, |db| {
        db.execute(CURRENCY, [])?;
        db.execute_batch(&org_sql(&org, &tenant))?;
        db.execute_batch(&sql)?;
        Ok(())
    })?;

    let registry = root.path().join("registry");
    evidence(&registry, &org, true)?;

    let send_treasury = async |core: &_, actor: u64, call: Call| -> Check<_> {
        Ok(AUTHORIZATION
            .scope(
                auth(actor),
                PREFLIGHT_DIR.scope(
                    registry.to_owned(),
                    dispatch_command(core, envelope(&org, call)?),
                ),
            )
            .await)
    };

    let core = open().await?;
    dispatch_command(&core, envelope(&org, install)?).await?;

    // Z130 setup: limit 10_000_000, reserved 9_000_000 via prior approved request, new request 2_000_000 (Signal).
    let signal_lim = "lim_01J00000000000000000000090";
    let art_rent = "art_01J00000000000000000000001";
    let payee = aifina_testkit::vat_scenario::fixtures::BUYER_PARTY;
    let acct = bank_day::BANK;
    let dest = delivery::DEST;

    let lim_call = Call::new(
        MANAGE,
        "z130-limit-setup-001",
        json!({
            "id": signal_lim,
            "limit": {"minor": "10000000", "currency": "RUB"},
            "directionId": MAIN,
            "articleId": art_rent,
            "periodMonth": "2026-04",
            "policy": "SIGNAL"
        }),
    );
    send_treasury(&core, 0, lim_call).await??;

    // Seed initial 9_000_000 reservation directly so budget balance is exact 1_000_000 available.
    close(core).await?;
    inspect(&dir, |db| {
        db.execute(
            "UPDATE trs_bdds_limit SET reserved_minor = 9000000 WHERE org_id = ?1 AND id = ?2",
            [org.as_str(), signal_lim],
        )?;
        Ok(())
    })?;
    let core = open().await?;

    let q1_id = pay(130);
    let mut q1_form = bank_day::order(true).body["form"].take();
    q1_form["amount"] = json!({"minor": "2000000", "currency": "RUB"});
    q1_form["orderId"] = json!(q1_id);
    q1_form["documentNumber"] = json!("130");
    let create_q1 = Call::new(
        CREATE,
        "z130-create-q1-0001",
        json!({
            "id": q1_id,
            "limitId": signal_lim,
            "payerAccountId": acct,
            "payeeId": payee,
            "payeeAccount": dest,
            "plannedDay": "2026-04-14",
            "statutoryPriority21": 5,
            "priorityBucket": 2,
            "amount": {"minor": "2000000", "currency": "RUB"},
            "form": q1_form
        }),
    );
    send_treasury(&core, 0, create_q1).await??;

    // Dispatch Z130 approve with independent actor, capture receiptId, then SIMULATE dropped response.
    let approve_q1_call = Call::new(
        APPROVE,
        "att_z130_approve_q1_01",
        json!({
            "id": q1_id,
            "resourceId": q1_id,
            "bankAccount": dest,
            "amount": {"minor": "2000000", "currency": "RUB"}
        }),
    );
    let q1_attempt_key = approve_q1_call.idempotency.as_str();
    let lost_receipt = send_treasury(&core, 130, approve_q1_call.clone()).await??;
    let expected_receipt_id = lost_receipt.cmd_receipt_id.clone();
    drop(lost_receipt); // Response lost before UI display!

    // Full bridge restart (shutdown + reopen encrypted SQLite3MC).
    close(core).await?;
    let t0 = Instant::now();
    let core = open().await?;

    // Z130 recovery via standard query_metadata("core.action_result.read", ...).
    let raw_recovered = query_metadata(
        &core,
        "core.action_result.read".into(),
        canonicalize_jcs_string(&json!({"attemptKey": q1_attempt_key}))?,
    )
    .await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    let recovered: Value = serde_json::from_str(&raw_recovered)?;
    assert_b38_envelope_shape(&recovered)?;
    assert_eq!(recovered["receiptId"], json!(expected_receipt_id));
    assert_eq!(recovered["objectId"], json!(q1_id));
    assert_eq!(recovered["result"], json!("reserved"));
    assert_eq!(recovered["effects"], json!(1));
    assert_eq!(recovered["idempotencyReplayed"], json!(true));
    assert_eq!(recovered["orderState"], json!("draft"));
    assert_eq!(recovered["paymentState"], json!("unconfirmed"));
    assert_eq!(
        recovered["availableBefore"],
        json!({"minor": "1000000", "currency": "RUB"})
    );
    assert_eq!(
        recovered["over"],
        json!({"minor": "1000000", "currency": "RUB"})
    );
    assert_eq!(
        recovered["reservedAfter"],
        json!({"minor": "11000000", "currency": "RUB"})
    );
    // Offline profile explicitly notes standalone role and absent external services.
    let notes = recovered["notes"].as_str().ok_or("missing notes")?;
    assert!(
        notes.contains("role=standalone_owner(no_rbac_role)"),
        "{notes}"
    );
    assert!(notes.contains("bank:absent"), "{notes}");
    assert!(notes.contains("ukep:absent"), "{notes}");
    eprintln!("Z130_RECOVERY_SECS={recovery_secs:.6}");
    assert!(recovery_secs < 10.0, "recovery took {recovery_secs:.3}s");

    // Replay same key yields identical single receipt and 1 effect (no duplicate order or debit).
    let replay = send_treasury(&core, 130, approve_q1_call.clone()).await??;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, expected_receipt_id);
    close(core).await?;
    inspect(&dir, |db| {
        let receipt_cnt: i64 = db.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
            [org.as_str(), q1_attempt_key],
            |r| r.get(0),
        )?;
        let order_cnt: i64 = db.query_row(
            "SELECT count(*) FROM bnk_payment_order_58n WHERE org_id=?1 AND id=?2",
            [org.as_str(), &q1_id],
            |r| r.get(0),
        )?;
        let job_cnt: i64 = db.query_row(
            "SELECT count(*) FROM bnk_sync_job WHERE org_id=?1 AND job_kind='DRAFT'",
            [org.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!((receipt_cnt, order_cnt, job_cnt), (1, 1, 0));
        Ok(())
    })?;
    let core = open().await?;

    // Z137 offline: missing external bank connector fails closed with 503 and zero jobs.
    let z137_key = "att_z137_human_push_01";
    let push_env = envelope(
        &org,
        Call::new(
            "bank.push_payment_order_draft",
            z137_key,
            json!({"orderId": q1_id, "payeeAccount20": dest, "amount": {"minor": "2000000", "currency": "RUB"}, "approvalIssuedAt": jiff::Timestamp::now().as_second()}),
        ),
    )?;
    // Without actor_proof -> 403 ai_execution_forbidden.
    denied(
        dispatch_command(&core, push_env).await,
        403,
        "aifina.auth.ai_execution_forbidden",
    )?;

    // Seed a simulated uncertain bank draft job + receipt to verify unknown_outcome -> external_rejected recovery.
    let z137_receipt = CommandReceiptId::generate().to_string();
    let z137_job_id = "job_01J000000000000000000000J1";
    let z137_order = pay(137);
    let (_, _, _, base_ctx_res) = core.settlement_ports();
    let base_ctx = base_ctx_res?;
    close(core).await?;
    inspect(&dir, |db| {
        db.execute(
            "INSERT INTO bnk_payment_order_58n(
                id, org_id, account_id, payee_party_id, order_kind, document_number, document_date,
                amount_minor, currency_code, state, purpose_24, payee_account, payee_bic,
                payer_status_101, payer_kpp_102, payee_kpp_103, kbk_104, municipality_105, uin_22,
                order_jcs, external_draft_id, bank_signoff_url
             )
             SELECT ?2, org_id, account_id, payee_party_id, order_kind, '137', document_date,
                    amount_minor, currency_code, 'VALIDATED', purpose_24, payee_account, payee_bic,
                    payer_status_101, payer_kpp_102, payee_kpp_103, kbk_104, municipality_105, uin_22,
                    order_jcs, NULL, NULL
             FROM bnk_payment_order_58n WHERE org_id=?1 AND id=?3",
            [org.as_str(), &z137_order, &q1_id],
        )?;
        db.execute(
            "INSERT INTO bnk_sync_job(org_id,id,connection_id,request_key,job_kind,request_jcs,state,dispatch_until_ms)
             SELECT o.org_id, ?2, a.connection_id, ?3, 'DRAFT', o.order_jcs, 'DISPATCHING', 12345
             FROM bnk_payment_order_58n o
             JOIN bnk_account a ON a.org_id=o.org_id AND a.id=o.account_id
             WHERE o.org_id=?1 AND o.id=?4",
            [org.as_str(), z137_job_id, z137_key, &z137_order],
        )?;
        db.execute(
            "INSERT INTO local_cmd_receipt(org_id,idempotency_key,cmd_receipt_id,aggregate_id,expected_version,new_version,command_type,payload_jcs,committed_at_utc_ms,result_jcs)
             VALUES(?1,?2,?3,?4,NULL,1,'bank.push_payment_order_draft','{}',100,'{\"status\":\"QUEUED\"}')",
            [org.as_str(), z137_key, &z137_receipt, &z137_order],
        )?;
        Ok(())
    })?;
    let core = open().await?;
    let z137_uncertain: Value = serde_json::from_str(
        &query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(&json!({"attemptKey": z137_key}))?,
        )
        .await?,
    )?;
    assert_b38_envelope_shape(&z137_uncertain)?;
    assert_eq!(z137_uncertain["result"], json!("unknown_outcome"));
    assert_eq!(z137_uncertain["orderState"], json!("queued"));
    assert_eq!(z137_uncertain["paymentState"], json!("unconfirmed"));
    assert_eq!(z137_uncertain["cancelAllowed"], json!(false));
    assert_eq!(z137_uncertain["retryAllowed"], json!(false));
    assert_eq!(z137_uncertain["jobId"], json!(z137_job_id));

    // Exported draft awaits human signing in bank: still unconfirmed payment, cancel/retry closed.
    close(core).await?;
    inspect(&dir, |db| {
        db.execute(
            "UPDATE bnk_sync_job SET state='DONE' WHERE org_id=?1 AND id=?2",
            [org.as_str(), z137_job_id],
        )?;
        db.execute(
            "UPDATE bnk_payment_order_58n
             SET state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
                 external_draft_id='external-137',
                 bank_signoff_url='https://bank.invalid/sign/137'
             WHERE org_id=?1 AND id=?2",
            [org.as_str(), &z137_order],
        )?;
        Ok(())
    })?;
    let core = open().await?;
    let z137_exported: Value = serde_json::from_str(
        &query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(&json!({"attemptKey": z137_key}))?,
        )
        .await?,
    )?;
    assert_eq!(z137_exported["result"], json!("queued"));
    assert_eq!(z137_exported["orderState"], json!("queued"));
    assert_eq!(z137_exported["paymentState"], json!("unconfirmed"));
    assert_eq!(z137_exported["cancelAllowed"], json!(false));
    assert_eq!(z137_exported["retryAllowed"], json!(false));

    // Z147: missing key (404), body/action mismatch (409), revoked policy_epoch/role/org/session (403).
    denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(&json!({"attemptKey": "att_missing_key_000001"}))?,
        )
        .await,
        404,
        "aifina.action_result.not_found",
    )?;
    denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(&json!({
                "attemptKey": q1_attempt_key,
                "action": "bank.push_payment_order_draft"
            }))?,
        )
        .await,
        409,
        "aifina.idempotency.payload_mismatch",
    )?;
    denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(&json!({
                "attemptKey": q1_attempt_key,
                "intentDigest": format!("sha256:{}", "0".repeat(64))
            }))?,
        )
        .await,
        409,
        "aifina.idempotency.payload_mismatch",
    )?;

    // Revoked policy_epoch (1 -> 2) hides receipt completely (no financial fields).
    let mut revoked_ctx = base_ctx.clone();
    revoked_ctx.policy_epoch = 2;
    let err_revoked = denied(
        core.query_action_result_for_ctx(
            &revoked_ctx,
            &canonicalize_jcs_string(&json!({"attemptKey": q1_attempt_key}))?,
        )
        .await,
        403,
        "aifina.auth.permission_revoked",
    )?;
    assert!(!err_revoked.detail.contains("11000000"));
    assert!(!err_revoked.detail.contains("2000000"));

    // Changed role -> 403 permission_denied.
    let mut role_ctx = base_ctx.clone();
    role_ctx.active_role_id = "assistant".into();
    role_ctx.actor_kind = ActorKind::Ai;
    denied(
        core.query_action_result_for_ctx(
            &role_ctx,
            &canonicalize_jcs_string(&json!({"attemptKey": q1_attempt_key}))?,
        )
        .await,
        403,
        "aifina.auth.permission_denied",
    )?;

    // Session non-transferability check when caller asserts a different sessionId.
    let other_session = SessionId::generate();
    denied(
        core.query_action_result_for_ctx(
            &base_ctx,
            &canonicalize_jcs_string(&json!({
                "attemptKey": q1_attempt_key,
                "expectedSessionId": other_session.as_str()
            }))?,
        )
        .await,
        403,
        "aifina.auth.session_mismatch",
    )?;

    // Foreign org / tenant -> 403 access_denied.
    let mut foreign_ctx: TenantCtx = base_ctx.clone();
    foreign_ctx.org_id = OrgId::generate();
    foreign_ctx.tenant_id = TenantId::generate();
    foreign_ctx.actor_id = ActorId::generate();
    denied(
        core.query_action_result_for_ctx(
            &foreign_ctx,
            &canonicalize_jcs_string(&json!({"attemptKey": q1_attempt_key}))?,
        )
        .await,
        403,
        "aifina.authz.access_denied",
    )?;

    // Z155: client/core compatibility matrix across restart.
    // Old compatible client (0.9) cannot write (426 with readPath hint), CAN read prior receipt!
    let old_write_err = denied(
        with_client_version(
            "0.9",
            dispatch_command(
                &core,
                envelope(
                    &org,
                    Call::new(
                        "org.direction.create",
                        "att_z155_old_write_01",
                        json!({"id": "dir_01J00000000000000000000099", "name": "Blocked"}),
                    ),
                )?,
            ),
        )
        .await,
        426,
        "aifina.contract.incompatible_version",
    )?;
    assert!(
        old_write_err
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("core.action_result.read"))
    );
    let old_read: Value = serde_json::from_str(
        &query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(
                &json!({"attemptKey": q1_attempt_key, "clientVersion": "0.9"}),
            )?,
        )
        .await?,
    )?;
    assert_b38_envelope_shape(&old_read)?;
    assert_eq!(old_read["receiptId"], json!(expected_receipt_id));
    assert_eq!(
        old_read["compatibility"]["mode"],
        json!("old_client_new_core")
    );
    assert_eq!(old_read["compatibility"]["writeAllowed"], json!(false));
    assert_eq!(old_read["compatibility"]["readAllowed"], json!(true));

    // Incompatible client (0.1-legacy) cannot write OR read (426, zero financial details).
    let incompat_write = denied(
        with_client_version(
            "0.1-legacy",
            dispatch_command(
                &core,
                envelope(
                    &org,
                    Call::new(
                        "org.direction.create",
                        "att_z155_incompat_wr_1",
                        json!({"id": "dir_01J00000000000000000000098", "name": "Blocked"}),
                    ),
                )?,
            ),
        )
        .await,
        426,
        "aifina.contract.incompatible_version",
    )?;
    assert!(!incompat_write.detail.contains("11000000"));
    let incompat_read = denied(
        query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(&json!({
                "attemptKey": q1_attempt_key,
                "clientVersion": "0.1-legacy"
            }))?,
        )
        .await,
        426,
        "aifina.contract.incompatible_version",
    )?;
    assert!(!incompat_read.detail.contains("11000000"));
    assert!(
        incompat_read
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("core.action_result.read"))
    );

    close(core).await?;

    // Final DB verification: Z130 journal & confirmed effect intact, zero writes from 0.9 / 0.1-legacy.
    inspect(&dir, |db| {
        let dir_cnt: i64 = db.query_row(
            "SELECT count(*) FROM ref_direction WHERE org_id=?1 AND name='Blocked'",
            [org.as_str()],
            |r| r.get(0),
        )?;
        let q1_cnt: i64 = db.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
            [org.as_str(), q1_attempt_key],
            |r| r.get(0),
        )?;
        assert_eq!((dir_cnt, q1_cnt), (0, 1));
        Ok(())
    })?;
    Ok(())
}
