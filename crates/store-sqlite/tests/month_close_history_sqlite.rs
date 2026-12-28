//! Real encrypted SQLite 3.54+ STRICT file-backed integration tests for `0019` month-close
//! history, interrupted/repeated migration, file reopen, foreign-key integrity, org isolation,
//! legacy non-fabrication, predecessor anti-spoofing, and `D1`-bound late-document posting links
//! (`J06c`: Z167 / Z164 / Z161 / Z162).
#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Instant;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, JournalEntryId, OrgId, PrefixedUlid,
    SessionId, TenantCtx, TenantId, WireMoney,
};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::CloseRunStatus;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseAdmissionDecision, CloseConfirmationV2,
    CloseReceiptV2, reject_incompatible_write_version, validate_close_confirmation,
    verify_supersede_entry_sets,
};
use aifina_ledger::domain::month_close::readiness::{
    MonthCloseReadinessV2, ProviderReadinessSnapshot, ProviderState, ReadBoundary,
    ReadinessPermissions, ReadinessProviderKind, evaluate_readiness,
};
use aifina_ledger::ports::month_close::CloseRunOutcomeKind;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, month_close_history_tables};
use aifina_store_sqlite::adapters::month_close::history::{
    ConfirmedAttemptReceiptInput, LateDocPostingLinkInput, load_history_by_intent_key,
    load_history_by_run_id, record_confirmed_attempt_receipt, record_late_doc_posting_link,
};
use aifina_store_sqlite::adapters::month_close::{
    apply_month_close_history_migration, apply_month_close_migration, query as month_close_query,
};
use aifina_store_sqlite::adapters::{journal, settlement};
use aifina_store_sqlite::rusqlite::{Connection, params};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DB_KEY: [u8; 32] = [19; 32];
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

fn entry_id(n: u64) -> JournalEntryId {
    JournalEntryId::from_parts(26, 0, n)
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

fn open_host(path: &Path) -> Res<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        path.to_path_buf(),
        &DB_KEY.into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

async fn setup_base_db(path: &Path, org_a: &OrgId, org_b: &OrgId) -> Res<SqliteLifecycleHost> {
    let host = open_host(path)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    for spec in baseline_table_specs() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
        conn.execute_batch(&ddl)?;
    }
    journal::apply_journal_migration(conn)?;
    settlement::apply_settlement_migration(conn)?;
    apply_month_close_migration(conn)?;
    let jur = ulid("jur", 1)?;
    for (org, tenant, name) in [(org_a, TENANT_A, "Org A"), (org_b, TENANT_B, "Org B")] {
        conn.execute(
            "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings,tenant_account_id) \
             VALUES(?1,1,?2,?3,'RUB','LEGAL_ENTITY',1,'ACTIVE','{}',?4)",
            params![org.as_str(), name, jur.as_str(), tenant],
        )?;
    }
    tx.commit()?;
    Ok(host)
}

const ALL_STAGES_JCS: &str = r#"["STAGE0_PRECHECK","STAGE1A_ASSETS","STAGE1B_PREPAID_DEFERRED","STAGE1C_VACATION_RESERVE","STAGE1D_AVCO_TRUE_UP","STAGE2_FX_REVALUATION","STAGE3_DOUBTFUL_DEBT","STAGE4_NORMATIVE_EXPENSES","STAGE5_COST_POOLS","STAGE6_ADMIN_SELLING","STAGE6V_VAT_PROPORTION","STAGE7_FINANCIAL_RESULT","STAGE8_CURRENT_TAX","STAGE9_DEFERRED_TAX","STAGE10_FINALIZE"]"#;
const PRECHECK_PASS_JCS: &str = r#"{"catalog":"L1","checksEvaluated":36,"passed":true}"#;

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture helper drives the real SQLite run_guards.sql lifecycle for fin_month_close_run"
)]
fn insert_run(
    conn: &Connection,
    run_id: &PrefixedUlid,
    org: &OrgId,
    book: &str,
    period: &str,
    fp: &str,
    superseded_run_id: Option<&PrefixedUlid>,
    precheck_jcs: &str,
    stages_jcs: &str,
    status: &str,
    started_at: i64,
) -> Res {
    if status == "SUCCEEDED" {
        conn.execute(
            "INSERT OR IGNORE INTO fin_period_lock (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) \
             VALUES (?1,?2,?3,'SOFT_CLOSED',1,'chief',?4)",
            params![org.as_str(), book, period, started_at],
        )?;
    }
    conn.execute(
        "INSERT INTO fin_month_close_run \
         (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
          input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
          pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
         VALUES (?1,?2,?3,?4,0,1,?5,?6,?7,'[]',0,0,'RUNNING',?8,NULL)",
        params![
            run_id.as_str(),
            org.as_str(),
            book,
            period,
            fp,
            superseded_run_id.map(PrefixedUlid::as_str),
            precheck_jcs,
            started_at,
        ],
    )?;
    if status == "SUCCEEDED" {
        if matches!(&period[5..7], "03" | "06" | "09" | "12") {
            let vat_id = PrefixedUlid::generate("vts")?;
            conn.execute(
                "INSERT INTO tax_vat_170_proportion_snap \
                 (id,org_id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,\
                  direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,\
                  exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,\
                  deductible_6802_minor,capitalized_cost_minor,posted_entry_id,created_at) \
                 VALUES (?1,?2,?3,?4,1000000,0,0,0,1000000,0,1,0,0,0,NULL,?5)",
                params![
                    vat_id.as_str(),
                    org.as_str(),
                    run_id.as_str(),
                    period,
                    started_at
                ],
            )?;
        }
        conn.execute(
            "UPDATE fin_month_close_run SET completed_stages_jcs=?3, status='SUCCEEDED', completed_at=?4 \
             WHERE org_id=?1 AND id=?2",
            params![org.as_str(), run_id.as_str(), stages_jcs, started_at + 100],
        )?;
    }
    Ok(())
}

fn build_readiness(
    org: &OrgId,
    policy_version: &str,
    snapshot_version: &str,
    watermark: &str,
    perms: ReadinessPermissions,
) -> Res<MonthCloseReadinessV2> {
    let provider = ProviderReadinessSnapshot {
        provider: ReadinessProviderKind::LedgerPrecheck,
        required: true,
        policy_version: policy_version.to_owned(),
        boundary: ReadBoundary {
            watermark: watermark.to_owned(),
            snapshot_version: snapshot_version.to_owned(),
            page_complete: true,
            expected_count: Some(0),
            observed_count: 0,
            as_of_date: "2026-12-31".to_owned(),
        },
        state: ProviderState::ConfirmedZero,
        count: 0,
        case_ref: None,
        assignee_role: "chief_accountant".to_owned(),
        details_redacted: false,
    };
    Ok(evaluate_readiness(
        org.as_str(),
        "RSBU",
        "2026-12",
        policy_version,
        snapshot_version,
        vec![provider],
        vec![],
        vec![],
        perms,
    )?)
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture helper constructs CloseConfirmationV2 for Z167/Z164 assertions"
)]
fn build_confirmation(
    intent_key: &str,
    org: &OrgId,
    actor: &ActorId,
    policy_version: &str,
    predecessor: Option<PrefixedUlid>,
    readiness_digest: &str,
    financial_fingerprint: &str,
    budget_version: &str,
    plan_minor: i64,
    actual_minor: i64,
) -> CloseConfirmationV2 {
    CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        org_id: org.to_string(),
        actor_id: actor.to_string(),
        book_code: BookScope::Rsbu,
        posting_period: "2026-12".to_owned(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: policy_version.to_owned(),
        expected_predecessor_run_id: predecessor,
        budget: BudgetSliceRef {
            budget_version: budget_version.to_owned(),
            plan_amount: WireMoney::new(plan_minor, CurrencyCode::RUB),
            actual_amount: WireMoney::new(actual_minor, CurrencyCode::RUB),
        },
        readiness_snapshot_digest: readiness_digest.to_owned(),
        financial_fingerprint: financial_fingerprint.to_owned(),
        warning_acknowledgements: vec![],
        audit_reason: Some("month close confirmation".to_owned()),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture helper constructs CloseReceiptV2 for Z167/Z164 assertions"
)]
fn build_receipt_v2(
    cmd: &CloseConfirmationV2,
    receipt_id: &str,
    run_id: &PrefixedUlid,
    superseded_run_id: Option<PrefixedUlid>,
    status: CloseRunStatus,
    outcome: CloseRunOutcomeKind,
    emitted: Vec<JournalEntryId>,
    reversed_count: usize,
) -> Res<CloseReceiptV2> {
    let body_digest = cmd.body_digest()?;
    let composite = cmd.composite_input_digest()?;
    let variance = cmd.budget.variance_amount(cmd.functional_currency)?;
    Ok(CloseReceiptV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        origin_confirmed: true,
        receipt_id: receipt_id.to_owned(),
        intent_key: cmd.intent_key.clone(),
        org_id: cmd.org_id.clone(),
        body_digest,
        composite_input_digest: composite,
        financial_fingerprint: cmd.financial_fingerprint.clone(),
        close_run_id: run_id.clone(),
        superseded_run_id,
        status,
        outcome,
        policy_version: cmd.expected_policy_version.clone(),
        budget: Some(cmd.budget.clone()),
        budget_variance: Some(variance),
        readiness_snapshot_digest: Some(cmd.readiness_snapshot_digest.clone()),
        reversed_entry_count: reversed_count,
        emitted_entry_ids: emitted,
        replayed_without_new_run: false,
        refresh_required: false,
        warnings: vec![],
    })
}

fn assert_foreign_key_parents(conn: &Connection) -> Res {
    let fk_violations: bool = conn.prepare("PRAGMA foreign_key_check")?.exists([])?;
    assert!(
        !fk_violations,
        "PRAGMA foreign_key_check must report 0 rows"
    );

    let mut stmt = conn.prepare(
        "SELECT [table], group_concat([from], ',') \
         FROM pragma_foreign_key_list('fin_month_close_attempt_receipt') \
         GROUP BY id ORDER BY [table], id",
    )?;
    let attempt_fks: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    assert!(
        attempt_fks.contains(&("core_organization".into(), "org_id".into())),
        "attempt_receipt must FK core_organization(id): {attempt_fks:?}"
    );
    assert!(
        attempt_fks
            .iter()
            .filter(|(tbl, cols)| tbl == "fin_month_close_run" && cols == "org_id,close_run_id")
            .count()
            == 1,
        "attempt_receipt must FK fin_month_close_run(org_id, close_run_id): {attempt_fks:?}"
    );
    assert!(
        attempt_fks
            .iter()
            .filter(|(tbl, cols)| tbl == "fin_month_close_run" && cols == "org_id,superseded_run_id")
            .count()
            == 1,
        "attempt_receipt must FK fin_month_close_run(org_id, superseded_run_id): {attempt_fks:?}"
    );
    Ok(())
}

#[tokio::test]
async fn z167_file_upgrade_interrupt_retry_reopen_and_legacy_isolation() -> Res {
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir(&db_dir)?;
    let path = db_dir.join("month_close_z167.db");

    let org_a = org_id(10);
    let org_b = org_id(20);
    let host = setup_base_db(&path, &org_a, &org_b).await?;

    let legacy_a = ulid("mcr", 101)?;
    let legacy_b = ulid("mcr", 201)?;
    let precheck_a = PRECHECK_PASS_JCS;
    let stages_a = ALL_STAGES_JCS;
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        insert_run(
            conn,
            &legacy_a,
            &org_a,
            "RSBU",
            "2026-11",
            FP_1,
            None,
            precheck_a,
            stages_a,
            "SUCCEEDED",
            10_000,
        )?;
        insert_run(
            conn,
            &legacy_b,
            &org_b,
            "RSBU",
            "2026-11",
            FP_2,
            None,
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            20_000,
        )?;
        tx.commit()?;
    }

    // Interrupt 0019 upgrade before commit -> drop/rollback must leave 0 new tables & intact runs.
    let ddl = month_close_history_tables::upgrade_sql(false)?;
    let t_rb = Instant::now();
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute_batch(&ddl)?;
        // Drop without commit simulates process abort before commit.
        drop(tx);
    }
    let rollback_secs = t_rb.elapsed().as_secs_f64();
    eprintln!("J06c Z167 interrupted SQLite migration rollback time: {rollback_secs:.6}s");

    // Reopen file and confirm rollback left schema pre-0019 and original reports untouched.
    drop(host);
    let host = open_host(&path)?;
    {
        let org_a_c = org_a.clone();
        let legacy_a_c = legacy_a.clone();
        host.with_reader(move |conn| {
            let be = |e: aifina_store_sqlite::rusqlite::Error| {
                aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
            };
            let exists_after_abort: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='fin_month_close_attempt_receipt')",
                    [],
                    |r| r.get(0),
                )
                .map_err(be)?;
            assert!(
                !exists_after_abort,
                "aborted migration must leave no new tables on disk"
            );
            let runs_before: i64 = conn
                .query_row("SELECT COUNT(*) FROM fin_month_close_run", [], |r| r.get(0))
                .map_err(be)?;
            assert_eq!(runs_before, 2);
            let (rep, stg): (String, String) = conn
                .query_row(
                    "SELECT precheck_36_report_jcs, completed_stages_jcs FROM fin_month_close_run WHERE org_id=?1 AND id=?2",
                    params![org_a_c.as_str(), legacy_a_c.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(be)?;
            assert_eq!(rep, precheck_a);
            assert_eq!(stg, stages_a);
            Ok(())
        })
        .await?;
    }

    // Retry upgrade twice (idempotency check).
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        apply_month_close_history_migration(conn)?;
        apply_month_close_history_migration(conn)?;
        assert_foreign_key_parents(conn)?;
        tx.commit()?;
    }

    // Reopen file again to verify durable state on disk.
    drop(host);
    let host = open_host(&path)?;
    let actor_a = ActorId::from_parts(26, 0, 1);
    let ctx_a = tenant_ctx(&org_a, TENANT_A, actor_a.clone())?;
    let ctx_b = tenant_ctx(&org_b, TENANT_B, ActorId::from_parts(26, 0, 2))?;

    {
        let rx = host.begin_immediate_write().await?;
        let conn = rx.conn()?;
        assert_foreign_key_parents(conn)?;
        let runs_after: i64 =
            conn.query_row("SELECT COUNT(*) FROM fin_month_close_run", [], |r| r.get(0))?;
        let receipts_after: i64 = conn.query_row(
            "SELECT COUNT(*) FROM fin_month_close_attempt_receipt",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(runs_after, 2, "repeat migration must not add run rows");
        assert_eq!(
            receipts_after, 2,
            "repeat migration must not duplicate receipt rows"
        );

        let row_a = load_history_by_run_id(conn, &ctx_a, &legacy_a)?
            .ok_or("missing legacy_a in view after reopen")?;
        assert_eq!(row_a.origin_status, "LEGACY_V1_UNKNOWN");
        assert_eq!(row_a.schema_version, 1);
        assert_eq!(row_a.financial_fingerprint, FP_1);
        assert_eq!(row_a.intent_key, None);
        assert_eq!(row_a.policy_version, None);
        assert_eq!(row_a.budget_version, None);
        assert_eq!(row_a.budget_variance_minor, None);
        assert_eq!(row_a.readiness_snapshot_digest, None);
        assert_eq!(row_a.outcome_kind.as_deref(), Some("LEGACY_UNKNOWN"));

        // Cross-org isolation: Org A cannot see Org B's run, and vice versa.
        assert!(load_history_by_run_id(conn, &ctx_a, &legacy_b)?.is_none());
        assert!(load_history_by_run_id(conn, &ctx_b, &legacy_a)?.is_none());
        let row_b =
            load_history_by_run_id(conn, &ctx_b, &legacy_b)?.ok_or("missing legacy_b for org B")?;
        assert_eq!(row_b.financial_fingerprint, FP_2);

        // Original reports still intact alongside upgraded history view.
        let (rep, stg): (String, String) = conn.query_row(
            "SELECT precheck_36_report_jcs, completed_stages_jcs FROM fin_month_close_run WHERE org_id=?1 AND id=?2",
            params![org_a.as_str(), legacy_a.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(rep, precheck_a);
        assert_eq!(stg, stages_a);
        drop(rx);
    }

    // WORM: UPDATE and DELETE on receipt table must fail with ERR_WORM_IMMUTABLE.
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let upd_err = conn
            .execute(
                "UPDATE fin_month_close_attempt_receipt SET policy_version='p7' WHERE org_id=?1 AND close_run_id=?2",
                params![org_a.as_str(), legacy_a.as_str()],
            )
            .expect_err("WORM must block UPDATE on attempt_receipt");
        assert!(upd_err.to_string().contains("ERR_WORM_IMMUTABLE"));

        let del_err = conn
            .execute(
                "DELETE FROM fin_month_close_attempt_receipt WHERE org_id=?1 AND close_run_id=?2",
                params![org_a.as_str(), legacy_a.as_str()],
            )
            .expect_err("WORM must block DELETE on attempt_receipt");
        assert!(del_err.to_string().contains("ERR_WORM_IMMUTABLE"));
        drop(tx);
    }

    // Incompatible write version rejected; read-only historical access remains intact.
    let ver_err = reject_incompatible_write_version("1")
        .expect_err("legacy schemaVersion 1 must be rejected for writes");
    assert_eq!(ver_err.status, 422);
    assert_eq!(ver_err.code, "aifina.ledger.unsupported_close_version");

    // Z167 / Z161: reconciliation-only change with equal financial fingerprint stops stale
    // confirmations before fast return while allowing fresh v2 confirmations to supersede.
    let perms = ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ]);
    let r1 = build_readiness(&org_a, "p7", "snap-1", "wm-1", perms)?;
    let r2 = build_readiness(&org_a, "p7", "snap-2", "wm-2", perms)?;
    assert_ne!(r1.snapshot_digest, r2.snapshot_digest);
    let m1 = ulid("mcr", 301)?;
    let cmd1 = build_confirmation(
        "C1",
        &org_a,
        &actor_a,
        "p7",
        None,
        &r1.snapshot_digest,
        FP_1,
        "v1",
        10_000_000,
        6_000_000,
    );
    let rec1 = build_receipt_v2(
        &cmd1,
        "rcp-m1",
        &m1,
        None,
        CloseRunStatus::Succeeded,
        CloseRunOutcomeKind::ExecutedFresh,
        vec![entry_id(1)],
        0,
    )?;
    // (a) Stale confirmation carrying r1 against live r2 is stopped before fast return (409).
    let cmd_stale_r1 = build_confirmation(
        "C1-stale-r1",
        &org_a,
        &actor_a,
        "p7",
        Some(m1.clone()),
        &r1.snapshot_digest,
        FP_1,
        "v1",
        10_000_000,
        6_000_000,
    );
    let stale_err = validate_close_confirmation(
        &cmd_stale_r1,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m1),
        None,
        Some(&rec1),
    )
    .expect_err("stale confirmation carrying r1 against live r2 must fail before fast return");
    assert_eq!(stale_err.status, 409);
    assert_eq!(stale_err.code, "aifina.ledger.readiness_stale");

    // (b) Fresh confirmation carrying r2 supersedes M1 instead of false noop or deadlock.
    let cmd_reconciled_only = build_confirmation(
        "C1-retry-new-recon",
        &org_a,
        &actor_a,
        "p7",
        Some(m1.clone()),
        &r2.snapshot_digest,
        FP_1,
        "v1",
        10_000_000,
        6_000_000,
    );
    let recon_decision = validate_close_confirmation(
        &cmd_reconciled_only,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m1),
        None,
        Some(&rec1),
    )
    .expect("fresh confirmation with r2 must proceed to ExecuteNew");
    assert!(matches!(
        recon_decision,
        CloseAdmissionDecision::ExecuteNew {
            predecessor_run_id: Some(ref pred),
            ..
        } if pred == &m1
    ));

    // Legacy v1 receipt: replay by existing_by_key fails closed (409 legacy_origin_unknown),
    // while a fresh v2 confirmation replaces the legacy active run via ExecuteNew.
    let mut legacy_rec = rec1;
    legacy_rec.origin_confirmed = false;
    legacy_rec.readiness_snapshot_digest = None;
    let cmd_legacy_replay = build_confirmation(
        "C1",
        &org_a,
        &actor_a,
        "p7",
        None,
        &r2.snapshot_digest,
        FP_1,
        "v1",
        10_000_000,
        6_000_000,
    );
    let legacy_replay_err = validate_close_confirmation(
        &cmd_legacy_replay,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m1),
        Some(&legacy_rec),
        Some(&legacy_rec),
    )
    .expect_err("replay write by existing_by_key against legacy v1 origin must fail closed");
    assert_eq!(legacy_replay_err.status, 409);
    assert_eq!(
        legacy_replay_err.code,
        "aifina.ledger.legacy_origin_unknown"
    );

    let legacy_replace_decision = validate_close_confirmation(
        &cmd_reconciled_only,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m1),
        None,
        Some(&legacy_rec),
    )
    .expect("fresh v2 confirmation must supersede active legacy v1 run");
    assert!(matches!(
        legacy_replace_decision,
        CloseAdmissionDecision::ExecuteNew {
            predecessor_run_id: Some(ref pred),
            ..
        } if pred == &m1
    ));

    // Second-amount replay (examples/month.md#L3): plan 12_000_000, actual 13_500_000 (+1_500_000).
    let m1_alt = ulid("mcr", 302)?;
    let cmd1_alt = build_confirmation(
        "C1-alt",
        &org_a,
        &actor_a,
        "p7",
        None,
        &r1.snapshot_digest,
        FP_2,
        "v2",
        12_000_000,
        13_500_000,
    );
    let rec1_alt = build_receipt_v2(
        &cmd1_alt,
        "rcp-m1-alt",
        &m1_alt,
        None,
        CloseRunStatus::Succeeded,
        CloseRunOutcomeKind::ExecutedFresh,
        vec![entry_id(2)],
        0,
    )?;
    let mut cmd_stale_alt = cmd1_alt.clone();
    cmd_stale_alt.intent_key = "C1-alt-stale".to_owned();
    cmd_stale_alt.expected_predecessor_run_id = Some(m1_alt.clone());
    let stale_alt_err = validate_close_confirmation(
        &cmd_stale_alt,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m1_alt),
        None,
        Some(&rec1_alt),
    )
    .expect_err("second-amount stale confirmation carrying r1 against live r2 must fail");
    assert_eq!(stale_alt_err.status, 409);
    assert_eq!(stale_alt_err.code, "aifina.ledger.readiness_stale");

    let mut cmd_fresh_alt = cmd_stale_alt;
    cmd_fresh_alt.intent_key = "C1-alt-fresh".to_owned();
    cmd_fresh_alt.readiness_snapshot_digest = r2.snapshot_digest.clone();
    let fresh_alt_dec = validate_close_confirmation(
        &cmd_fresh_alt,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m1_alt),
        None,
        Some(&rec1_alt),
    )
    .expect("second-amount fresh confirmation with r2 must proceed to ExecuteNew");
    assert!(matches!(
        fresh_alt_dec,
        CloseAdmissionDecision::ExecuteNew {
            predecessor_run_id: Some(ref pred),
            ..
        } if pred == &m1_alt
    ));

    let mut legacy_alt = rec1_alt;
    legacy_alt.origin_confirmed = false;
    legacy_alt.readiness_snapshot_digest = None;
    let mut cmd_legacy_alt_replay = cmd1_alt;
    cmd_legacy_alt_replay.readiness_snapshot_digest = r2.snapshot_digest.clone();
    let legacy_alt_err = validate_close_confirmation(
        &cmd_legacy_alt_replay,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m1_alt),
        Some(&legacy_alt),
        Some(&legacy_alt),
    )
    .expect_err("second-amount replay against legacy v1 origin must fail closed");
    assert_eq!(legacy_alt_err.status, 409);
    assert_eq!(legacy_alt_err.code, "aifina.ledger.legacy_origin_unknown");
    Ok(())
}

#[tokio::test]
async fn z164_interrupted_c2_predecessor_guards_replay_and_old_reader() -> Res {
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir(&db_dir)?;
    let path = db_dir.join("month_close_z164.db");

    let org_a = org_id(11);
    let org_b = org_id(21);
    let host = setup_base_db(&path, &org_a, &org_b).await?;
    let actor_a = ActorId::from_parts(26, 0, 1);
    let ctx_a = tenant_ctx(&org_a, TENANT_A, actor_a.clone())?;
    let ctx_b = tenant_ctx(&org_b, TENANT_B, ActorId::from_parts(26, 0, 2))?;

    let m1 = ulid("mcr", 401)?;
    let m2 = ulid("mcr", 402)?;
    let m_running = ulid("mcr", 403)?;
    let m_jan = ulid("mcr", 404)?;
    let m_org_b = ulid("mcr", 405)?;

    let e_sale = entry_id(10);
    let e_m1 = entry_id(11);
    let e_m2 = entry_id(12);

    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        apply_month_close_history_migration(conn)?;

        insert_run(
            conn,
            &m1,
            &org_a,
            "RSBU",
            "2026-12",
            FP_1,
            None,
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            1_000,
        )?;
        record_confirmed_attempt_receipt(
            conn,
            &ctx_a,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 401)?,
                close_run_id: &m1,
                book_code: "RSBU",
                posting_period: "2026-12",
                is_year_reformation: false,
                intent_key: "C1",
                body_digest: SHA_A,
                composite_input_digest: SHA_B,
                financial_fingerprint: FP_1,
                actor_id: &actor_a.to_string(),
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 1,
                superseded_run_id: None,
                budget_version: "v1",
                currency_code: "RUB",
                budget_plan_minor: 10_000_000,
                budget_actual_minor: 6_000_000,
                readiness_snapshot_digest: SHA_C,
                warning_acks_jcs: None,
                source_versions_jcs: r#"{"budget":"v1"}"#,
                emitted_entry_ids_jcs: &format!(r#"["{e_m1}"]"#),
                reversed_entry_ids_jcs: "[]",
                osv_snapshot_jcs: r#"{"revenue":"900000"}"#,
                outcome_kind: "EXECUTED_FRESH",
                receipt_jcs: r#"{"run":"M1"}"#,
                recorded_at_ms: 1_100,
            },
        )?;

        // Negative guards: duplicate intent_key rejected.
        let dup_key_err = record_confirmed_attempt_receipt(
            conn,
            &ctx_a,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 491)?,
                close_run_id: &m1,
                book_code: "RSBU",
                posting_period: "2026-12",
                is_year_reformation: false,
                intent_key: "C1",
                body_digest: SHA_A,
                composite_input_digest: SHA_B,
                financial_fingerprint: FP_1,
                actor_id: &actor_a.to_string(),
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 1,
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
                recorded_at_ms: 1_101,
            },
        )
        .expect_err("duplicate intent_key must fail");
        assert_eq!(dup_key_err.status, 409);

        // Negative guard: is_complete=1 with verified_count=NULL must fail CHECK.
        let snap_err = conn
            .execute(
                "INSERT INTO fin_month_close_source_snap \
                 (id,org_id,close_run_id,source_kind,verified_count,is_complete,blocking_count,warning_count,recorded_at_ms) \
                 VALUES (?1,?2,?3,'EXPECTED_SHIFT',NULL,1,0,0,1100)",
                params![ulid("mcs", 401)?.as_str(), org_a.as_str(), m1.as_str()],
            )
            .expect_err("complete source snap without verified_count must fail");
        assert!(snap_err.to_string().contains("CHECK"));

        // Negative guard: self predecessor rejected.
        let self_err = conn
            .execute(
                "INSERT INTO fin_month_close_attempt_receipt \
                 (id,org_id,close_run_id,book_code,posting_period,is_year_reformation,schema_version,origin_status,\
                  intent_key,body_digest,composite_input_digest,financial_fingerprint,actor_id,permission_epoch,\
                  policy_version,period_lock_epoch,superseded_run_id,budget_version,currency_code,\
                  budget_plan_minor,budget_actual_minor,budget_variance_minor,readiness_snapshot_digest,\
                  source_versions_jcs,emitted_entry_ids_jcs,reversed_entry_ids_jcs,osv_snapshot_jcs,\
                  outcome_kind,receipt_jcs,recorded_at_ms) \
                 VALUES (?1,?2,?3,'RSBU','2026-12',0,2,'CONFIRMED_V2','C-self',?4,?4,?5,'u',1,'p7',1,?3,'v1','RUB',0,0,0,?4,'{}','[]','[]','{}','EXECUTED_FRESH','{}',1100)",
                params![ulid("mch", 492)?.as_str(), org_a.as_str(), m1.as_str(), SHA_A, FP_1],
            )
            .expect_err("self-referencing superseded_run_id must fail");
        assert!(
            self_err.to_string().contains("CHECK")
                || self_err.to_string().contains("ERR_CLOSE_PREDECESSOR_SELF")
        );

        // Negative guard: cross-period predecessor rejected.
        insert_run(
            conn,
            &m_jan,
            &org_a,
            "RSBU",
            "2027-01",
            FP_2,
            Some(&m1),
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            1_200,
        )?;
        let xp_err = record_confirmed_attempt_receipt(
            conn,
            &ctx_a,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 493)?,
                close_run_id: &m_jan,
                book_code: "RSBU",
                posting_period: "2027-01",
                is_year_reformation: false,
                intent_key: "C-xperiod",
                body_digest: SHA_A,
                composite_input_digest: SHA_B,
                financial_fingerprint: FP_2,
                actor_id: &actor_a.to_string(),
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 1,
                superseded_run_id: Some(&m1),
                budget_version: "v2",
                currency_code: "RUB",
                budget_plan_minor: 12_000_000,
                budget_actual_minor: 0,
                readiness_snapshot_digest: SHA_C,
                warning_acks_jcs: None,
                source_versions_jcs: "{}",
                emitted_entry_ids_jcs: "[]",
                reversed_entry_ids_jcs: "[]",
                osv_snapshot_jcs: "{}",
                outcome_kind: "SUPERSEDED_AND_REEXECUTED",
                receipt_jcs: "{}",
                recorded_at_ms: 1_200,
            },
        )
        .expect_err("cross-period predecessor must fail");
        assert!(xp_err.detail.contains("ERR_CLOSE_PREDECESSOR_MISMATCH"));
        assert_eq!(xp_err.status, 409);

        // Negative guard: cross-org predecessor rejected by FK on fin_month_close_run AND by receipt guard.
        let run_xo_err = insert_run(
            conn,
            &m_org_b,
            &org_b,
            "RSBU",
            "2026-12",
            FP_2,
            Some(&m1),
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            1_250,
        )
        .expect_err("fin_month_close_run FK must reject cross-org superseded_run_id");
        assert!(
            run_xo_err.to_string().contains("FOREIGN KEY"),
            "unexpected cross-org run error: {run_xo_err}"
        );
        let m_org_b_clean = ulid("mcr", 406)?;
        insert_run(
            conn,
            &m_org_b_clean,
            &org_b,
            "RSBU",
            "2026-12",
            FP_2,
            None,
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            1_251,
        )?;
        let xo_err = record_confirmed_attempt_receipt(
            conn,
            &ctx_b,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 494)?,
                close_run_id: &m_org_b_clean,
                book_code: "RSBU",
                posting_period: "2026-12",
                is_year_reformation: false,
                intent_key: "C-xorg",
                body_digest: SHA_A,
                composite_input_digest: SHA_B,
                financial_fingerprint: FP_2,
                actor_id: "org-b-actor",
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 1,
                superseded_run_id: Some(&m1),
                budget_version: "v1",
                currency_code: "RUB",
                budget_plan_minor: 100,
                budget_actual_minor: 100,
                readiness_snapshot_digest: SHA_C,
                warning_acks_jcs: None,
                source_versions_jcs: "{}",
                emitted_entry_ids_jcs: "[]",
                reversed_entry_ids_jcs: "[]",
                osv_snapshot_jcs: "{}",
                outcome_kind: "SUPERSEDED_AND_REEXECUTED",
                receipt_jcs: "{}",
                recorded_at_ms: 1_251,
            },
        )
        .expect_err("cross-org predecessor in receipt must fail");
        assert!(
            xo_err.detail.contains("ERR_CLOSE_PREDECESSOR_MISMATCH")
                || xo_err.detail.contains("ERR_CLOSE_RECEIPT_RUN_MISMATCH")
                || xo_err.detail.contains("FOREIGN KEY"),
            "unexpected cross-org error: {xo_err:?}"
        );

        // Negative guard: RUNNING predecessor rejected.
        insert_run(
            conn, &m_running, &org_a, "RSBU", "2026-12", FP_2, None, "{}", "[]", "RUNNING", 1_300,
        )?;
        let run_pred = ulid("mcr", 499)?;
        insert_run(
            conn,
            &run_pred,
            &org_a,
            "RSBU",
            "2026-12",
            FP_2,
            Some(&m_running),
            "{}",
            "[]",
            "RUNNING",
            1_301,
        )?;
        let st_err = record_confirmed_attempt_receipt(
            conn,
            &ctx_a,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 495)?,
                close_run_id: &run_pred,
                book_code: "RSBU",
                posting_period: "2026-12",
                is_year_reformation: false,
                intent_key: "C-running-pred",
                body_digest: SHA_A,
                composite_input_digest: SHA_B,
                financial_fingerprint: FP_2,
                actor_id: &actor_a.to_string(),
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 1,
                superseded_run_id: Some(&m_running),
                budget_version: "v1",
                currency_code: "RUB",
                budget_plan_minor: 100,
                budget_actual_minor: 100,
                readiness_snapshot_digest: SHA_C,
                warning_acks_jcs: None,
                source_versions_jcs: "{}",
                emitted_entry_ids_jcs: "[]",
                reversed_entry_ids_jcs: "[]",
                osv_snapshot_jcs: "{}",
                outcome_kind: "SUPERSEDED_AND_REEXECUTED",
                receipt_jcs: "{}",
                recorded_at_ms: 1_301,
            },
        )
        .expect_err("RUNNING predecessor must fail");
        assert!(
            st_err
                .detail
                .contains("ERR_CLOSE_PREDECESSOR_INVALID_STATUS")
        );
        assert_eq!(st_err.status, 409);

        tx.commit()?;
    }

    // Z164: interrupt C2 after marking M1 as SUPERSEDED before commit.
    let t_rb = Instant::now();
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute(
            "UPDATE fin_month_close_run SET status='SUPERSEDED' WHERE org_id=?1 AND id=?2 AND status='SUCCEEDED'",
            params![org_a.as_str(), m1.as_str()],
        )?;
        insert_run(
            conn,
            &m2,
            &org_a,
            "RSBU",
            "2026-12",
            FP_2,
            Some(&m1),
            "{}",
            "[]",
            "RUNNING",
            2_000,
        )?;
        // Drop without commit simulates crash after marking predecessor superseded.
        drop(tx);
    }
    let c2_rb_secs = t_rb.elapsed().as_secs_f64();
    eprintln!("J06c Z164 interrupted C2 rollback time: {c2_rb_secs:.6}s");

    {
        let rx = host.begin_immediate_write().await?;
        let conn = rx.conn()?;
        let m1_row = load_history_by_run_id(conn, &ctx_a, &m1)?.ok_or("missing m1")?;
        assert_eq!(
            m1_row.status, "SUCCEEDED",
            "interrupted C2 must leave M1 active"
        );
        assert!(load_history_by_run_id(conn, &ctx_a, &m2)?.is_none());
        drop(rx);
    }

    // Valid C2 commit: M1 -> SUPERSEDED, M2 -> SUCCEEDED (superseded_run_id = M1).
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute(
            "UPDATE fin_month_close_run SET status='SUPERSEDED' WHERE org_id=?1 AND id=?2 AND status='SUCCEEDED'",
            params![org_a.as_str(), m1.as_str()],
        )?;
        insert_run(
            conn,
            &m2,
            &org_a,
            "RSBU",
            "2026-12",
            FP_2,
            Some(&m1),
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            2_000,
        )?;
        record_confirmed_attempt_receipt(
            conn,
            &ctx_a,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 402)?,
                close_run_id: &m2,
                book_code: "RSBU",
                posting_period: "2026-12",
                is_year_reformation: false,
                intent_key: "C2",
                body_digest: SHA_D,
                composite_input_digest: SHA_C,
                financial_fingerprint: FP_2,
                actor_id: &actor_a.to_string(),
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 2,
                superseded_run_id: Some(&m1),
                budget_version: "v1",
                currency_code: "RUB",
                budget_plan_minor: 10_000_000,
                budget_actual_minor: 6_000_000,
                readiness_snapshot_digest: SHA_D,
                warning_acks_jcs: None,
                source_versions_jcs: r#"{"budget":"v1","shift":"S"}"#,
                emitted_entry_ids_jcs: &format!(r#"["{e_m2}"]"#),
                reversed_entry_ids_jcs: &format!(r#"["{e_m1}"]"#),
                osv_snapshot_jcs: r#"{"revenue":"1024000"}"#,
                outcome_kind: "SUPERSEDED_AND_REEXECUTED",
                receipt_jcs: r#"{"run":"M2","delta":"124000"}"#,
                recorded_at_ms: 2_100,
            },
        )?;
        tx.commit()?;
    }

    // Verify 1-to-1 reversal invariant and protection of source sale entry.
    verify_supersede_entry_sets(
        std::slice::from_ref(&e_m1),
        std::slice::from_ref(&e_m1),
        std::slice::from_ref(&e_m2),
        std::slice::from_ref(&e_sale),
    )?;
    assert_eq!(
        verify_supersede_entry_sets(
            std::slice::from_ref(&e_m1),
            &[e_m1.clone(), e_m1.clone()],
            std::slice::from_ref(&e_m2),
            std::slice::from_ref(&e_sale),
        )
        .expect_err("duplicate reversal must fail")
        .code,
        "aifina.ledger.duplicate_reversal"
    );
    assert_eq!(
        verify_supersede_entry_sets(
            &[e_m1.clone(), e_sale.clone()],
            &[e_m1.clone(), e_sale.clone()],
            std::slice::from_ref(&e_m2),
            &[e_sale],
        )
        .expect_err("reversing source sale must fail")
        .code,
        "aifina.ledger.source_sale_reversed"
    );

    // Replay C2 after commit, tampered C2 body, and stale competitor targeting M1.
    let perms = ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ]);
    let r2 = build_readiness(&org_a, "p7", "snap-c2", "wm-c2", perms)?;
    let cmd_c2 = build_confirmation(
        "C2",
        &org_a,
        &actor_a,
        "p7",
        Some(m1.clone()),
        &r2.snapshot_digest,
        FP_2,
        "v1",
        10_000_000,
        6_000_000,
    );
    let rec_c2 = build_receipt_v2(
        &cmd_c2,
        "rcp-m2",
        &m2,
        Some(m1.clone()),
        CloseRunStatus::Succeeded,
        CloseRunOutcomeKind::SupersededAndReexecuted,
        vec![e_m2],
        1,
    )?;
    let replay = validate_close_confirmation(
        &cmd_c2,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m2),
        Some(&rec_c2),
        Some(&rec_c2),
    )?;
    assert!(
        matches!(replay, CloseAdmissionDecision::ReplayStoredReceipt { receipt } if receipt.replayed_without_new_run)
    );

    let mut tampered = cmd_c2.clone();
    tampered.budget.actual_amount = WireMoney::new(6_000_001, CurrencyCode::RUB);
    let tamper_err = validate_close_confirmation(
        &tampered,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m2),
        Some(&rec_c2),
        Some(&rec_c2),
    )
    .expect_err("tampered C2 body must fail");
    assert_eq!(tamper_err.status, 409);
    assert_eq!(tamper_err.code, "aifina.idempotency.payload_mismatch");

    let mut stale_competitor = cmd_c2;
    stale_competitor.intent_key = "C2-competitor".to_owned();
    let stale_err = validate_close_confirmation(
        &stale_competitor,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m2),
        None,
        Some(&rec_c2),
    )
    .expect_err("competitor citing superseded M1 must fail");
    assert_eq!(stale_err.status, 409);
    assert_eq!(stale_err.code, "aifina.ledger.predecessor_mismatch");

    // Second-amount Z164 cycle on 2027-02 (plan 12_000_000, actual 13_500_000, variance +1_500_000,
    // revenue 1_150_000 -> 1_405_500, delta 255_500) verifying rollback, replay, tamper, stale
    // competitor, and dual reader isolation after reopen.
    let m1_b = ulid("mcr", 411)?;
    let m2_b = ulid("mcr", 412)?;
    let e_sale_b = entry_id(20);
    let e_m1_b = entry_id(21);
    let e_m2_b = entry_id(22);
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        insert_run(
            conn,
            &m1_b,
            &org_a,
            "RSBU",
            "2027-02",
            FP_1,
            None,
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            3_000,
        )?;
        record_confirmed_attempt_receipt(
            conn,
            &ctx_a,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 411)?,
                close_run_id: &m1_b,
                book_code: "RSBU",
                posting_period: "2027-02",
                is_year_reformation: false,
                intent_key: "C1-alt",
                body_digest: SHA_A,
                composite_input_digest: SHA_B,
                financial_fingerprint: FP_1,
                actor_id: &actor_a.to_string(),
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 1,
                superseded_run_id: None,
                budget_version: "v2",
                currency_code: "RUB",
                budget_plan_minor: 12_000_000,
                budget_actual_minor: 13_500_000,
                readiness_snapshot_digest: SHA_C,
                warning_acks_jcs: None,
                source_versions_jcs: r#"{"budget":"v2"}"#,
                emitted_entry_ids_jcs: &format!(r#"["{e_m1_b}"]"#),
                reversed_entry_ids_jcs: "[]",
                osv_snapshot_jcs: r#"{"revenue":"1150000"}"#,
                outcome_kind: "EXECUTED_FRESH",
                receipt_jcs: r#"{"run":"M1-alt"}"#,
                recorded_at_ms: 3_100,
            },
        )?;
        tx.commit()?;
    }
    let t_rb_alt = Instant::now();
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute(
            "UPDATE fin_month_close_run SET status='SUPERSEDED' WHERE org_id=?1 AND id=?2 AND status='SUCCEEDED'",
            params![org_a.as_str(), m1_b.as_str()],
        )?;
        insert_run(
            conn,
            &m2_b,
            &org_a,
            "RSBU",
            "2027-02",
            FP_2,
            Some(&m1_b),
            "{}",
            "[]",
            "RUNNING",
            4_000,
        )?;
        drop(tx);
    }
    let c2_alt_rb_secs = t_rb_alt.elapsed().as_secs_f64();
    eprintln!("J06c Z164 (alt) interrupted C2 rollback time: {c2_alt_rb_secs:.6}s");
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let m1_b_row = load_history_by_run_id(conn, &ctx_a, &m1_b)?.ok_or("missing m1_b")?;
        assert_eq!(m1_b_row.status, "SUCCEEDED");
        assert!(load_history_by_run_id(conn, &ctx_a, &m2_b)?.is_none());

        conn.execute(
            "UPDATE fin_month_close_run SET status='SUPERSEDED' WHERE org_id=?1 AND id=?2 AND status='SUCCEEDED'",
            params![org_a.as_str(), m1_b.as_str()],
        )?;
        insert_run(
            conn,
            &m2_b,
            &org_a,
            "RSBU",
            "2027-02",
            FP_2,
            Some(&m1_b),
            PRECHECK_PASS_JCS,
            ALL_STAGES_JCS,
            "SUCCEEDED",
            4_000,
        )?;
        record_confirmed_attempt_receipt(
            conn,
            &ctx_a,
            &ConfirmedAttemptReceiptInput {
                id: &ulid("mch", 412)?,
                close_run_id: &m2_b,
                book_code: "RSBU",
                posting_period: "2027-02",
                is_year_reformation: false,
                intent_key: "C2-alt",
                body_digest: SHA_D,
                composite_input_digest: SHA_C,
                financial_fingerprint: FP_2,
                actor_id: &actor_a.to_string(),
                permission_epoch: 1,
                policy_version: "p7",
                period_lock_epoch: 2,
                superseded_run_id: Some(&m1_b),
                budget_version: "v2",
                currency_code: "RUB",
                budget_plan_minor: 12_000_000,
                budget_actual_minor: 13_500_000,
                readiness_snapshot_digest: SHA_D,
                warning_acks_jcs: None,
                source_versions_jcs: r#"{"budget":"v2","shift":"S2"}"#,
                emitted_entry_ids_jcs: &format!(r#"["{e_m2_b}"]"#),
                reversed_entry_ids_jcs: &format!(r#"["{e_m1_b}"]"#),
                osv_snapshot_jcs: r#"{"revenue":"1405500"}"#,
                outcome_kind: "SUPERSEDED_AND_REEXECUTED",
                receipt_jcs: r#"{"run":"M2-alt","delta":"255500"}"#,
                recorded_at_ms: 4_100,
            },
        )?;
        tx.commit()?;
    }
    verify_supersede_entry_sets(
        std::slice::from_ref(&e_m1_b),
        std::slice::from_ref(&e_m1_b),
        std::slice::from_ref(&e_m2_b),
        std::slice::from_ref(&e_sale_b),
    )?;
    let cmd_c2_alt = build_confirmation(
        "C2-alt",
        &org_a,
        &actor_a,
        "p7",
        Some(m1_b.clone()),
        &r2.snapshot_digest,
        FP_2,
        "v2",
        12_000_000,
        13_500_000,
    );
    let rec_c2_alt = build_receipt_v2(
        &cmd_c2_alt,
        "rcp-m2-alt",
        &m2_b,
        Some(m1_b.clone()),
        CloseRunStatus::Succeeded,
        CloseRunOutcomeKind::SupersededAndReexecuted,
        vec![e_m2_b],
        1,
    )?;
    let replay_alt = validate_close_confirmation(
        &cmd_c2_alt,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m2_b),
        Some(&rec_c2_alt),
        Some(&rec_c2_alt),
    )?;
    assert!(
        matches!(replay_alt, CloseAdmissionDecision::ReplayStoredReceipt { receipt } if receipt.replayed_without_new_run)
    );
    let mut tampered_alt = cmd_c2_alt.clone();
    tampered_alt.budget.actual_amount = WireMoney::new(13_500_001, CurrencyCode::RUB);
    let tamper_alt_err = validate_close_confirmation(
        &tampered_alt,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m2_b),
        Some(&rec_c2_alt),
        Some(&rec_c2_alt),
    )
    .expect_err("second-amount tampered C2 body must fail");
    assert_eq!(tamper_alt_err.status, 409);
    assert_eq!(tamper_alt_err.code, "aifina.idempotency.payload_mismatch");
    let mut stale_alt_comp = cmd_c2_alt;
    stale_alt_comp.intent_key = "C2-alt-competitor".to_owned();
    let stale_alt_comp_err = validate_close_confirmation(
        &stale_alt_comp,
        &r2,
        org_a.as_str(),
        &actor_a.to_string(),
        "p7",
        perms,
        Some(&m2_b),
        None,
        Some(&rec_c2_alt),
    )
    .expect_err("second-amount competitor citing superseded m1_b must fail");
    assert_eq!(stale_alt_comp_err.status, 409);
    assert_eq!(
        stale_alt_comp_err.code,
        "aifina.ledger.predecessor_mismatch"
    );

    // Reopen file and confirm old reader (`MonthCloseQuery::Runs`) + new history view both work.
    drop(host);
    let host = open_host(&path)?;
    host.with_reader(move |conn| {
        let be = |e: String| aifina_store_sqlite::standalone_db_opener::SqliteOpenError::Backend(e);
        let m1_after = load_history_by_run_id(conn, &ctx_a, &m1)
            .map_err(|e| be(e.to_string()))?
            .ok_or_else(|| be("missing m1".into()))?;
        let m2_after = load_history_by_intent_key(conn, &ctx_a, "C2")
            .map_err(|e| be(e.to_string()))?
            .ok_or_else(|| be("missing C2".into()))?;
        assert_eq!(m1_after.status, "SUPERSEDED");
        assert_eq!(m1_after.budget_variance_minor, Some(-4_000_000));
        assert_eq!(m2_after.status, "SUCCEEDED");
        assert_eq!(m2_after.superseded_run_id.as_deref(), Some(m1.as_str()));
        assert_eq!(m2_after.budget_variance_minor, Some(-4_000_000));

        let m1_b_after = load_history_by_run_id(conn, &ctx_a, &m1_b)
            .map_err(|e| be(e.to_string()))?
            .ok_or_else(|| be("missing m1_b".into()))?;
        let m2_b_after = load_history_by_intent_key(conn, &ctx_a, "C2-alt")
            .map_err(|e| be(e.to_string()))?
            .ok_or_else(|| be("missing C2-alt".into()))?;
        assert_eq!(m1_b_after.status, "SUPERSEDED");
        assert_eq!(m1_b_after.budget_variance_minor, Some(1_500_000));
        assert_eq!(m2_b_after.status, "SUCCEEDED");
        assert_eq!(m2_b_after.superseded_run_id.as_deref(), Some(m1_b.as_str()));
        assert_eq!(m2_b_after.budget_variance_minor, Some(1_500_000));

        // Real adapter reader `MonthCloseQuery::Runs` returns both superseded & active runs
        // for Org A and zero foreign runs for Org B on both periods.
        for (period, exp_sup, exp_act, exp_var) in [
            ("2026-12", m1.as_str(), m2.as_str(), "-4000000"),
            ("2027-02", m1_b.as_str(), m2_b.as_str(), "1500000"),
        ] {
            let runs_val = month_close_query(
                conn,
                &ctx_a,
                MonthCloseQuery::Runs {
                    book_code: BookScope::Rsbu,
                    posting_period: period.to_owned(),
                },
            )
            .map_err(|e| be(e.to_string()))?;
            let runs = runs_val["runs"]
                .as_array()
                .ok_or_else(|| be("missing runs array".into()))?;
            let sup_item = runs
                .iter()
                .find(|r| r["id"] == exp_sup)
                .ok_or_else(|| be(format!("missing superseded {exp_sup} in {period}")))?;
            assert_eq!(sup_item["status"], "SUPERSEDED");
            let act_item = runs
                .iter()
                .find(|r| r["id"] == exp_act)
                .ok_or_else(|| be(format!("missing active {exp_act} in {period}")))?;
            assert_eq!(act_item["status"], "SUCCEEDED");
            assert_eq!(act_item["budgetVariance"]["minor"], exp_var);
            assert_eq!(act_item["budgetVariance"]["currency"], "RUB");
            let active_in_reader = runs.iter().filter(|r| r["status"] == "SUCCEEDED").count();
            assert_eq!(active_in_reader, 1);

            let runs_b_val = month_close_query(
                conn,
                &ctx_b,
                MonthCloseQuery::Runs {
                    book_code: BookScope::Rsbu,
                    posting_period: period.to_owned(),
                },
            )
            .map_err(|e| be(e.to_string()))?;
            let runs_b = runs_b_val["runs"]
                .as_array()
                .ok_or_else(|| be("missing Org B runs array".into()))?;
            assert!(
                !runs_b
                    .iter()
                    .any(|r| r["id"] == exp_sup || r["id"] == exp_act),
                "Org B must not see Org A's runs via MonthCloseQuery::Runs in {period}"
            );
        }

        // Cross-org: Org B cannot read Org A's C2/C2-alt receipts or runs.
        assert!(
            load_history_by_intent_key(conn, &ctx_b, "C2")
                .map_err(|e| be(e.to_string()))?
                .is_none()
        );
        assert!(
            load_history_by_intent_key(conn, &ctx_b, "C2-alt")
                .map_err(|e| be(e.to_string()))?
                .is_none()
        );
        let mut stmt = conn
            .prepare(
                "SELECT id, status FROM fin_month_close_run \
                 WHERE org_id=?1 AND book_code='RSBU' AND posting_period='2026-12' \
                 ORDER BY started_at ASC, id ASC",
            )
            .map_err(|e| be(e.to_string()))?;
        let rows_a: Vec<(String, String)> = stmt
            .query_map(params![org_a.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| be(e.to_string()))?
            .collect::<Result<_, _>>()
            .map_err(|e| be(e.to_string()))?;
        assert!(
            rows_a
                .iter()
                .any(|(id, st)| id == m1.as_str() && st == "SUPERSEDED")
        );
        assert!(
            rows_a
                .iter()
                .any(|(id, st)| id == m2.as_str() && st == "SUCCEEDED")
        );
        let active_count = rows_a.iter().filter(|(_, st)| st == "SUCCEEDED").count();
        assert_eq!(active_count, 1, "exactly one active SUCCEEDED run M2");
        let org_b_runs_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM fin_month_close_run WHERE org_id=?1 AND id IN (?2,?3,?4,?5)",
                params![
                    org_b.as_str(),
                    m1.as_str(),
                    m2.as_str(),
                    m1_b.as_str(),
                    m2_b.as_str()
                ],
                |r| r.get(0),
            )
            .map_err(|e| be(e.to_string()))?;
        assert_eq!(org_b_runs_cnt, 0, "Org B must see zero of Org A's runs");
        Ok(())
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn z162_d1_decision_and_late_doc_posting_link_guards() -> Res {
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir(&db_dir)?;
    let path = db_dir.join("month_close_z162.db");

    let org_a = org_id(12);
    let org_b = org_id(22);
    let ctx_a = tenant_ctx(&org_a, TENANT_A, ActorId::from_parts(26, 0, 1))?;
    let ctx_b = tenant_ctx(&org_b, TENANT_B, ActorId::from_parts(26, 0, 2))?;
    let host = setup_base_db(&path, &org_a, &org_b).await?;

    let doc_1 = ulid("doc", 701)?;
    let d1_ok = ulid("drf", 701)?;
    let d1_rej = ulid("drf", 702)?;
    let ent_1 = entry_id(701);

    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    apply_month_close_history_migration(conn)?;

    // Verify D1 decision table has NO posting_group_id / entry_id columns.
    let cols: Vec<String> = {
        let mut stmt =
            conn.prepare("SELECT name FROM pragma_table_info('fin_late_doc_date_decision')")?;
        stmt.query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?
    };
    assert!(!cols.iter().any(|c| c == "posting_group_id"));
    assert!(!cols.iter().any(|c| c == "entry_id"));

    // Seed a genuine sealed journal entry as FK anchor (Z162: 124_000 revenue -> net -124_000).
    let dacc = ulid("acc", 701)?;
    let dver = ulid("acc", 801)?;
    let cacc = ulid("acc", 702)?;
    let cver = ulid("acc", 802)?;
    let lid_1 = PrefixedUlid::generate("jrn")?;
    let lid_2 = PrefixedUlid::generate("jrn")?;
    let corr_id = PrefixedUlid::generate("jcr")?;
    let pg_1 = ent_1.clone();
    for (acc, ver, code) in [(&dacc, &dver, "62"), (&cacc, &cver, "90")] {
        conn.execute(
            "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) \
             VALUES(?1,?2,1,?3,'active_passive','RUB','2026-01-01','SHARED')",
            params![acc.as_str(), org_a.as_str(), code],
        )?;
        conn.execute(
            "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) \
             VALUES(?1,?2,1,?3,?4,'balance','active_passive',1,'{}','/','2026-01-01',1,0)",
            params![ver.as_str(), org_a.as_str(), acc.as_str(), code],
        )?;
    }
    let slice_hex = FP_1;
    let payload = serde_json::json!({
        "id": ent_1.as_str(),
        "identities": [{
            "id": ent_1.as_str(),
            "lineIds": [lid_1.as_str(), lid_2.as_str()],
            "pairIds": [corr_id.as_str()],
            "analyticSlices": [slice_hex, slice_hex],
            "reversal": serde_json::Value::Null,
        }],
        "posting": {
            "taxPeriodNu": serde_json::Value::Null,
            "vatPeriod": serde_json::Value::Null,
            "vatSheetKind": serde_json::Value::Null,
            "functionalCurrency": "RUB",
            "reconBridgeCode": "SCOPE_MGMT_ONLY",
            "documentId": doc_1.as_str(),
            "occurredOn": "2026-12-30",
            "docSignedOn": "2026-12-30",
            "edoReceivedOn": serde_json::Value::Null,
            "economicDate": "2026-12-30",
            "entries": [{
                "bookCode": "MGMT",
                "occurredOn": "2026-12-30",
                "lines": [
                    {
                        "leg": {
                            "accountVersionId": dver.as_str(),
                            "side": "debit",
                            "amount": { "currency": "RUB", "minor": "124000" },
                            "baseAmount": { "currency": "RUB", "minor": "124000" },
                            "hotSlots": {}
                        },
                        "nuAmount": { "currency": "RUB", "minor": "0" },
                        "qtyMicro": "0"
                    },
                    {
                        "leg": {
                            "accountVersionId": cver.as_str(),
                            "side": "credit",
                            "amount": { "currency": "RUB", "minor": "124000" },
                            "baseAmount": { "currency": "RUB", "minor": "124000" },
                            "hotSlots": {}
                        },
                        "nuAmount": { "currency": "RUB", "minor": "0" },
                        "qtyMicro": "0"
                    }
                ],
                "pairs": [{
                    "debitLineNo": 1,
                    "creditLineNo": 2,
                    "baseAmount": { "currency": "RUB", "minor": "124000" },
                    "nuAmount": { "currency": "RUB", "minor": "0" }
                }]
            }]
        }
    })
    .to_string();
    conn.execute(
        "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,source_document_id,recon_bridge_code,is_sensitive_entry,direction_id) \
         VALUES(?1,?2,1,?3,1,'2026-12-30',?4,?5,'SCOPE_MGMT_ONLY',0,NULL)",
        params![pg_1.as_str(), org_a.as_str(), ent_1.as_str(), payload, doc_1.as_str()],
    )?;
    conn.execute(
        "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,sequence,book_code,occurred_on,economic_date,doc_signed_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code,request_hash,group_count,exact_emissions,is_sensitive_entry,direction_id,document_id) \
         VALUES(?1,?2,1,?1,?3,1,'MGMT','2026-12-30','2026-12-30','2026-12-30','2026-12',1,'late shift S','regular',0,'usr_01','RUB','SCOPE_MGMT_ONLY',?4,1,'[\"MGMT\"]',0,NULL,?5)",
        params![ent_1.as_str(), org_a.as_str(), pg_1.as_str(), FP_1, doc_1.as_str()],
    )?;
    for (line_no, (lid, ver, side)) in [
        (1_i64, (&lid_1, &dver, "debit")),
        (2_i64, (&lid_2, &cver, "credit")),
    ] {
        conn.execute(
            "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code,analytic_slice_blake3) \
             VALUES(?1,?2,1,?3,'MGMT',?4,?5,?6,124000,'RUB',124000,0,0,0,0,'SCOPE_MGMT_ONLY',?7)",
            params![lid.as_str(), org_a.as_str(), ent_1.as_str(), line_no, side, ver.as_str(), slice_hex],
        )?;
    }
    conn.execute(
        "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry,direction_id) \
         VALUES(?1,?2,?3,'MGMT',1,2,?4,?5,124000,0,0,NULL)",
        params![corr_id.as_str(), org_a.as_str(), ent_1.as_str(), dver.as_str(), cver.as_str()],
    )?;
    conn.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,1,'usr_01')",
        params![org_a.as_str(), ent_1.as_str()],
    )?;

    conn.execute(
        "INSERT INTO fin_late_doc_date_decision \
         (id,org_id,book_code,document_id,external_part_key,economic_date,received_on,selected_date,\
          target_period,schema_version,intent_key,body_digest,actor_id,policy_version,reason,\
          expected_period_epoch,expected_document_version,currency_code,amount_minor,resolution,\
          reopen_approval_id,decision_digest,decided_at_ms) \
         VALUES (?1,?2,'MGMT',?3,'shift-S','2026-12-30','2027-01-03','2026-12-30',\
                 '2026-12',2,'D1-ok',?4,'chief','p7','late shift verified',1,'v1','RUB',-124000,\
                 'admit_original_period',NULL,?5,1000)",
        params![d1_ok.as_str(), org_a.as_str(), doc_1.as_str(), SHA_A, SHA_B],
    )?;
    conn.execute(
        "INSERT INTO fin_late_doc_date_decision \
         (id,org_id,book_code,document_id,external_part_key,economic_date,received_on,selected_date,\
          target_period,schema_version,intent_key,body_digest,actor_id,policy_version,reason,\
          expected_period_epoch,expected_document_version,currency_code,amount_minor,resolution,\
          reopen_approval_id,decision_digest,decided_at_ms) \
         VALUES (?1,?2,'MGMT',?3,'shift-R','2026-12-30','2027-01-03','2026-12-30',\
                 '2026-12',2,'D1-rej',?4,'chief','p7','needs methodologist',1,'v1','RUB',-124000,\
                 'reject_to_methodologist',NULL,?5,1001)",
        params![d1_rej.as_str(), org_a.as_str(), doc_1.as_str(), SHA_A, SHA_C],
    )?;

    let try_link = |link_id: u64,
                    org: &OrgId,
                    part: &str,
                    dec_id: &PrefixedUlid,
                    dec_digest: &str,
                    post_key: &str,
                    period: &str,
                    amt: i64| {
        let lid = ulid("mcl", link_id).expect("ulid");
        conn.execute(
            "INSERT INTO fin_late_doc_posting_link \
             (id,org_id,book_code,document_id,external_part_key,decision_id,decision_digest,\
              posting_intent_key,body_digest,entry_id,posting_group_id,target_period,close_run_id,\
              origin,recon_bridge_code,currency_code,net_amount_minor,nu_amount_minor,actor_id,\
              pack_sha256,rule_snapshot_hash,posted_at_ms) \
             VALUES (?1,?2,'MGMT',?3,?4,?5,?6,?7,?8,?9,?10,?11,NULL,'shift','SCOPE_MGMT_ONLY','RUB',?12,0,'chief',?13,?13,2000)",
            params![
                lid.as_str(), org.as_str(), doc_1.as_str(), part, dec_id.as_str(),
                dec_digest, post_key, SHA_D, ent_1.as_str(), pg_1.as_str(), period, amt, FP_1
            ],
        )
    };

    assert!(
        try_link(
            1, &org_a, "shift-S", &d1_ok, SHA_B, "D1-ok", "2026-12", -124_000
        )
        .unwrap_err()
        .to_string()
        .contains("ERR_LATE_POSTING_REUSES_D1_KEY")
    );
    assert!(
        try_link(
            2, &org_a, "shift-S", &d1_ok, SHA_D, "P-2", "2026-12", -124_000
        )
        .unwrap_err()
        .to_string()
        .contains("ERR_LATE_DECISION_DIGEST_MISMATCH")
    );
    assert!(
        try_link(
            3, &org_a, "shift-R", &d1_rej, SHA_C, "P-3", "2026-12", -124_000
        )
        .unwrap_err()
        .to_string()
        .contains("ERR_LATE_DECISION_NOT_POSTABLE")
    );
    assert!(
        try_link(
            4, &org_a, "shift-S", &d1_ok, SHA_B, "P-4", "2027-01", -124_000
        )
        .unwrap_err()
        .to_string()
        .contains("ERR_LATE_PERIOD_MISMATCH")
    );
    assert!(
        try_link(
            5, &org_a, "shift-S", &d1_ok, SHA_B, "P-5", "2026-12", 124_000
        )
        .unwrap_err()
        .to_string()
        .contains("ERR_LATE_AMOUNT_MISMATCH")
    );
    // Cross-org link rejected.
    assert!(
        try_link(
            6, &org_b, "shift-S", &d1_ok, SHA_B, "P-6", "2026-12", -124_000
        )
        .is_err()
    );

    // Valid link succeeds once; duplicate external_part_key rejected.
    try_link(
        7, &org_a, "shift-S", &d1_ok, SHA_B, "P-ok", "2026-12", -124_000,
    )?;
    let dup_part = try_link(
        8, &org_a, "shift-S", &d1_ok, SHA_B, "P-dup", "2026-12", -124_000,
    )
    .unwrap_err()
    .to_string();
    assert!(
        dup_part.contains("UNIQUE") || dup_part.contains("fin_late_doc_posting_part_uq"),
        "unexpected duplicate part error: {dup_part}"
    );

    let links_a: i64 = conn.query_row(
        "SELECT COUNT(*) FROM fin_late_doc_posting_link WHERE org_id=?1",
        params![org_a.as_str()],
        |r| r.get(0),
    )?;
    let links_b: i64 = conn.query_row(
        "SELECT COUNT(*) FROM fin_late_doc_posting_link WHERE org_id=?1",
        params![org_b.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(links_a, 1);
    assert_eq!(links_b, 0);

    // Second-amount Z162 replay (shift-S2, 255_500 / -255_500) exercising the real
    // `record_late_doc_posting_link` adapter helper: fresh insert, idempotent replay,
    // body digest tamper 409, amount mismatch 409, cross-org 409, and WORM protection.
    let doc_2 = ulid("doc", 702)?;
    let d1_ok_v2 = ulid("drf", 703)?;
    let ent_2 = entry_id(702);
    let pg_2 = ent_2.clone();
    let lid_3 = PrefixedUlid::generate("jrn")?;
    let lid_4 = PrefixedUlid::generate("jrn")?;
    let corr_2 = PrefixedUlid::generate("jcr")?;
    let payload_2 = serde_json::json!({
        "id": ent_2.as_str(),
        "identities": [{
            "id": ent_2.as_str(),
            "lineIds": [lid_3.as_str(), lid_4.as_str()],
            "pairIds": [corr_2.as_str()],
            "analyticSlices": [slice_hex, slice_hex],
            "reversal": serde_json::Value::Null,
        }],
        "posting": {
            "taxPeriodNu": serde_json::Value::Null,
            "vatPeriod": serde_json::Value::Null,
            "vatSheetKind": serde_json::Value::Null,
            "functionalCurrency": "RUB",
            "reconBridgeCode": "SCOPE_MGMT_ONLY",
            "documentId": doc_2.as_str(),
            "occurredOn": "2026-12-30",
            "docSignedOn": "2026-12-30",
            "edoReceivedOn": serde_json::Value::Null,
            "economicDate": "2026-12-30",
            "entries": [{
                "bookCode": "MGMT",
                "occurredOn": "2026-12-30",
                "lines": [
                    {
                        "leg": {
                            "accountVersionId": dver.as_str(),
                            "side": "debit",
                            "amount": { "currency": "RUB", "minor": "255500" },
                            "baseAmount": { "currency": "RUB", "minor": "255500" },
                            "hotSlots": {}
                        },
                        "nuAmount": { "currency": "RUB", "minor": "0" },
                        "qtyMicro": "0"
                    },
                    {
                        "leg": {
                            "accountVersionId": cver.as_str(),
                            "side": "credit",
                            "amount": { "currency": "RUB", "minor": "255500" },
                            "baseAmount": { "currency": "RUB", "minor": "255500" },
                            "hotSlots": {}
                        },
                        "nuAmount": { "currency": "RUB", "minor": "0" },
                        "qtyMicro": "0"
                    }
                ],
                "pairs": [{
                    "debitLineNo": 1,
                    "creditLineNo": 2,
                    "baseAmount": { "currency": "RUB", "minor": "255500" },
                    "nuAmount": { "currency": "RUB", "minor": "0" }
                }]
            }]
        }
    })
    .to_string();
    conn.execute(
        "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,source_document_id,recon_bridge_code,is_sensitive_entry,direction_id) \
         VALUES(?1,?2,1,?3,2,'2026-12-30',?4,?5,'SCOPE_MGMT_ONLY',0,NULL)",
        params![pg_2.as_str(), org_a.as_str(), ent_2.as_str(), payload_2, doc_2.as_str()],
    )?;
    conn.execute(
        "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,sequence,book_code,occurred_on,economic_date,doc_signed_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code,request_hash,group_count,exact_emissions,is_sensitive_entry,direction_id,document_id) \
         VALUES(?1,?2,1,?1,?3,2,'MGMT','2026-12-30','2026-12-30','2026-12-30','2026-12',2,'late shift S2','regular',0,'usr_01','RUB','SCOPE_MGMT_ONLY',?4,1,'[\"MGMT\"]',0,NULL,?5)",
        params![ent_2.as_str(), org_a.as_str(), pg_2.as_str(), FP_2, doc_2.as_str()],
    )?;
    for (line_no, (lid, ver, side)) in [
        (1_i64, (&lid_3, &dver, "debit")),
        (2_i64, (&lid_4, &cver, "credit")),
    ] {
        conn.execute(
            "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code,analytic_slice_blake3) \
             VALUES(?1,?2,1,?3,'MGMT',?4,?5,?6,255500,'RUB',255500,0,0,0,0,'SCOPE_MGMT_ONLY',?7)",
            params![lid.as_str(), org_a.as_str(), ent_2.as_str(), line_no, side, ver.as_str(), slice_hex],
        )?;
    }
    conn.execute(
        "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry,direction_id) \
         VALUES(?1,?2,?3,'MGMT',1,2,?4,?5,255500,0,0,NULL)",
        params![corr_2.as_str(), org_a.as_str(), ent_2.as_str(), dver.as_str(), cver.as_str()],
    )?;
    conn.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,2,'usr_01')",
        params![org_a.as_str(), ent_2.as_str()],
    )?;
    conn.execute(
        "INSERT INTO fin_late_doc_date_decision \
         (id,org_id,book_code,document_id,external_part_key,economic_date,received_on,selected_date,\
          target_period,schema_version,intent_key,body_digest,actor_id,policy_version,reason,\
          expected_period_epoch,expected_document_version,currency_code,amount_minor,resolution,\
          reopen_approval_id,decision_digest,decided_at_ms) \
         VALUES (?1,?2,'MGMT',?3,'shift-S2','2026-12-30','2027-01-03','2026-12-30',\
                 '2026-12',2,'D1-ok-v2',?4,'chief','p7','late shift S2 verified',1,'v2','RUB',-255500,\
                 'admit_original_period',NULL,?5,1002)",
        params![d1_ok_v2.as_str(), org_a.as_str(), doc_2.as_str(), SHA_A, SHA_D],
    )?;

    let ent_2_ulid = PrefixedUlid::parse(ent_2.as_str())?;
    let pg_2_ulid = PrefixedUlid::parse(pg_2.as_str())?;
    let link_2_id = ulid("mcl", 12)?;
    let link_2_input = LateDocPostingLinkInput {
        id: &link_2_id,
        book_code: "MGMT",
        document_id: &doc_2,
        external_part_key: "shift-S2",
        decision_id: &d1_ok_v2,
        decision_digest: SHA_D,
        posting_intent_key: "P-ok-v2",
        body_digest: SHA_A,
        entry_id: &ent_2_ulid,
        posting_group_id: &pg_2_ulid,
        target_period: "2026-12",
        close_run_id: None,
        origin: "shift_import",
        recon_bridge_code: "SCOPE_MGMT_ONLY",
        currency_code: "RUB",
        net_amount_minor: -255_500,
        nu_amount_minor: 0,
        pack_sha256: FP_2,
        rule_snapshot_hash: FP_2,
        posted_at_ms: 2_002,
    };

    // Wrong amount (-250_000 vs -255_500) -> 409 ERR_LATE_AMOUNT_MISMATCH.
    let mut bad_amt = link_2_input.clone();
    bad_amt.posting_intent_key = "P-bad-amt-v2";
    bad_amt.net_amount_minor = -250_000;
    let bad_amt_err = record_late_doc_posting_link(conn, &ctx_a, &bad_amt)
        .expect_err("second-amount mismatch must fail");
    assert_eq!(bad_amt_err.status, 409);
    assert!(bad_amt_err.detail.contains("ERR_LATE_AMOUNT_MISMATCH"));

    // Cross-org link under ctx_b -> 409 ERR_LATE_DECISION_SCOPE_MISMATCH.
    let mut xorg_link = link_2_input.clone();
    xorg_link.posting_intent_key = "P-xorg-v2";
    let xorg_err = record_late_doc_posting_link(conn, &ctx_b, &xorg_link)
        .expect_err("second-amount cross-org link must fail");
    assert_eq!(xorg_err.status, 409);
    assert!(xorg_err.detail.contains("ERR_LATE_DECISION_SCOPE_MISMATCH"));

    // Fresh insert -> (link_2_id, false); idempotent replay -> (link_2_id, true).
    let (inserted_id, replayed_first) = record_late_doc_posting_link(conn, &ctx_a, &link_2_input)?;
    assert_eq!(inserted_id, link_2_id);
    assert!(!replayed_first);
    let (replayed_id, replayed_second) = record_late_doc_posting_link(conn, &ctx_a, &link_2_input)?;
    assert_eq!(replayed_id, link_2_id);
    assert!(replayed_second);

    // Same posting_intent_key with tampered body_digest -> 409 payload_mismatch.
    let mut tampered_link = link_2_input;
    tampered_link.body_digest = SHA_C;
    let tamper_link_err = record_late_doc_posting_link(conn, &ctx_a, &tampered_link)
        .expect_err("second-amount tampered posting link body must fail");
    assert_eq!(tamper_link_err.status, 409);
    assert_eq!(tamper_link_err.code, "aifina.idempotency.payload_mismatch");

    let links_a_after: i64 = conn.query_row(
        "SELECT COUNT(*) FROM fin_late_doc_posting_link WHERE org_id=?1",
        params![org_a.as_str()],
        |r| r.get(0),
    )?;
    let links_b_after: i64 = conn.query_row(
        "SELECT COUNT(*) FROM fin_late_doc_posting_link WHERE org_id=?1",
        params![org_b.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(links_a_after, 2);
    assert_eq!(links_b_after, 0);

    // WORM on D1 decision and posting link.
    assert!(
        conn.execute(
            "UPDATE fin_late_doc_date_decision SET reason='tampered' WHERE org_id=?1 AND id=?2",
            params![org_a.as_str(), d1_ok.as_str()],
        )
        .unwrap_err()
        .to_string()
        .contains("ERR_WORM_IMMUTABLE")
    );
    assert!(
        conn.execute(
            "DELETE FROM fin_late_doc_posting_link WHERE org_id=?1",
            params![org_a.as_str()],
        )
        .unwrap_err()
        .to_string()
        .contains("ERR_WORM_IMMUTABLE")
    );
    tx.commit()?;
    Ok(())
}
