//! Live encrypted SQLite3MC integration test for `J08b`:
//! local bridge v2 `CloseConfirmationV2` execution via `execute_confirmed_month_close_sqlite`,
//! `Z160` (`intentKey` mismatch, incompatible `schemaVersion`, actor mismatch, `p7 -> p8` policy
//! drift, blocking finding despite `MC-36` warning ack), `Z161` budget variance `-4000000`,
//! `Z164` idempotent replay across restart and tampered body refusal, `core.action_result.read`
//! guards, and `Z166` rollback write-gate disabling.
#![forbid(unsafe_code)]

use std::time::Instant;

use aifina_client_bridge::{api::*, with_client_version, with_month_close_write_enabled};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid, SessionId, TenantCtx,
    TenantId, WireMoney, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseConfirmationV2,
};
use aifina_ledger::domain::month_close::precheck::PrecheckReport;
use aifina_ledger::domain::month_close::readiness::{
    MandatorySourcePorts, ReadinessAggregationInput, ReadinessPermissions, WarningAcknowledgement,
};
use aifina_store_sqlite::adapters::month_close::{
    apply_month_close_history_migration, compute_close_financial_fingerprint_sqlite,
    compute_close_readiness_sqlite, query as query_mc,
};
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
const PERIOD: &str = "2026-03";
const AS_OF: &str = "2026-03-31";
const NOW_MS: i64 = 1_774_958_400_000;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn denied<T>(r: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Res<ProblemDetailsDto> {
    let e = r.err().ok_or("expected error")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(e)
}

fn standalone_ctx(org: &OrgId) -> Res<TenantCtx> {
    let suffix = &org.as_str()[4..];
    Ok(TenantCtx {
        tenant_id: TenantId::parse(&format!("{}_{suffix}", TenantId::PREFIX))?,
        org_id: org.clone(),
        actor_id: ActorId::parse(&format!("{}_{suffix}", ActorId::PREFIX))?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse(&format!("{}_{suffix}", SessionId::PREFIX))?,
        active_role_id: "standalone_owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn build_v2_confirmation(
    store_dir: &std::path::Path,
    ctx: &TenantCtx,
    intent_key: &str,
    policy_version: &str,
    audit_reason: &str,
    acks: Vec<WarningAcknowledgement>,
) -> Res<(CloseConfirmationV2, String)> {
    let (fp, digest) = with_encrypted_conn(store_dir, |conn| {
        let fp = compute_close_financial_fingerprint_sqlite(
            conn,
            ctx,
            BookScope::Rsbu,
            PERIOD,
            false,
            Some(1),
            NOW_MS,
        )
        .map_err(|e| format!("fp: {e:?}"))?;
        let pre_val = query_mc(
            conn,
            ctx,
            MonthCloseQuery::Preflight {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD.into(),
            },
        )
        .map_err(|e| format!("preflight: {e:?}"))?;
        let ledger_precheck: PrecheckReport =
            serde_json::from_value(pre_val).map_err(|e| e.to_string())?;
        let perms = ReadinessPermissions {
            can_view: true,
            can_acknowledge_warning: true,
            can_run_close: true,
        };
        let agg = compute_close_readiness_sqlite(
            conn,
            ctx,
            ReadinessAggregationInput {
                org_id: ctx.org_id.as_str(),
                book_code: BookScope::Rsbu,
                posting_period: PERIOD,
                policy_version,
                snapshot_version: "S1",
                as_of_date: AS_OF,
                ledger_precheck,
                include_copilot_translation: false,
                copilot_findings: Vec::new(),
                copilot_source_error: None,
                legacy_unversioned_findings: Vec::new(),
                sources: MandatorySourcePorts {
                    required_external_providers: &[],
                    max_pages: 4,
                    evaluated_at_ms: NOW_MS,
                    max_receipt_age_secs: 3600,
                    ..Default::default()
                },
                acknowledgements: acks.clone(),
                extra_exceptions: Vec::new(),
                permissions: perms,
            },
            Some(1),
            NOW_MS,
        )
        .map_err(|e| format!("readiness: {e:?}"))?;
        Ok((fp, agg.readiness.snapshot_digest))
    })?;
    let conf = CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.into(),
        intent_key: intent_key.into(),
        org_id: ctx.org_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        book_code: BookScope::Rsbu,
        posting_period: PERIOD.into(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: policy_version.into(),
        expected_predecessor_run_id: None,
        budget: BudgetSliceRef {
            budget_version: "v1".into(),
            plan_amount: WireMoney::new(10_000_000, CurrencyCode::RUB),
            actual_amount: WireMoney::new(6_000_000, CurrencyCode::RUB),
        },
        readiness_snapshot_digest: digest.clone(),
        financial_fingerprint: fp,
        warning_acknowledgements: acks,
        audit_reason: Some(audit_reason.into()),
    };
    Ok((conf, digest))
}

fn set_setting(store_dir: &std::path::Path, org: &OrgId, key: &str, val: &str) -> Res {
    let id = PrefixedUlid::generate("set")?.to_string();
    with_encrypted_conn(store_dir, |conn| {
        conn.execute(
            "INSERT INTO org_setting (id, org_id, created_at, key, value, value_type, declaration_version, updated_at) \
             VALUES (?1, ?2, 1000, ?3, ?4, 'string', 1, 1000) \
             ON CONFLICT (org_id, key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![&id, org.as_str(), key, val],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })?;
    Ok(())
}

fn stage_data_json(dir_id: &str, art_id: &str, missing_schedules: Vec<&str>) -> Value {
    let mut obj = json!({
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
    });
    if !missing_schedules.is_empty() {
        obj["precheck"] = json!({ "missingObjectSchedules": missing_schedules });
    }
    obj
}

#[tokio::test]
async fn j08b_local_bridge_month_close_receipt_replay_revocation_and_rollback() -> Res {
    let (root, dir, seal, org, init) = initialize().await.map_err(|e| e.to_string())?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);

    let store_dir = root.path().join("store");
    let ctx = standalone_ctx(&org)?;
    let dir_id = PrefixedUlid::generate("dir")?.to_string();
    let art_id = PrefixedUlid::generate("art")?.to_string();
    with_encrypted_conn(&store_dir, |conn| {
        apply_month_close_history_migration(conn).map_err(|e| e.to_string())?;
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
             VALUES (?1,'RSBU',?2,'OPEN',1,'usr_01J00000000000000000000001',1000)",
            params![org.as_str(), PERIOD],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })?;
    set_setting(&store_dir, &org, "ledger.month_close.policy_version", "p7")?;
    set_setting(
        &store_dir,
        &org,
        "ledger.month_close.snapshot_version",
        "S1",
    )?;

    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await?;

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
                json!({ "effectiveOn": AS_OF, "elections": close_elections_json() }),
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
                "mc-local-inputs-block-01",
                json!({
                    "bookCode": "RSBU",
                    "postingPeriod": PERIOD,
                    "stageData": stage_data_json(&dir_id, &art_id, vec!["sched-mc34-block"]),
                }),
            ),
        )?,
    )
    .await?;

    // Z160: v2 intentKey mismatch rejected before write TX (0 runs).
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
                        "postingPeriod": PERIOD,
                    }),
                ),
            )?,
        )
        .await,
        422,
        "aifina.ledger.intent_key_mismatch",
    )?;

    // Z160: incompatible schemaVersion "1" rejected before write TX (0 runs).
    let incompatible = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.run",
                "mc-local-close-v1-01",
                json!({ "schemaVersion": "1", "bookCode": "RSBU", "postingPeriod": PERIOD }),
            ),
        )?,
    )
    .await
    .err()
    .ok_or("expected incompatible version error")?;
    assert_eq!(incompatible.status, 422, "{incompatible:?}");

    // Z160: blocking finding (MC-34) stops close even when warning MC-36 is acknowledged.
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let blk_key = "mc-local-close-blk-01";
    let (mut blk_conf, blk_digest) = build_v2_confirmation(
        &store_dir,
        &ctx,
        &format!("metadata-contract-{blk_key}"),
        "p7",
        "blocked MC-34 finding",
        Vec::new(),
    )?;
    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await?;
    // Without ack: blocking MC-34 stops close with 409 readiness_blocked.
    let blk_err = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.run",
                blk_key,
                serde_json::to_value(&blk_conf)?,
            ),
        )?,
    )
    .await
    .err()
    .ok_or("expected blocking refusal")?;
    assert_eq!(
        (blk_err.status, blk_err.code.as_str()),
        (409, "aifina.ledger.readiness_blocked"),
        "{blk_err:?}"
    );

    // With warning ack for absent MC-36: rejected with 404 (cannot fabricate/bypass blocker).
    blk_conf.warning_acknowledgements = vec![WarningAcknowledgement {
        exception_id: "MC-36".into(),
        author_id: ctx.actor_id.to_string(),
        policy_version: "p7".into(),
        snapshot_digest: blk_digest,
        reason: "accepted warning does not bypass blocker".into(),
        recorded_at_ms: NOW_MS,
    }];
    let blk_ack_err = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.run",
                "mc-local-close-blk-ack-01",
                serde_json::to_value(&{
                    let mut c = blk_conf.clone();
                    c.intent_key = "metadata-contract-mc-local-close-blk-ack-01".into();
                    c
                })?,
            ),
        )?,
    )
    .await
    .err()
    .ok_or("expected unknown warning ack refusal")?;
    assert_eq!(blk_ack_err.status, 404, "{blk_ack_err:?}");

    // Clear blocking finding for Z160 policy/actor checks and Z161 real v2 close.
    dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.inputs.set",
                "mc-local-inputs-clean-01",
                json!({
                    "bookCode": "RSBU",
                    "postingPeriod": PERIOD,
                    "stageData": stage_data_json(&dir_id, &art_id, Vec::new()),
                }),
            ),
        )?,
    )
    .await?;

    // Z160: actor mismatch rejected with 403 (0 runs), policy drift p7 -> p8 -> 409, then prepare clean C1.
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let actor_key = "mc-local-close-actor-01";
    let (mut actor_conf, _) = build_v2_confirmation(
        &store_dir,
        &ctx,
        &format!("metadata-contract-{actor_key}"),
        "p7",
        "actor check",
        Vec::new(),
    )?;
    actor_conf.actor_id = "usr_01J00000000000000000000999".into();

    let stale_key = "mc-local-close-stale-01";
    let (stale_conf, _) = build_v2_confirmation(
        &store_dir,
        &ctx,
        &format!("metadata-contract-{stale_key}"),
        "p7",
        "stale p7",
        Vec::new(),
    )?;

    let close_key = "mc-local-close-c1-0001";
    let full_close_key = format!("metadata-contract-{close_key}");
    let (c1, _) = build_v2_confirmation(
        &store_dir,
        &ctx,
        &full_close_key,
        "p7",
        "J08b local confirmed close v2",
        Vec::new(),
    )?;

    let (c2_after_rb, _) = build_v2_confirmation(
        &store_dir,
        &ctx,
        "metadata-contract-mc-local-close-new-0002",
        "p7",
        "after rollback",
        Vec::new(),
    )?;

    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await?;

    let actor_err = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.run",
                actor_key,
                serde_json::to_value(&actor_conf)?,
            ),
        )?,
    )
    .await
    .err()
    .ok_or("expected actor mismatch 403")?;
    assert_eq!(actor_err.status, 403, "{actor_err:?}");

    // Flip policy_version p7 -> p8 across restart to verify stale confirmation returns 409.
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    set_setting(&store_dir, &org, "ledger.month_close.policy_version", "p8")?;
    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await?;
    let stale_err = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.run",
                stale_key,
                serde_json::to_value(&stale_conf)?,
            ),
        )?,
    )
    .await
    .err()
    .ok_or("expected policy drift 409")?;
    assert_eq!(stale_err.status, 409, "{stale_err:?}");

    // Restore policy_version p7 across restart for clean C1 execution.
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    set_setting(&store_dir, &org, "ledger.month_close.policy_version", "p7")?;
    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await?;

    let runs_before: Value = serde_json::from_str(
        &query_metadata(
            &core,
            "fin.month_close_run".into(),
            json!({ "bookCode": "RSBU", "postingPeriod": PERIOD }).to_string(),
        )
        .await?,
    )?;
    assert_eq!(runs_before["runs"].as_array().map(Vec::len), Some(0));

    // Z161: Real v2 CloseConfirmationV2 executes via execute_confirmed_month_close_sqlite.
    let close_payload = serde_json::to_value(&c1)?;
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

    // Lost reply retry returns identical receipt with idempotency_replayed = true.
    let rec2 = dispatch_command(
        &core,
        envelope(
            &org,
            Call::new("ledger.month_close.run", close_key, close_payload.clone()),
        )?,
    )
    .await?;
    let replay_secs = t0.elapsed().as_secs_f64();
    eprintln!("J08b local_v2_commit_and_replay_s={replay_secs:.6}");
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

    // Restart encrypted SQLite3MC host and verify persisted CloseReceiptV2, replay, B38 recovery, and SemanticQuery.
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    let stored_result: String = with_encrypted_conn(&store_dir, |conn| {
        conn.query_row(
            "SELECT result_jcs FROM local_cmd_receipt WHERE org_id = ?1 AND idempotency_key = ?2",
            params![org.as_str(), &full_close_key],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    })?;
    let data1: Value = serde_json::from_str(&stored_result)?;
    assert_eq!(data1["schemaVersion"], json!("2"));
    assert_eq!(data1["originConfirmed"], json!(true));
    assert_eq!(data1["closeRunId"], json!(close_run_id));
    assert_eq!(data1["outcome"], json!("EXECUTED_FRESH"));
    assert_eq!(data1["budgetVariance"]["minor"], json!("-4000000"));
    assert_eq!(data1["policyVersion"], json!("p7"));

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
    // Note: rollback gate is checked AFTER replay, and intentKey mismatch is rejected BEFORE write TX.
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
                        serde_json::to_value(&c2_after_rb)?,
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
            json!({ "bookCode": "RSBU", "postingPeriod": PERIOD }).to_string(),
        )
        .await?,
    )?;
    assert_eq!(runs_after["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(runs_after["runs"][0]["id"], json!(close_run_id));
    assert_eq!(runs_after["runs"][0]["originStatus"], json!("CONFIRMED_V2"));
    assert_eq!(
        runs_after["runs"][0]["budgetVariance"]["minor"],
        json!("-4000000")
    );

    let preflight_raw = query_metadata(
        &core,
        "fin.month_close_preflight".into(),
        json!({ "bookCode": "RSBU", "postingPeriod": PERIOD }).to_string(),
    )
    .await?;
    let preflight: Value = serde_json::from_str(&preflight_raw)?;
    assert_eq!(preflight["postingPeriod"], json!(PERIOD));

    Ok(())
}
