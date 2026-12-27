//! Real PostgreSQL 19 `FORCE RLS` integration tests for `0020` TKS receipt history,
//! interrupted/repeated upgrade, legacy non-fabrication, Z177 conflict/discrepancy,
//! Z178 R2/R3 isolation, WORM immutability, and multi-org RLS isolation (`J25b`).
#![forbid(unsafe_code)]

#[expect(
    dead_code,
    reason = "reused PG19 testcontainer helper exposes src_db for multi-db cloning tests"
)]
#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;

use std::time::Instant;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_store_pg::{
    TenantPrologueCtx,
    adapters::ru_tks::{
        apply_ru_tks_receipt_history_migration,
        receipt_history::{
            DiscrepancyInput, ReceiptEventInput, ReceiptEventWriteOutcome, list_discrepancies,
            list_receipt_events, load_effective_docflow, record_discrepancy, record_receipt_event,
        },
    },
    begin_read_tx, begin_write_tx,
};
use pg_databases::TestDatabases;
use sqlx::{AssertSqlSafe, PgPool, postgres::PgPoolOptions};
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT_A: &str = "ten_01J000000000000000000000A1";
const TENANT_B: &str = "ten_01J000000000000000000000B2";
const JUR_ID: &str = "jur_01J00000000000000000000001";
const PKG_ID: &str = "pkg_01J00000000000000000000001";
const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA_D: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SHA_E: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn ulid(prefix: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 26, 0, n)?)
}

fn org_id(n: u64) -> OrgId {
    OrgId::from_parts(26, 0, n)
}

fn tenant_ctx(org: &OrgId, tenant: &str, actor: ActorId) -> Res<TenantCtx> {
    Ok(TenantCtx {
        org_id: org.clone(),
        tenant_id: TenantId::parse(tenant)?,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "builtin.chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn prologue(ctx: &TenantCtx) -> TenantPrologueCtx {
    TenantPrologueCtx {
        org_id: ctx.org_id.to_string(),
        tenant_id: ctx.tenant_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        active_persona: ctx.active_role_id.clone(),
        visible_direction_ids: ctx.visible_direction_ids.clone(),
        read_sensitive: ctx.read_sensitive,
        sandbox: false,
        placement_epoch: 1,
    }
}

async fn setup_db(db_name: &'static str) -> Res<(PgPool, PgPool)> {
    let dbs = TestDatabases::create("aifina_j25b_pg", db_name, None, async |pool| {
        apply_dp_ddl(pool).await?;
        let tks_ddl =
            aifina_schema_gen::ru_tks_tables::upgrade_sql(true).map_err(|e| e.to_string())?;
        sqlx::raw_sql(AssertSqlSafe(tks_ddl))
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| format!("create test pg19 db: {e}"))?;
    let admin = dbs.superuser(db_name).await?;
    let runtime = PgPoolOptions::new()
        .max_connections(4)
        .connect(&dbs.dsn(db_name, "aifina_runtime", "aifina_rt_pw"))
        .await?;
    Ok((admin, runtime))
}

async fn seed_global_tax_refs(admin: &PgPool) -> Res {
    sqlx::query(
        "INSERT INTO public.tax_jurisdiction (id, parent_id, iso_code, level, name, authority_code, currency_code, valid_from, valid_to)
         VALUES ($1, NULL, 'ZZ', 'COUNTRY', 'Synthetic Test Jurisdiction', '7701', 'RUB', '2026-01-01', NULL)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(JUR_ID)
    .execute(admin)
    .await?;
    sqlx::query(
        "INSERT INTO public.regc_package (id, created_at, version, channel, scope, content_schema_version, signature_meta, manifest_hash, pack_kind)
         VALUES ($1, 1700000000000, '1.0.0', 'stable', 'tax', 1, '{}', $2, 'STATUTORY')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(PKG_ID)
    .bind(SHA_A)
    .execute(admin)
    .await?;
    Ok(())
}

async fn seed_org_tax_and_submission(
    admin: &PgPool,
    org: &OrgId,
    tenant: &str,
    seq: u64,
    snapshot_ids: &[(&str, &str)],
) -> Res<(String, String)> {
    seed_pg_org_and_accounts(admin, tenant, org.as_str(), 1, "ACTIVE", false)
        .await
        .map_err(|e| format!("seed org: {e}"))?;
    let mut tx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    let pack_id = ulid("tax", seq * 100 + 1)?.to_string();
    let regime_id = ulid("tax", seq * 100 + 2)?.to_string();
    let unit_id = ulid("tax", seq * 100 + 3)?.to_string();
    sqlx::query(
        "INSERT INTO public.tax_pack_install (id, tenant_id, org_id, pack_code, jurisdiction_id, semver, content_sha256, signature_ed25519, plugin_abi_version, status, installed_at_ms, activated_at_ms, package_id, manifest_jcs, pack_data_jcs, module_bytes, pack_bytes, trust_state_jcs)
         VALUES ($1,$2,$3,'TESTPACK',$4,'1.0.0',$5,'sig',NULL,'ACTIVE',1700000000000,1700000000000,$6,'{}','{}',NULL,$7,'{}')",
    )
    .bind(&pack_id)
    .bind(tenant)
    .bind(org.as_str())
    .bind(JUR_ID)
    .bind(SHA_A)
    .bind(PKG_ID)
    .bind(vec![1u8; 4])
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.tax_regime (id, created_at, code, name_i18n, payer_kinds, experiment_until, freeze_until, compatible_with, org_id, pack_install_id, jurisdiction_id, name, tax_family, accounting_basis, deduction_mode, filing_cadence, valid_from, valid_to, recorded_at_ms, superseded_at_ms, superseded_by_id, config_json)
         VALUES ($1,1700000000000,'TESTREG','{}','[]',NULL,NULL,'[]',$2,$3,$4,'Test Regime','TURNOVER_SIMPLIFIED','CASH','NONE','MONTHLY','2026-01-01',NULL,1700000000000,NULL,NULL,'{}'::jsonb)",
    )
    .bind(&regime_id)
    .bind(org.as_str())
    .bind(&pack_id)
    .bind(JUR_ID)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.tax_filing_unit (id, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, regime_id, tax_registration_no, reporting_currency, reporting_exponent, adapter_ref, effective_from, effective_to, recorded_at_ms, superseded_at_ms, superseded_by_id, coa_profile_ref)
         VALUES ($1,$2,$3,NULL,$4,$5,'7701000000','RUB',2,NULL,'2026-01-01',NULL,1700000000000,NULL,NULL,'default')",
    )
    .bind(&unit_id)
    .bind(tenant)
    .bind(org.as_str())
    .bind(JUR_ID)
    .bind(&regime_id)
    .execute(&mut *tx)
    .await?;
    for (snap_id, status) in snapshot_ids {
        sqlx::query(
            "INSERT INTO public.tax_return_snapshot (id, org_id, filing_unit_id, form_code, reporting_period, status, cel_critical_refusal_count, pack_id, pack_sha256, rule_snapshot_hash, regional_overlays_jcs, engine_version, xsd_sha256, cel_rules_sha256, knowledge_cutoff_at, input_snapshot_jcs, input_snapshot_sha256, base_snapshot_id, exported_stale_pack, pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)
             VALUES ($1,$2,$3,'1151001','2026-12',$4,0,$5,$6,$6,'{}','2.0.0',$6,$6,1700000000000,'{}',$6,NULL,false,NULL,NULL,NULL)",
        )
        .bind(*snap_id)
        .bind(org.as_str())
        .bind(&unit_id)
        .bind(*status)
        .bind(&pack_id)
        .bind(SHA_A)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok((pack_id, unit_id))
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture helper inserts one pre-upgrade submission and docflow pair"
)]
async fn insert_legacy_submission(
    admin: &PgPool,
    org: &OrgId,
    sub_id: &str,
    snap_id: &str,
    authority: &str,
    artifact_sha: &str,
    operator_flow_id: &str,
    state: &str,
    updated_at_ms: i64,
) -> Res {
    let mut tx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.ru_tax_submission_outbox (id, org_id, snapshot_id, fns_authority_code, form_knd, artifact_sha256, created_at_ms)
         VALUES ($1,$2,$3,$4,'1151001',$5,$6)",
    )
    .bind(sub_id)
    .bind(org.as_str())
    .bind(snap_id)
    .bind(authority)
    .bind(artifact_sha)
    .bind(updated_at_ms)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.ru_tks_docflow (id, org_id, submission_id, operator_name, operator_docflow_id, state, updated_at_ms)
         VALUES ($1,$2,$1,'ASTRAL_PLATFORM',$3,$4,$5)",
    )
    .bind(sub_id)
    .bind(org.as_str())
    .bind(operator_flow_id)
    .bind(state)
    .bind(updated_at_ms)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn pg19_tks_receipt_history_z177_z178_rls_and_recovery() -> Res {
    let t0 = Instant::now();
    let (admin, runtime) = setup_db("aifina_j25b_receipt_history").await?;
    seed_global_tax_refs(&admin).await?;

    let org_a = org_id(1);
    let org_b = org_id(2);
    let actor_a = ActorId::from_parts(1, 0, 10);
    let actor_b = ActorId::from_parts(1, 0, 20);
    let ctx_a = tenant_ctx(&org_a, TENANT_A, actor_a)?;
    let ctx_b = tenant_ctx(&org_b, TENANT_B, actor_b)?;

    let snap_r2 = ulid("tax", 201)?.to_string();
    let snap_r3 = ulid("tax", 202)?.to_string();
    let snap_b = ulid("tax", 301)?.to_string();
    let sub_legacy_acc = ulid("tax", 401)?.to_string();
    let sub_s2_rej = ulid("tax", 402)?.to_string();
    let sub_s2_acc = ulid("tax", 403)?.to_string();
    let sub_s3 = ulid("tax", 404)?.to_string();
    let sub_b = ulid("tax", 501)?.to_string();

    seed_org_tax_and_submission(
        &admin,
        &org_a,
        TENANT_A,
        1,
        &[
            (snap_r2.as_str(), "READY_FOR_SIGN"),
            (snap_r3.as_str(), "READY_FOR_SIGN"),
        ],
    )
    .await?;
    seed_org_tax_and_submission(
        &admin,
        &org_b,
        TENANT_B,
        2,
        &[(snap_b.as_str(), "READY_FOR_SIGN")],
    )
    .await?;

    // Seed pre-upgrade rows, including a legacy ACCEPTED row with NO evidence.
    insert_legacy_submission(
        &admin,
        &org_a,
        &sub_legacy_acc,
        &snap_r2,
        "7701",
        SHA_A,
        "flow-legacy-acc",
        "ACCEPTED",
        1_700_000_001_000,
    )
    .await?;
    insert_legacy_submission(
        &admin,
        &org_a,
        &sub_s2_rej,
        &snap_r2,
        "7701",
        SHA_B,
        "flow-z177-s2",
        "DELIVERED_OPERATOR",
        1_700_000_002_000,
    )
    .await?;
    insert_legacy_submission(
        &admin,
        &org_a,
        &sub_s2_acc,
        &snap_r2,
        "7701",
        SHA_C,
        "flow-z178-s2",
        "DELIVERED_OPERATOR",
        1_700_000_003_000,
    )
    .await?;
    insert_legacy_submission(
        &admin,
        &org_a,
        &sub_s3,
        &snap_r3,
        "7701",
        SHA_D,
        "flow-z178-s3",
        "QUEUED",
        1_700_000_004_000,
    )
    .await?;
    insert_legacy_submission(
        &admin,
        &org_b,
        &sub_b,
        &snap_b,
        "7702",
        SHA_E,
        "flow-org-b",
        "DELIVERED_OPERATOR",
        1_700_000_005_000,
    )
    .await?;

    // Interrupted migration must leave zero partial schema behind.
    let mig_sql = aifina_schema_gen::ru_tks_receipt_history_tables::upgrade_sql(true)?;
    let mut bad_tx = admin.begin().await?;
    sqlx::raw_sql(AssertSqlSafe(mig_sql))
        .execute(&mut *bad_tx)
        .await?;
    bad_tx.rollback().await?;
    let exists_after_abort: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ru_tks_receipt_event') IS NOT NULL")
            .fetch_one(&admin)
            .await?;
    assert!(
        !exists_after_abort,
        "rolled back migration must leave no table"
    );

    // Apply migration twice (idempotent backfill, zero duplicate rows).
    apply_ru_tks_receipt_history_migration(&admin).await?;
    apply_ru_tks_receipt_history_migration(&admin).await?;
    let recovery_secs = t0.elapsed().as_secs_f64();

    // Legacy ACCEPTED row without proof MUST NOT become confirmed acceptance.
    {
        let mut tx = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
        let eff = load_effective_docflow(tx.conn(), org_a.as_str(), &sub_legacy_acc)
            .await?
            .ok_or("missing legacy docflow in effective view")?;
        assert_eq!(eff.raw_state, "ACCEPTED");
        assert_eq!(eff.confirmed_terminal_stage, None);
        assert_eq!(eff.evidence_status, "UNVERIFIED_LEGACY");
        assert_eq!(eff.confirmed_event_count, 0);
        assert_eq!(eff.legacy_event_count, 1);
        tx.commit().await?;
    }

    // Z177: RECEIVED_FNS -> CLARIFICATION_REQUESTED -> REJECTED (duplicate, conflicting ACCEPTED).
    let ev_recv = ulid("tkr", 1)?.to_string();
    let ev_clar = ulid("tkr", 2)?.to_string();
    let ev_rej = ulid("tkr", 3)?.to_string();
    let ev_rej_dup = ulid("tkr", 4)?.to_string();
    let ev_conflict = ulid("tkr", 5)?.to_string();
    let ev_wrong_snap = ulid("tkr", 6)?.to_string();
    let disc_id = ulid("tkd", 1)?.to_string();
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        assert_eq!(
            record_receipt_event(
                tx.conn(),
                &ReceiptEventInput {
                    id: &ev_recv,
                    org_id: org_a.as_str(),
                    docflow_id: &sub_s2_rej,
                    submission_id: Some(&sub_s2_rej),
                    snapshot_id: Some(&snap_r2),
                    fns_authority_code: Some("7701"),
                    operator_name: "ASTRAL_PLATFORM",
                    operator_docflow_id: "flow-z177-s2",
                    message_id: "msg-received-fns",
                    stage: "RECEIVED_FNS",
                    evidence_status: "CONFIRMED_EVIDENCE",
                    schema_version: 2,
                    evidence_sha256: Some(SHA_A),
                    evidence_ref: Some("receipt://s2/received-fns"),
                    source_kind: Some("OPERATOR_POLL"),
                    reason_code: None,
                    occurred_at_ms: 1_700_000_010_000,
                    recorded_at_ms: 1_700_000_010_100,
                },
            )
            .await?,
            ReceiptEventWriteOutcome::Inserted
        );
        assert_eq!(
            record_receipt_event(
                tx.conn(),
                &ReceiptEventInput {
                    id: &ev_clar,
                    org_id: org_a.as_str(),
                    docflow_id: &sub_s2_rej,
                    submission_id: Some(&sub_s2_rej),
                    snapshot_id: Some(&snap_r2),
                    fns_authority_code: Some("7701"),
                    operator_name: "ASTRAL_PLATFORM",
                    operator_docflow_id: "flow-z177-s2",
                    message_id: "msg-clarification",
                    stage: "CLARIFICATION_REQUESTED",
                    evidence_status: "CONFIRMED_EVIDENCE",
                    schema_version: 2,
                    evidence_sha256: Some(SHA_B),
                    evidence_ref: Some("receipt://s2/clarification"),
                    source_kind: Some("OPERATOR_POLL"),
                    reason_code: Some("CLAR_01"),
                    occurred_at_ms: 1_700_000_020_000,
                    recorded_at_ms: 1_700_000_020_100,
                },
            )
            .await?,
            ReceiptEventWriteOutcome::Inserted
        );
        assert_eq!(
            record_receipt_event(
                tx.conn(),
                &ReceiptEventInput {
                    id: &ev_rej,
                    org_id: org_a.as_str(),
                    docflow_id: &sub_s2_rej,
                    submission_id: Some(&sub_s2_rej),
                    snapshot_id: Some(&snap_r2),
                    fns_authority_code: Some("7701"),
                    operator_name: "ASTRAL_PLATFORM",
                    operator_docflow_id: "flow-z177-s2",
                    message_id: "msg-rejected",
                    stage: "REJECTED",
                    evidence_status: "CONFIRMED_EVIDENCE",
                    schema_version: 2,
                    evidence_sha256: Some(SHA_C),
                    evidence_ref: Some("receipt://s2/rejected"),
                    source_kind: Some("OPERATOR_CALLBACK"),
                    reason_code: Some("ERR_FORMAT_42"),
                    occurred_at_ms: 1_700_000_030_000,
                    recorded_at_ms: 1_700_000_030_100,
                },
            )
            .await?,
            ReceiptEventWriteOutcome::Inserted
        );
        // Duplicate delivery of the exact same rejection must NOT double rows.
        assert_eq!(
            record_receipt_event(
                tx.conn(),
                &ReceiptEventInput {
                    id: &ev_rej_dup,
                    org_id: org_a.as_str(),
                    docflow_id: &sub_s2_rej,
                    submission_id: Some(&sub_s2_rej),
                    snapshot_id: Some(&snap_r2),
                    fns_authority_code: Some("7701"),
                    operator_name: "ASTRAL_PLATFORM",
                    operator_docflow_id: "flow-z177-s2",
                    message_id: "msg-rejected",
                    stage: "REJECTED",
                    evidence_status: "CONFIRMED_EVIDENCE",
                    schema_version: 2,
                    evidence_sha256: Some(SHA_C),
                    evidence_ref: Some("receipt://s2/rejected"),
                    source_kind: Some("OPERATOR_CALLBACK"),
                    reason_code: Some("ERR_FORMAT_42"),
                    occurred_at_ms: 1_700_000_030_000,
                    recorded_at_ms: 1_700_000_031_000,
                },
            )
            .await?,
            ReceiptEventWriteOutcome::DuplicateReplay {
                existing_id: ev_rej.clone()
            }
        );
        // Same message_id with altered payload reports DuplicatePayloadDiff.
        assert_eq!(
            record_receipt_event(
                tx.conn(),
                &ReceiptEventInput {
                    id: &ev_rej_dup,
                    org_id: org_a.as_str(),
                    docflow_id: &sub_s2_rej,
                    submission_id: Some(&sub_s2_rej),
                    snapshot_id: Some(&snap_r2),
                    fns_authority_code: Some("7701"),
                    operator_name: "ASTRAL_PLATFORM",
                    operator_docflow_id: "flow-z177-s2",
                    message_id: "msg-rejected",
                    stage: "ACCEPTED",
                    evidence_status: "CONFIRMED_EVIDENCE",
                    schema_version: 2,
                    evidence_sha256: Some(SHA_D),
                    evidence_ref: Some("receipt://s2/tampered"),
                    source_kind: Some("OPERATOR_CALLBACK"),
                    reason_code: None,
                    occurred_at_ms: 1_700_000_030_000,
                    recorded_at_ms: 1_700_000_032_000,
                },
            )
            .await?,
            ReceiptEventWriteOutcome::DuplicatePayloadDiff {
                existing_id: ev_rej.clone()
            }
        );
        tx.commit().await?;
    }

    // Contradictory terminal ACCEPTED (different message_id) must fail via ERR_TKS_TERMINAL_CONFLICT.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let err = record_receipt_event(
            tx.conn(),
            &ReceiptEventInput {
                id: &ev_conflict,
                org_id: org_a.as_str(),
                docflow_id: &sub_s2_rej,
                submission_id: Some(&sub_s2_rej),
                snapshot_id: Some(&snap_r2),
                fns_authority_code: Some("7701"),
                operator_name: "ASTRAL_PLATFORM",
                operator_docflow_id: "flow-z177-s2",
                message_id: "msg-conflicting-accepted",
                stage: "ACCEPTED",
                evidence_status: "CONFIRMED_EVIDENCE",
                schema_version: 2,
                evidence_sha256: Some(SHA_E),
                evidence_ref: Some("receipt://s2/conflict"),
                source_kind: Some("OPERATOR_CALLBACK"),
                reason_code: None,
                occurred_at_ms: 1_700_000_040_000,
                recorded_at_ms: 1_700_000_040_100,
            },
        )
        .await
        .expect_err("conflicting terminal must be rejected");
        assert!(
            err.to_string().contains("ERR_TKS_TERMINAL_CONFLICT"),
            "{err}"
        );
        tx.rollback().await?;
    }

    // Record discrepancy with original attempt key Q2.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        assert!(
            record_discrepancy(
                tx.conn(),
                &DiscrepancyInput {
                    id: &disc_id,
                    org_id: org_a.as_str(),
                    docflow_id: Some(&sub_s2_rej),
                    submission_id: Some(&sub_s2_rej),
                    original_attempt_key: Some("Q2"),
                    operator_name: "ASTRAL_PLATFORM",
                    operator_docflow_id: "flow-z177-s2",
                    message_id: "msg-conflicting-accepted",
                    discrepancy_kind: "CONFLICTING_TERMINAL",
                    existing_terminal_stage: Some("REJECTED"),
                    incoming_stage: "ACCEPTED",
                    incoming_evidence_sha256: Some(SHA_E),
                    detail: "Contradictory terminal ACCEPTED after REJECTED",
                    recorded_at_ms: 1_700_000_040_200,
                },
            )
            .await?
        );
        // Duplicate discrepancy insert is a no-op.
        assert!(
            !record_discrepancy(
                tx.conn(),
                &DiscrepancyInput {
                    id: &ulid("tkd", 2)?.to_string(),
                    org_id: org_a.as_str(),
                    docflow_id: Some(&sub_s2_rej),
                    submission_id: Some(&sub_s2_rej),
                    original_attempt_key: Some("Q2"),
                    operator_name: "ASTRAL_PLATFORM",
                    operator_docflow_id: "flow-z177-s2",
                    message_id: "msg-conflicting-accepted",
                    discrepancy_kind: "CONFLICTING_TERMINAL",
                    existing_terminal_stage: Some("REJECTED"),
                    incoming_stage: "ACCEPTED",
                    incoming_evidence_sha256: Some(SHA_E),
                    detail: "Contradictory terminal ACCEPTED after REJECTED",
                    recorded_at_ms: 1_700_000_040_300,
                },
            )
            .await?
        );
        tx.commit().await?;
    }

    // Z178: accept R2 (S2) separately from R3 (S3), and forbid cross-binding snapshot R3 onto S2.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        record_receipt_event(
            tx.conn(),
            &ReceiptEventInput {
                id: &ulid("tkr", 10)?.to_string(),
                org_id: org_a.as_str(),
                docflow_id: &sub_s2_acc,
                submission_id: Some(&sub_s2_acc),
                snapshot_id: Some(&snap_r2),
                fns_authority_code: Some("7701"),
                operator_name: "ASTRAL_PLATFORM",
                operator_docflow_id: "flow-z178-s2",
                message_id: "msg-s2-accepted",
                stage: "ACCEPTED",
                evidence_status: "CONFIRMED_EVIDENCE",
                schema_version: 2,
                evidence_sha256: Some(SHA_C),
                evidence_ref: Some("receipt://s2/accepted"),
                source_kind: Some("OPERATOR_POLL"),
                reason_code: None,
                occurred_at_ms: 1_700_000_050_000,
                recorded_at_ms: 1_700_000_050_100,
            },
        )
        .await?;
        record_receipt_event(
            tx.conn(),
            &ReceiptEventInput {
                id: &ulid("tkr", 11)?.to_string(),
                org_id: org_a.as_str(),
                docflow_id: &sub_s3,
                submission_id: Some(&sub_s3),
                snapshot_id: Some(&snap_r3),
                fns_authority_code: Some("7701"),
                operator_name: "ASTRAL_PLATFORM",
                operator_docflow_id: "flow-z178-s3",
                message_id: "msg-s3-accepted",
                stage: "ACCEPTED",
                evidence_status: "CONFIRMED_EVIDENCE",
                schema_version: 2,
                evidence_sha256: Some(SHA_D),
                evidence_ref: Some("receipt://s3/accepted"),
                source_kind: Some("OPERATOR_POLL"),
                reason_code: None,
                occurred_at_ms: 1_700_000_060_000,
                recorded_at_ms: 1_700_000_060_100,
            },
        )
        .await?;
        tx.commit().await?;
    }
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let err = record_receipt_event(
            tx.conn(),
            &ReceiptEventInput {
                id: &ev_wrong_snap,
                org_id: org_a.as_str(),
                docflow_id: &sub_s2_acc,
                submission_id: Some(&sub_s2_acc),
                snapshot_id: Some(&snap_r3),
                fns_authority_code: Some("7701"),
                operator_name: "ASTRAL_PLATFORM",
                operator_docflow_id: "flow-z178-s2",
                message_id: "msg-wrong-snapshot",
                stage: "RECEIVED_FNS",
                evidence_status: "CONFIRMED_EVIDENCE",
                schema_version: 2,
                evidence_sha256: Some(SHA_E),
                evidence_ref: Some("receipt://s2/wrong-snap"),
                source_kind: Some("OPERATOR_POLL"),
                reason_code: None,
                occurred_at_ms: 1_700_000_070_000,
                recorded_at_ms: 1_700_000_070_100,
            },
        )
        .await
        .expect_err("snapshot mismatch must be rejected");
        assert!(
            err.to_string()
                .contains("ERR_TKS_SUBMISSION_SNAPSHOT_MISMATCH"),
            "{err}"
        );
        tx.rollback().await?;
    }

    // Verify full ordered sequence and replay read for Org A.
    {
        let mut tx = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
        let events = list_receipt_events(tx.conn(), org_a.as_str(), &sub_s2_rej).await?;
        assert_eq!(events.len(), 4); // 1 legacy backfill + 3 confirmed
        assert_eq!(
            events.iter().map(|e| e.stage.as_str()).collect::<Vec<_>>(),
            vec![
                "DELIVERED_OPERATOR",
                "RECEIVED_FNS",
                "CLARIFICATION_REQUESTED",
                "REJECTED"
            ]
        );
        let eff = load_effective_docflow(tx.conn(), org_a.as_str(), &sub_s2_rej)
            .await?
            .ok_or("missing s2 eff")?;
        assert_eq!(eff.confirmed_terminal_stage.as_deref(), Some("REJECTED"));
        assert_eq!(eff.confirmed_event_count, 3);
        assert_eq!(eff.legacy_event_count, 1);
        assert_eq!(eff.discrepancy_count, 1);
        assert_eq!(eff.raw_state, "DELIVERED_OPERATOR"); // legacy row untouched
        let discs = list_discrepancies(tx.conn(), org_a.as_str(), &sub_s2_rej).await?;
        assert_eq!(discs.len(), 1);
        assert_eq!(discs[0].original_attempt_key.as_deref(), Some("Q2"));

        // Separate R2 and R3 effective rows stay independent.
        let r2_eff = load_effective_docflow(tx.conn(), org_a.as_str(), &sub_s2_acc)
            .await?
            .ok_or("missing r2 eff")?;
        let r3_eff = load_effective_docflow(tx.conn(), org_a.as_str(), &sub_s3)
            .await?
            .ok_or("missing r3 eff")?;
        assert_eq!(r2_eff.snapshot_id.as_deref(), Some(snap_r2.as_str()));
        assert_eq!(r3_eff.snapshot_id.as_deref(), Some(snap_r3.as_str()));
        assert_eq!(r2_eff.confirmed_terminal_stage.as_deref(), Some("ACCEPTED"));
        assert_eq!(r3_eff.confirmed_terminal_stage.as_deref(), Some("ACCEPTED"));
        tx.commit().await?;
    }

    // Paired FORCE RLS: Org B cannot read Org A's events or discrepancies.
    {
        let mut tx = begin_read_tx(&runtime, &prologue(&ctx_b)).await?;
        assert!(
            list_receipt_events(tx.conn(), org_a.as_str(), &sub_s2_rej)
                .await?
                .is_empty()
        );
        assert!(
            list_discrepancies(tx.conn(), org_a.as_str(), &sub_s2_rej)
                .await?
                .is_empty()
        );
        assert!(
            load_effective_docflow(tx.conn(), org_a.as_str(), &sub_s2_rej)
                .await?
                .is_none()
        );
        let b_eff = load_effective_docflow(tx.conn(), org_b.as_str(), &sub_b)
            .await?
            .ok_or("org B own docflow must stay visible")?;
        assert_eq!(b_eff.confirmed_terminal_stage, None);
        tx.commit().await?;
    }

    // WORM immutability: UPDATE and DELETE fail on receipt history tables.
    let upd_err = sqlx::query(
        "UPDATE public.ru_tks_receipt_event SET stage = 'ACCEPTED' WHERE id = $1 AND org_id = $2",
    )
    .bind(&ev_rej)
    .bind(org_a.as_str())
    .execute(&admin)
    .await
    .expect_err("WORM table must reject UPDATE");
    assert!(
        upd_err.to_string().contains("WORM")
            || upd_err.to_string().contains("immutable")
            || upd_err.to_string().contains("ERR_WORM"),
        "{upd_err}"
    );

    let del_err =
        sqlx::query("DELETE FROM public.ru_tks_receipt_discrepancy WHERE id = $1 AND org_id = $2")
            .bind(&disc_id)
            .bind(org_a.as_str())
            .execute(&admin)
            .await
            .expect_err("WORM table must reject DELETE");
    assert!(
        del_err.to_string().contains("WORM")
            || del_err.to_string().contains("immutable")
            || del_err.to_string().contains("ERR_WORM"),
        "{del_err}"
    );

    eprintln!("J25b PG19 recovery_secs={recovery_secs:.3}");
    Ok(())
}
