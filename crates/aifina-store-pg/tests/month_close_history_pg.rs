//! Real PostgreSQL 19 `FORCE RLS` integration tests for `0019` month-close history,
//! legacy non-fabrication, interrupted/repeated migration, pooled multi-org isolation,
//! predecessor anti-spoofing, and `D1`-bound late-document posting links (`J06b`: Z161/Z162/Z164/Z167).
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
use aifina_ledger::domain::month_close::consent::reject_incompatible_write_version;
use aifina_schema_gen::month_close_history_tables;
use aifina_store_pg::{
    TenantPrologueCtx,
    adapters::month_close::{
        apply_month_close_history_migration, apply_month_close_migration,
        history::{
            ConfirmedAttemptReceiptInput, LateDocPostingLinkInput, load_history_by_intent_key,
            load_history_by_run_id, record_confirmed_attempt_receipt, record_late_doc_posting_link,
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
const FP_1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const FP_2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SHA_A: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_C: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA_D: &str = "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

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
    let dbs = TestDatabases::create("aifina_j06b_pg", db_name, None, async |pool| {
        apply_dp_ddl(pool).await?;
        apply_month_close_migration(pool)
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

async fn seed_org(admin: &PgPool, org: &OrgId, tenant: &str, _name: &str) -> Res {
    seed_pg_org_and_accounts(admin, tenant, org.as_str(), 1, "ACTIVE", false)
        .await
        .map_err(|e| format!("seed org: {e}"))?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture helper inserts one pre-upgrade fin_month_close_run row"
)]
async fn insert_legacy_run(
    admin: &PgPool,
    run_id: &PrefixedUlid,
    org: &OrgId,
    book: &str,
    period: &str,
    fp: &str,
    superseded_run_id: Option<&PrefixedUlid>,
    status: &str,
    started_at: i64,
) -> Res {
    let mut tx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.fin_month_close_run \
         (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
          input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
          pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
         VALUES ($1,$2,$3,$4,FALSE,1,$5,$6,'{}','[]',0,0,$7,$8,$9)",
    )
    .bind(run_id.as_str())
    .bind(org.as_str())
    .bind(book)
    .bind(period)
    .bind(fp)
    .bind(superseded_run_id.map(PrefixedUlid::as_str))
    .bind(status)
    .bind(started_at)
    .bind((status != "RUNNING").then_some(started_at + 100))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn z167_legacy_backfill_interrupted_and_repeated_migration_under_rls() -> Res {
    let (admin, runtime) = setup_db("j06b_z167").await?;
    let org_a = org_id(10);
    let org_b = org_id(20);
    seed_org(&admin, &org_a, TENANT_A, "Org A").await?;
    seed_org(&admin, &org_b, TENANT_B, "Org B").await?;

    let legacy_a = ulid("mcr", 101)?;
    let legacy_b = ulid("mcr", 201)?;
    insert_legacy_run(
        &admin,
        &legacy_a,
        &org_a,
        "RSBU",
        "2026-11",
        FP_1,
        None,
        "SUCCEEDED",
        10_000,
    )
    .await?;
    insert_legacy_run(
        &admin,
        &legacy_b,
        &org_b,
        "RSBU",
        "2026-11",
        FP_2,
        None,
        "SUCCEEDED",
        20_000,
    )
    .await?;

    // Interrupt 0019 migration before commit -> rollback must leave 0 new tables and intact legacy runs.
    let ddl = month_close_history_tables::upgrade_sql(true)?;
    let t_rollback = Instant::now();
    let mut tx_abort = admin.begin().await?;
    sqlx::raw_sql(AssertSqlSafe(ddl))
        .execute(&mut *tx_abort)
        .await?;
    tx_abort.rollback().await?;
    let rollback_secs = t_rollback.elapsed().as_secs_f64();
    eprintln!("J06b Z167 interrupted migration rollback time: {rollback_secs:.6}s");

    let exists_after_abort: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.fin_month_close_attempt_receipt') IS NOT NULL",
    )
    .fetch_one(&admin)
    .await?;
    assert!(
        !exists_after_abort,
        "rolled-back migration must leave no new tables"
    );

    let runs_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_run")
        .fetch_one(&admin)
        .await?;
    assert_eq!(runs_before, 2);

    // Apply migration twice -> idempotent, 0 extra run rows, 0 duplicate receipt rows.
    apply_month_close_history_migration(&admin).await?;
    apply_month_close_history_migration(&admin).await?;

    let runs_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_run")
        .fetch_one(&admin)
        .await?;
    let receipts_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_attempt_receipt")
            .fetch_one(&admin)
            .await?;
    assert_eq!(runs_after, 2, "repeat migration must not add run rows");
    assert_eq!(
        receipts_after, 2,
        "repeat migration must not duplicate receipt rows"
    );

    // Verify Org A reads ONLY Org A via security_invoker view, with strictly NULL provenance.
    let ctx_a = tenant_ctx(&org_a, TENANT_A, ActorId::from_parts(26, 0, 1))?;
    let ctx_b = tenant_ctx(&org_b, TENANT_B, ActorId::from_parts(26, 0, 2))?;
    let mut rtx_a = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
    let row_a = load_history_by_run_id(rtx_a.conn(), &ctx_a, &legacy_a)
        .await?
        .ok_or("missing legacy_a in view")?;
    assert_eq!(row_a.origin_status, "LEGACY_V1_UNKNOWN");
    assert_eq!(row_a.schema_version, 1);
    assert_eq!(row_a.intent_key, None);
    assert_eq!(row_a.policy_version, None);
    assert_eq!(row_a.budget_version, None);
    assert_eq!(row_a.budget_variance_minor, None);
    assert_eq!(row_a.readiness_snapshot_digest, None);
    assert_eq!(row_a.outcome_kind.as_deref(), Some("LEGACY_UNKNOWN"));
    // Org A cannot see Org B's legacy row (RLS through security_invoker view).
    assert!(
        load_history_by_run_id(rtx_a.conn(), &ctx_a, &legacy_b)
            .await?
            .is_none()
    );
    let visible_a: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_history_view")
            .fetch_one(rtx_a.conn())
            .await?;
    assert_eq!(visible_a, 1);
    rtx_a.commit().await?;

    // Same pooled runtime connection reused for Org B -> sees ONLY Org B.
    let mut rtx_b = begin_read_tx(&runtime, &prologue(&ctx_b)).await?;
    let visible_b: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_history_view")
            .fetch_one(rtx_b.conn())
            .await?;
    assert_eq!(visible_b, 1);
    assert!(
        load_history_by_run_id(rtx_b.conn(), &ctx_b, &legacy_a)
            .await?
            .is_none()
    );
    rtx_b.commit().await?;

    // Un-scoped runtime session sees 0 rows (fail-closed FORCE RLS).
    let mut unscoped = runtime.begin().await?;
    let visible_unscoped: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_attempt_receipt")
            .fetch_one(&mut *unscoped)
            .await
            .unwrap_or(0);
    assert_eq!(visible_unscoped, 0);
    unscoped.rollback().await?;

    // WORM mutation (UPDATE/DELETE) on legacy receipt MUST fail.
    let mut wtx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let upd_err = sqlx::query(
        "UPDATE public.fin_month_close_attempt_receipt SET policy_version='p7' WHERE org_id=$1",
    )
    .bind(org_a.as_str())
    .execute(wtx.conn())
    .await;
    assert!(
        upd_err.is_err(),
        "WORM receipt must reject UPDATE fabrication"
    );
    wtx.rollback().await?;

    // Incompatible write version ("1") rejected while historical receipt remains readable.
    let v1_err = reject_incompatible_write_version("1");
    assert!(v1_err.is_err(), "legacy v1 write must be rejected");
    Ok(())
}

#[tokio::test]
async fn z161_z164_predecessor_isolation_interrupted_supersede_and_retry() -> Res {
    let (admin, runtime) = setup_db("j06b_z164").await?;
    apply_month_close_history_migration(&admin).await?;
    let org_a = org_id(30);
    let org_b = org_id(40);
    seed_org(&admin, &org_a, TENANT_A, "Org A").await?;
    seed_org(&admin, &org_b, TENANT_B, "Org B").await?;
    let ctx_a = tenant_ctx(&org_a, TENANT_A, ActorId::from_parts(26, 0, 1))?;
    let ctx_b = tenant_ctx(&org_b, TENANT_B, ActorId::from_parts(26, 0, 2))?;
    let actor_a = ctx_a.actor_id.to_string();

    let m1 = ulid("mcr", 301)?;
    let m2 = ulid("mcr", 302)?;
    let m_other_period = ulid("mcr", 303)?;
    let m_b = ulid("mcr", 401)?;
    let r1 = ulid("mch", 301)?;
    let r2 = ulid("mch", 302)?;
    let r_spoof = ulid("mch", 303)?;
    insert_legacy_run(
        &admin,
        &m1,
        &org_a,
        "RSBU",
        "2026-12",
        FP_1,
        None,
        "SUCCEEDED",
        30_000,
    )
    .await?;
    insert_legacy_run(
        &admin,
        &m_other_period,
        &org_a,
        "RSBU",
        "2026-11",
        FP_1,
        None,
        "SUCCEEDED",
        25_000,
    )
    .await?;
    insert_legacy_run(
        &admin,
        &m_b,
        &org_b,
        "RSBU",
        "2026-12",
        FP_1,
        None,
        "SUCCEEDED",
        30_000,
    )
    .await?;

    // Z161: record M1 with budget v1 (plan 10_000_000, actual 6_000_000, variance -4_000_000).
    let mut wtx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    record_confirmed_attempt_receipt(
        wtx.conn(),
        &ctx_a,
        &ConfirmedAttemptReceiptInput {
            id: &r1,
            close_run_id: &m1,
            book_code: "RSBU",
            posting_period: "2026-12",
            is_year_reformation: false,
            intent_key: "C1-dec-2026",
            body_digest: SHA_A,
            composite_input_digest: SHA_B,
            financial_fingerprint: FP_1,
            actor_id: &actor_a,
            permission_epoch: 1,
            policy_version: "p7",
            period_lock_epoch: 2,
            superseded_run_id: None,
            budget_version: "v1",
            currency_code: "RUB",
            budget_plan_minor: 10_000_000,
            budget_actual_minor: 6_000_000,
            readiness_snapshot_digest: SHA_C,
            warning_acks_jcs: None,
            source_versions_jcs: r#"{"budget":"v1","policy":"p7"}"#,
            emitted_entry_ids_jcs: "[]",
            reversed_entry_ids_jcs: "[]",
            osv_snapshot_jcs: "{}",
            outcome_kind: "EXECUTED_FRESH",
            receipt_jcs: r#"{"ok":true}"#,
            recorded_at_ms: 30_500,
        },
    )
    .await?;
    wtx.commit().await?;

    // Duplicate intent_key rejected (attempt uniqueness).
    let mut wtx_dup = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let dup_err = record_confirmed_attempt_receipt(
        wtx_dup.conn(),
        &ctx_a,
        &ConfirmedAttemptReceiptInput {
            id: &r_spoof,
            close_run_id: &m_other_period,
            book_code: "RSBU",
            posting_period: "2026-11",
            is_year_reformation: false,
            intent_key: "C1-dec-2026",
            body_digest: SHA_A,
            composite_input_digest: SHA_B,
            financial_fingerprint: FP_1,
            actor_id: &actor_a,
            permission_epoch: 1,
            policy_version: "p7",
            period_lock_epoch: 2,
            superseded_run_id: None,
            budget_version: "v1",
            currency_code: "RUB",
            budget_plan_minor: 10_000_000,
            budget_actual_minor: 6_000_000,
            readiness_snapshot_digest: SHA_C,
            warning_acks_jcs: None,
            source_versions_jcs: "{}",
            emitted_entry_ids_jcs: "[]",
            reversed_entry_ids_jcs: "[]",
            osv_snapshot_jcs: "{}",
            outcome_kind: "EXECUTED_FRESH",
            receipt_jcs: "{}",
            recorded_at_ms: 30_600,
        },
    )
    .await;
    assert!(dup_err.is_err(), "duplicate intent_key must be rejected");
    wtx_dup.rollback().await?;

    // Unknown source count (NULL) allowed when incomplete, rejected when is_complete = true.
    let s_ok = ulid("mcs", 301)?;
    let s_bad = ulid("mcs", 302)?;
    let mut wtx_s = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    sqlx::query(
        "INSERT INTO public.fin_month_close_source_snap \
         (id, org_id, close_run_id, source_kind, is_complete, verified_count, recorded_at_ms) \
         VALUES ($1,$2,$3,'EXPECTED_SHIFT',FALSE,NULL,30500)",
    )
    .bind(s_ok.as_str())
    .bind(org_a.as_str())
    .bind(m1.as_str())
    .execute(wtx_s.conn())
    .await?;
    let bad_src = sqlx::query(
        "INSERT INTO public.fin_month_close_source_snap \
         (id, org_id, close_run_id, source_kind, is_complete, verified_count, recorded_at_ms) \
         VALUES ($1,$2,$3,'IMPORT_RECON',TRUE,NULL,30500)",
    )
    .bind(s_bad.as_str())
    .bind(org_a.as_str())
    .bind(m1.as_str())
    .execute(wtx_s.conn())
    .await;
    assert!(
        bad_src.is_err(),
        "is_complete=true with NULL count must fail"
    );
    wtx_s.rollback().await?;

    // Z164 interrupted C2: mark M1 SUPERSEDED and insert M2 RUNNING, then rollback before commit.
    let t_c2_rb = Instant::now();
    let mut wtx_abort = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    sqlx::query(
        "UPDATE public.fin_month_close_run SET status='SUPERSEDED' \
         WHERE org_id=$1 AND id=$2 AND status='SUCCEEDED'",
    )
    .bind(org_a.as_str())
    .bind(m1.as_str())
    .execute(wtx_abort.conn())
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_month_close_run \
         (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
          input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
          pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
         VALUES ($1,$2,'RSBU','2026-12',FALSE,1,$3,$4,'{}','[]',0,0,'RUNNING',40000,NULL)",
    )
    .bind(m2.as_str())
    .bind(org_a.as_str())
    .bind(FP_2)
    .bind(m1.as_str())
    .execute(wtx_abort.conn())
    .await?;
    wtx_abort.rollback().await?;
    let c2_rb_secs = t_c2_rb.elapsed().as_secs_f64();
    eprintln!("J06b Z164 interrupted C2 rollback time: {c2_rb_secs:.6}s");

    // Verify M1 is still SUCCEEDED and M2 does not exist.
    let m1_status_after_abort: String = sqlx::query_scalar(
        "SELECT status FROM public.fin_month_close_run WHERE org_id=$1 AND id=$2",
    )
    .bind(org_a.as_str())
    .bind(m1.as_str())
    .fetch_one(&admin)
    .await?;
    assert_eq!(m1_status_after_abort, "SUCCEEDED");

    // Cross-org predecessor spoof by Org B referencing Org A's M1 must fail.
    let m_b2 = ulid("mcr", 402)?;
    let mut wtx_cross = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let cross_err = sqlx::query(
        "INSERT INTO public.fin_month_close_run \
         (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
          input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
          pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
         VALUES ($1,$2,'RSBU','2026-12',FALSE,1,$3,$4,'{}','[]',0,0,'RUNNING',41000,NULL)",
    )
    .bind(m_b2.as_str())
    .bind(org_b.as_str())
    .bind(FP_2)
    .bind(m1.as_str())
    .execute(wtx_cross.conn())
    .await;
    assert!(cross_err.is_err(), "cross-org predecessor spoof must fail");
    wtx_cross.rollback().await?;

    // Cross-period predecessor spoof inside Org A must fail at receipt guard.
    let m_bad_pred = ulid("mcr", 309)?;
    insert_legacy_run(
        &admin,
        &m_bad_pred,
        &org_a,
        "RSBU",
        "2026-12",
        FP_2,
        Some(&m_other_period),
        "RUNNING",
        42_000,
    )
    .await?;
    let mut wtx_pred = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let pred_err = record_confirmed_attempt_receipt(
        wtx_pred.conn(),
        &ctx_a,
        &ConfirmedAttemptReceiptInput {
            id: &r_spoof,
            close_run_id: &m_bad_pred,
            book_code: "RSBU",
            posting_period: "2026-12",
            is_year_reformation: false,
            intent_key: "C2-bad-pred",
            body_digest: SHA_D,
            composite_input_digest: SHA_C,
            financial_fingerprint: FP_2,
            actor_id: &actor_a,
            permission_epoch: 1,
            policy_version: "p7",
            period_lock_epoch: 2,
            superseded_run_id: Some(&m_other_period),
            budget_version: "v1",
            currency_code: "RUB",
            budget_plan_minor: 10_000_000,
            budget_actual_minor: 6_000_000,
            readiness_snapshot_digest: SHA_C,
            warning_acks_jcs: None,
            source_versions_jcs: "{}",
            emitted_entry_ids_jcs: "[]",
            reversed_entry_ids_jcs: "[]",
            osv_snapshot_jcs: "{}",
            outcome_kind: "SUPERSEDED_AND_REEXECUTED",
            receipt_jcs: "{}",
            recorded_at_ms: 42_500,
        },
    )
    .await;
    assert!(
        pred_err
            .expect_err("cross-period predecessor must fail")
            .detail
            .contains("ERR_CLOSE_PREDECESSOR_MISMATCH"),
        "cross-period predecessor must raise ERR_CLOSE_PREDECESSOR_MISMATCH"
    );
    wtx_pred.rollback().await?;

    // Valid C2 supersede: M1 -> SUPERSEDED, M2 -> SUCCEEDED; both remain readable via history view.
    insert_legacy_run(
        &admin,
        &m2,
        &org_a,
        "RSBU",
        "2026-12",
        FP_2,
        Some(&m1),
        "RUNNING",
        45_000,
    )
    .await?;
    let mut tx_ok = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    sqlx::query(
        "UPDATE public.fin_month_close_run SET status='SUPERSEDED' WHERE org_id=$1 AND id=$2",
    )
    .bind(org_a.as_str())
    .bind(m1.as_str())
    .execute(tx_ok.conn())
    .await?;
    tx_ok.commit().await?;
    let mut tx_fin = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx_fin)
        .await?;
    sqlx::query(
        "UPDATE public.fin_month_close_run SET status='SUCCEEDED', completed_at=45500 WHERE org_id=$1 AND id=$2",
    )
    .bind(org_a.as_str())
    .bind(m2.as_str())
    .execute(&mut *tx_fin)
    .await?;
    tx_fin.commit().await?;

    let mut wtx_m2 = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    record_confirmed_attempt_receipt(
        wtx_m2.conn(),
        &ctx_a,
        &ConfirmedAttemptReceiptInput {
            id: &r2,
            close_run_id: &m2,
            book_code: "RSBU",
            posting_period: "2026-12",
            is_year_reformation: false,
            intent_key: "C2-dec-2026",
            body_digest: SHA_D,
            composite_input_digest: SHA_C,
            financial_fingerprint: FP_2,
            actor_id: &actor_a,
            permission_epoch: 1,
            policy_version: "p7",
            period_lock_epoch: 3,
            superseded_run_id: Some(&m1),
            budget_version: "v1",
            currency_code: "RUB",
            budget_plan_minor: 10_000_000,
            budget_actual_minor: 6_000_000,
            readiness_snapshot_digest: SHA_C,
            warning_acks_jcs: None,
            source_versions_jcs: r#"{"budget":"v1","policy":"p7"}"#,
            emitted_entry_ids_jcs: "[]",
            reversed_entry_ids_jcs: "[]",
            osv_snapshot_jcs: "{}",
            outcome_kind: "SUPERSEDED_AND_REEXECUTED",
            receipt_jcs: r#"{"ok":true}"#,
            recorded_at_ms: 45_600,
        },
    )
    .await?;
    wtx_m2.commit().await?;

    let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
    let c1_hist = load_history_by_intent_key(rtx.conn(), &ctx_a, "C1-dec-2026")
        .await?
        .ok_or("missing C1 receipt")?;
    assert_eq!(c1_hist.status, "SUPERSEDED");
    assert_eq!(c1_hist.budget_variance_minor, Some(-4_000_000));
    let c2_hist = load_history_by_run_id(rtx.conn(), &ctx_a, &m2)
        .await?
        .ok_or("missing M2 receipt")?;
    assert_eq!(c2_hist.status, "SUCCEEDED");
    assert_eq!(c2_hist.superseded_run_id.as_deref(), Some(m1.as_str()));
    rtx.commit().await?;

    // Z161 second-amount replay (2027-01, budget v2: plan 12_000_000, actual 13_500_000, variance +1_500_000).
    let m3 = ulid("mcr", 304)?;
    let r3 = ulid("mch", 304)?;
    let r3_dup = ulid("mch", 305)?;
    insert_legacy_run(
        &admin,
        &m3,
        &org_a,
        "RSBU",
        "2027-01",
        FP_2,
        None,
        "SUCCEEDED",
        50_000,
    )
    .await?;
    let mut wtx_v2 = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    record_confirmed_attempt_receipt(
        wtx_v2.conn(),
        &ctx_a,
        &ConfirmedAttemptReceiptInput {
            id: &r3,
            close_run_id: &m3,
            book_code: "RSBU",
            posting_period: "2027-01",
            is_year_reformation: false,
            intent_key: "C1-jan-2027-v2",
            body_digest: SHA_B,
            composite_input_digest: SHA_D,
            financial_fingerprint: FP_2,
            actor_id: &actor_a,
            permission_epoch: 1,
            policy_version: "p8",
            period_lock_epoch: 4,
            superseded_run_id: None,
            budget_version: "v2",
            currency_code: "RUB",
            budget_plan_minor: 12_000_000,
            budget_actual_minor: 13_500_000,
            readiness_snapshot_digest: SHA_A,
            warning_acks_jcs: None,
            source_versions_jcs: r#"{"budget":"v2","policy":"p8"}"#,
            emitted_entry_ids_jcs: "[]",
            reversed_entry_ids_jcs: "[]",
            osv_snapshot_jcs: "{}",
            outcome_kind: "EXECUTED_FRESH",
            receipt_jcs: r#"{"ok":true,"period":"2027-01"}"#,
            recorded_at_ms: 50_500,
        },
    )
    .await?;
    wtx_v2.commit().await?;

    // Duplicate intent_key for second amount is rejected.
    let mut wtx_v2_dup = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let dup_v2_err = record_confirmed_attempt_receipt(
        wtx_v2_dup.conn(),
        &ctx_a,
        &ConfirmedAttemptReceiptInput {
            id: &r3_dup,
            close_run_id: &m_other_period,
            book_code: "RSBU",
            posting_period: "2026-11",
            is_year_reformation: false,
            intent_key: "C1-jan-2027-v2",
            body_digest: SHA_B,
            composite_input_digest: SHA_D,
            financial_fingerprint: FP_1,
            actor_id: &actor_a,
            permission_epoch: 1,
            policy_version: "p8",
            period_lock_epoch: 4,
            superseded_run_id: None,
            budget_version: "v2",
            currency_code: "RUB",
            budget_plan_minor: 12_000_000,
            budget_actual_minor: 13_500_000,
            readiness_snapshot_digest: SHA_A,
            warning_acks_jcs: None,
            source_versions_jcs: "{}",
            emitted_entry_ids_jcs: "[]",
            reversed_entry_ids_jcs: "[]",
            osv_snapshot_jcs: "{}",
            outcome_kind: "EXECUTED_FRESH",
            receipt_jcs: "{}",
            recorded_at_ms: 50_600,
        },
    )
    .await;
    assert!(dup_v2_err.is_err(), "duplicate v2 intent_key must fail");
    wtx_v2_dup.rollback().await?;

    let mut rtx_v2 = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
    let v2_hist = load_history_by_intent_key(rtx_v2.conn(), &ctx_a, "C1-jan-2027-v2")
        .await?
        .ok_or("missing jan 2027 v2 receipt")?;
    assert_eq!(v2_hist.budget_version.as_deref(), Some("v2"));
    assert_eq!(v2_hist.budget_variance_minor, Some(1_500_000));
    assert_eq!(v2_hist.status, "SUCCEEDED");
    rtx_v2.commit().await?;

    let mut rtx_b_v2 = begin_read_tx(&runtime, &prologue(&ctx_b)).await?;
    assert!(
        load_history_by_intent_key(rtx_b_v2.conn(), &ctx_b, "C1-jan-2027-v2")
            .await?
            .is_none(),
        "Org B must not see Org A's v2 receipt"
    );
    rtx_b_v2.commit().await?;
    Ok(())
}

#[tokio::test]
async fn z162_d1_decision_and_posting_link_guards_under_rls() -> Res {
    let (admin, runtime) = setup_db("j06b_z162").await?;
    apply_month_close_history_migration(&admin).await?;
    let org_a = org_id(50);
    let org_b = org_id(60);
    seed_org(&admin, &org_a, TENANT_A, "Org A").await?;
    seed_org(&admin, &org_b, TENANT_B, "Org B").await?;
    let ctx_a = tenant_ctx(&org_a, TENANT_A, ActorId::from_parts(26, 0, 1))?;
    let ctx_b = tenant_ctx(&org_b, TENANT_B, ActorId::from_parts(26, 0, 2))?;
    let actor_a = ctx_a.actor_id.to_string();

    let doc_id = ulid("doc", 501)?;
    let d1_id = ulid("drf", 501)?;
    let d_rej_id = ulid("drf", 502)?;
    let je_id = ulid("jel", 501)?;
    let pg_id = ulid("pgr", 501)?;
    let link_id = ulid("mcl", 501)?;
    let link_dup = ulid("mcl", 502)?;

    let mut seed_tx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed_tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,\
          description,entry_kind,is_red_storno,posted_by,functional_currency,posting_group_id) \
         VALUES ($1,$2,50000,$1,'RSBU','2026-12-30','2026-12',50000,\
                 'shift S','standard',FALSE,$3,'RUB',$4)",
    )
    .bind(je_id.as_str())
    .bind(org_a.as_str())
    .bind(&actor_a)
    .bind(pg_id.as_str())
    .execute(&mut *seed_tx)
    .await?;
    seed_tx.commit().await?;

    let mut wtx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    sqlx::query(
        "INSERT INTO public.fin_late_doc_date_decision \
         (id,org_id,book_code,document_id,external_part_key,economic_date,received_on,selected_date,\
          target_period,schema_version,intent_key,body_digest,actor_id,policy_version,reason,\
          expected_period_epoch,expected_document_version,currency_code,amount_minor,resolution,\
          decision_digest,decided_at_ms) \
         VALUES ($1,$2,'RSBU',$3,'shift-S','2026-12-30','2027-01-03','2026-12-30','2026-12',\
                 2,'D1-shift-S',$4,$5,'p7','explicit Dec admit',2,'v1','RUB',-124000,\
                 'admit_original_period',$6,50100)",
    )
    .bind(d1_id.as_str())
    .bind(org_a.as_str())
    .bind(doc_id.as_str())
    .bind(SHA_A)
    .bind(&actor_a)
    .bind(SHA_B)
    .execute(wtx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_late_doc_date_decision \
         (id,org_id,book_code,document_id,external_part_key,economic_date,received_on,selected_date,\
          target_period,schema_version,intent_key,body_digest,actor_id,policy_version,reason,\
          expected_period_epoch,expected_document_version,currency_code,amount_minor,resolution,\
          decision_digest,decided_at_ms) \
         VALUES ($1,$2,'RSBU',$3,'shift-R','2026-12-30','2027-01-03','2026-12-30','2026-12',\
                 2,'D1-shift-R',$4,$5,'p7','blocked',2,'v1','RUB',-124000,\
                 'reject_to_methodologist',$6,50200)",
    )
    .bind(d_rej_id.as_str())
    .bind(org_a.as_str())
    .bind(doc_id.as_str())
    .bind(SHA_A)
    .bind(&actor_a)
    .bind(SHA_B)
    .execute(wtx.conn())
    .await?;
    wtx.commit().await?;

    // Org B cannot see Org A's D1 decisions.
    let mut rtx_b = begin_read_tx(&runtime, &prologue(&ctx_b)).await?;
    let b_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_late_doc_date_decision")
        .fetch_one(rtx_b.conn())
        .await?;
    assert_eq!(b_cnt, 0);
    rtx_b.commit().await?;

    // Negative guards: reusing D1 key, wrong digest, non-postable decision, wrong period, wrong amount.
    for (label, part, dec_id, digest, intent, period, amount, expected_err) in [
        (
            "reuse-key",
            "shift-S",
            &d1_id,
            SHA_B,
            "D1-shift-S",
            "2026-12",
            -124_000_i64,
            "ERR_LATE_POSTING_REUSES_D1_KEY",
        ),
        (
            "bad-digest",
            "shift-S",
            &d1_id,
            SHA_D,
            "POST-bad-dig",
            "2026-12",
            -124_000_i64,
            "ERR_LATE_DECISION_DIGEST_MISMATCH",
        ),
        (
            "non-postable",
            "shift-R",
            &d_rej_id,
            SHA_B,
            "POST-rej",
            "2026-12",
            -124_000_i64,
            "ERR_LATE_DECISION_NOT_POSTABLE",
        ),
        (
            "bad-period",
            "shift-S",
            &d1_id,
            SHA_B,
            "POST-bad-per",
            "2027-01",
            -124_000_i64,
            "ERR_LATE_PERIOD_MISMATCH",
        ),
        (
            "bad-amount",
            "shift-S",
            &d1_id,
            SHA_B,
            "POST-bad-amt",
            "2026-12",
            124_000_i64,
            "ERR_LATE_AMOUNT_MISMATCH",
        ),
    ] {
        let mut wtx_neg = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let err = sqlx::query(
            "INSERT INTO public.fin_late_doc_posting_link \
             (id,org_id,book_code,document_id,external_part_key,decision_id,decision_digest,\
              posting_intent_key,body_digest,entry_id,posting_group_id,target_period,origin,\
              recon_bridge_code,currency_code,net_amount_minor,nu_amount_minor,actor_id,\
              pack_sha256,rule_snapshot_hash,posted_at_ms) \
             VALUES ($1,$2,'RSBU',$3,$4,$5,$6,$7,$8,$9,$10,$11,\
                     'pbu22_minor','RB01','RUB',$12,$12,$13,$14,$15,50300)",
        )
        .bind(link_id.as_str())
        .bind(org_a.as_str())
        .bind(doc_id.as_str())
        .bind(part)
        .bind(dec_id.as_str())
        .bind(digest)
        .bind(intent)
        .bind(SHA_C)
        .bind(je_id.as_str())
        .bind(pg_id.as_str())
        .bind(period)
        .bind(amount)
        .bind(&actor_a)
        .bind(FP_1)
        .bind(FP_2)
        .execute(wtx_neg.conn())
        .await
        .expect_err(label);
        assert!(
            err.to_string().contains(expected_err),
            "{label}: expected {expected_err}, got {err}"
        );
        wtx_neg.rollback().await?;
    }

    // Valid posting link succeeds; second link for same (org, book, document, external_part_key) fails.
    let mut wtx_ok = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    sqlx::query(
        "INSERT INTO public.fin_late_doc_posting_link \
         (id,org_id,book_code,document_id,external_part_key,decision_id,decision_digest,\
          posting_intent_key,body_digest,entry_id,posting_group_id,target_period,origin,\
          recon_bridge_code,currency_code,net_amount_minor,nu_amount_minor,actor_id,\
          pack_sha256,rule_snapshot_hash,posted_at_ms) \
         VALUES ($1,$2,'RSBU',$3,'shift-S',$4,$5,'POST-shift-S',$6,$7,$8,'2026-12',\
                 'pbu22_minor','RB01','RUB',-124000,-124000,$9,$10,$11,50300)",
    )
    .bind(link_id.as_str())
    .bind(org_a.as_str())
    .bind(doc_id.as_str())
    .bind(d1_id.as_str())
    .bind(SHA_B)
    .bind(SHA_C)
    .bind(je_id.as_str())
    .bind(pg_id.as_str())
    .bind(&actor_a)
    .bind(FP_1)
    .bind(FP_2)
    .execute(wtx_ok.conn())
    .await?;
    wtx_ok.commit().await?;

    let mut wtx_dup = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let dup_part = sqlx::query(
        "INSERT INTO public.fin_late_doc_posting_link \
         (id,org_id,book_code,document_id,external_part_key,decision_id,decision_digest,\
          posting_intent_key,body_digest,entry_id,posting_group_id,target_period,origin,\
          recon_bridge_code,currency_code,net_amount_minor,nu_amount_minor,actor_id,\
          pack_sha256,rule_snapshot_hash,posted_at_ms) \
         VALUES ($1,$2,'RSBU',$3,'shift-S',$4,$5,'POST-shift-S-2',$6,$7,$8,'2026-12',\
                 'pbu22_minor','RB01','RUB',-124000,-124000,$9,$10,$11,50400)",
    )
    .bind(link_dup.as_str())
    .bind(org_a.as_str())
    .bind(doc_id.as_str())
    .bind(d1_id.as_str())
    .bind(SHA_B)
    .bind(SHA_C)
    .bind(je_id.as_str())
    .bind(pg_id.as_str())
    .bind(&actor_a)
    .bind(FP_1)
    .bind(FP_2)
    .execute(wtx_dup.conn())
    .await;
    assert!(
        dup_part.is_err(),
        "duplicate external_part_key posting link must fail"
    );
    wtx_dup.rollback().await?;

    // Z162 second-amount replay (shift-S2: net 255_500, nu 250_000) via record_late_doc_posting_link.
    let doc_id_2 = ulid("doc", 502)?;
    let d2_id = ulid("drf", 503)?;
    let je_id_2 = ulid("jel", 502)?;
    let pg_id_2 = ulid("pgr", 502)?;
    let link_id_2 = ulid("mcl", 503)?;
    let mut seed_tx_2 = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed_tx_2)
        .await?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,\
          description,entry_kind,is_red_storno,posted_by,functional_currency,posting_group_id) \
         VALUES ($1,$2,51000,$1,'RSBU','2026-12-31','2026-12',51000,\
                 'shift S2','standard',FALSE,$3,'RUB',$4)",
    )
    .bind(je_id_2.as_str())
    .bind(org_a.as_str())
    .bind(&actor_a)
    .bind(pg_id_2.as_str())
    .execute(&mut *seed_tx_2)
    .await?;
    seed_tx_2.commit().await?;

    let mut wtx_d2 = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    sqlx::query(
        "INSERT INTO public.fin_late_doc_date_decision \
         (id,org_id,book_code,document_id,external_part_key,economic_date,received_on,selected_date,\
          target_period,schema_version,intent_key,body_digest,actor_id,policy_version,reason,\
          expected_period_epoch,expected_document_version,currency_code,amount_minor,resolution,\
          decision_digest,decided_at_ms) \
         VALUES ($1,$2,'RSBU',$3,'shift-S2','2026-12-31','2027-01-04','2026-12-31','2026-12',\
                 2,'D1-shift-S2',$4,$5,'p8','explicit Dec admit v2',3,'v2','RUB',255500,\
                 'admit_original_period',$6,51100)",
    )
    .bind(d2_id.as_str())
    .bind(org_a.as_str())
    .bind(doc_id_2.as_str())
    .bind(SHA_A)
    .bind(&actor_a)
    .bind(SHA_D)
    .execute(wtx_d2.conn())
    .await?;
    wtx_d2.commit().await?;

    let base_link = LateDocPostingLinkInput {
        id: &link_id_2,
        book_code: "RSBU",
        document_id: &doc_id_2,
        external_part_key: "shift-S2",
        decision_id: &d2_id,
        decision_digest: SHA_D,
        posting_intent_key: "POST-shift-S2",
        body_digest: SHA_C,
        entry_id: &je_id_2,
        posting_group_id: &pg_id_2,
        target_period: "2026-12",
        close_run_id: None,
        origin: "shift_import",
        recon_bridge_code: "RB01",
        currency_code: "RUB",
        net_amount_minor: 255_500,
        nu_amount_minor: 250_000,
        pack_sha256: FP_1,
        rule_snapshot_hash: FP_2,
        posted_at_ms: 51_300,
    };

    // Wrong second amount must be rejected by trigger.
    let mut wtx_bad2 = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let mut bad_amt_link = base_link.clone();
    bad_amt_link.posting_intent_key = "POST-shift-S2-bad";
    bad_amt_link.net_amount_minor = 255_501;
    let bad_err = record_late_doc_posting_link(wtx_bad2.conn(), &ctx_a, &bad_amt_link)
        .await
        .expect_err("second-amount mismatch must fail");
    assert!(
        bad_err.detail.contains("ERR_LATE_AMOUNT_MISMATCH"),
        "expected ERR_LATE_AMOUNT_MISMATCH, got {}",
        bad_err.detail
    );
    wtx_bad2.rollback().await?;

    // Fresh insert returns (id, false); idempotent replay returns (id, true); payload mismatch returns 409.
    let mut wtx_l2 = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let (inserted_id, replayed_first) =
        record_late_doc_posting_link(wtx_l2.conn(), &ctx_a, &base_link).await?;
    assert_eq!(inserted_id, link_id_2);
    assert!(!replayed_first);
    wtx_l2.commit().await?;

    let mut wtx_l2_replay = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let (replayed_id, replayed_second) =
        record_late_doc_posting_link(wtx_l2_replay.conn(), &ctx_a, &base_link).await?;
    assert_eq!(replayed_id, link_id_2);
    assert!(replayed_second);
    wtx_l2_replay.commit().await?;

    let mut wtx_l2_conflict = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
    let mut mismatch_link = base_link.clone();
    mismatch_link.body_digest = SHA_A;
    let conflict = record_late_doc_posting_link(wtx_l2_conflict.conn(), &ctx_a, &mismatch_link)
        .await
        .expect_err("payload mismatch on reused posting_intent_key must fail");
    assert_eq!(conflict.status, 409);
    assert_eq!(conflict.code, "aifina.idempotency.payload_mismatch");
    wtx_l2_conflict.rollback().await?;

    let mut rtx_l2 = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
    let (cnt, net_v, nu_v): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM public.fin_late_doc_posting_link), \
                net_amount_minor, nu_amount_minor \
         FROM public.fin_late_doc_posting_link WHERE org_id=$1 AND id=$2",
    )
    .bind(org_a.as_str())
    .bind(link_id_2.as_str())
    .fetch_one(rtx_l2.conn())
    .await?;
    assert_eq!((cnt, net_v, nu_v), (2, 255_500, 250_000));
    rtx_l2.commit().await?;
    Ok(())
}
