//! Live encrypted SQLite 3.54+ STRICT (`sqlite3mc 2.8.0`) integration tests for `J06e`:
//! transactional single-writer (`BEGIN IMMEDIATE`) confirmed month-close execution,
//! budget-revision verification on date, predecessor superseding, abort-before-commit rollback,
//! concurrent two-writer contention, lost-reply replay, tampered-body refusal, `D1`-bound late
//! shift posting, file reopen durability, and legacy v1 non-fabrication (`Z161`, `Z162`, `Z164`,
//! `Z167`).
#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, JournalEntryId, OrgId,
    PrefixedUlid, SessionId, TenantCtx, TenantId, WireMoney, domain::temporal::TemporalSlice,
    jcs_sha256_hex,
};
use aifina_ledger::adapters::periods::SOFT_POST;
use aifina_ledger::application::coa_profile_loader::{CoaLoaderConfig, CoaProfileLoader};
use aifina_ledger::application::month_close_admission::{CloseAdmissionOutcome, CloseIntakeGate};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::CloseRunStatus;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseConfirmationV2, LEGACY_CLOSE_SCHEMA_V1,
    verify_supersede_entry_sets,
};
use aifina_ledger::domain::month_close::precheck::{PrecheckReport, PrecheckSeverity};
use aifina_ledger::domain::month_close::readiness::{
    ExceptionStatus, MandatorySourcePorts, ReadinessAggregationInput, ReadinessException,
    ReadinessPermissions, ReadinessProviderKind,
};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, budget_version_tables};
use aifina_store_sqlite::adapters::{
    apply_data_plane_migrations,
    coa::SqliteCoaRepository,
    journal,
    month_close::{
        self, BudgetVerificationBinding, LateDocDateDecisionInput, LateDocPostingLinkInput,
        SqliteConfirmedCloseRequest, apply_month_close_history_migration,
        compute_close_financial_fingerprint_sqlite, compute_close_readiness_sqlite,
        execute_confirmed_month_close_sqlite,
        history::{load_history_by_intent_key, load_history_by_run_id},
        load_receipt_v2_by_intent_key, load_receipt_v2_by_run_id, record_late_doc_date_decision,
        record_late_doc_posting_link,
    },
};
use aifina_store_sqlite::rusqlite::{Connection, params};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile,
};
use aifina_testkit::month_close_fixtures::{
    close_elections_json, rub_json, seed_month_close_tax_pack_sql,
    seed_weekday_production_calendar_sql,
};
use serde_json::{Value, json};
use tempfile::TempDir;

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const DB_KEY: [u8; 32] = [21; 32];
const TENANT_A: &str = "ten_01J000000000000000000000A1";
const TENANT_B: &str = "ten_01J000000000000000000000B2";
const RSBU_COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MGMT_COA: &str = include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");
const PERIOD_DEC: &str = "2026-12";
const AS_OF_DEC: &str = "2026-12-31";
/// 2026-12-31T12:00:00Z
const DEC_AS_OF_MS: i64 = 1_798_718_400_000;
const NOW_MS: i64 = 1_798_720_000_000;
const PACK_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RULE_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn ulid(prefix: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 26, 0, n)?)
}

fn org_id(n: u64) -> OrgId {
    OrgId::from_parts(26, 0, n)
}

fn rub(minor: i64) -> WireMoney {
    WireMoney::new(minor, CurrencyCode::RUB)
}

fn chief_ctx(org: &OrgId, tenant: &str, actor_n: u64) -> Res<TenantCtx> {
    Ok(TenantCtx {
        org_id: org.clone(),
        tenant_id: TenantId::parse(tenant)?,
        actor_id: ActorId::from_parts(1, 0, actor_n),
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

fn chief_full_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&[
        "ledger.month_close.run",
        "ledger.period.soft_close",
        "ledger.entry.read",
    ])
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

async fn read_on<T, F>(host: &SqliteLifecycleHost, op: F) -> Res<T>
where
    T: Send + 'static,
    F: FnOnce(&Connection) -> Res<T> + Send + 'static,
{
    Ok(host
        .with_reader(move |conn| op(conn).map_err(|e| SqliteOpenError::Backend(e.to_string())))
        .await?)
}

async fn setup_db(path: &Path, apply_0019: bool) -> Res<SqliteLifecycleHost> {
    let host = open_host(path)?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    for spec in baseline_table_specs() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&spec)?;
        conn.execute_batch(&ddl)?;
    }
    apply_data_plane_migrations(conn)?;
    let budget_sql = budget_version_tables::upgrade_sql(false)?;
    conn.execute_batch(&budget_sql)?;
    if apply_0019 {
        apply_month_close_history_migration(conn)?;
    }
    let cal_sql =
        seed_weekday_production_calendar_sql("RU", 2026).map_err(|e| format!("cal sql: {e}"))?;
    let pack_sql = seed_month_close_tax_pack_sql();
    conn.execute_batch(&cal_sql)?;
    conn.execute_batch(&pack_sql)?;
    tx.commit()?;
    Ok(host)
}

async fn seed_runnable_org(
    host: &SqliteLifecycleHost,
    org: &OrgId,
    tenant: &str,
    ctx: &TenantCtx,
    dir_id: &PrefixedUlid,
    art_id: &PrefixedUlid,
) -> Res {
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    let jur: String = conn.query_row(
        "SELECT id FROM ref_jurisdiction WHERE code = 'RU' LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO core_organization \
         (id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings,tenant_account_id) \
         VALUES (?1,1000,'Test Org',?2,'RUB','LEGAL_ENTITY',1,'ACTIVE','{}',?3)",
        params![org.as_str(), &jur, tenant],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO ref_direction \
         (id, org_id, created_at, name, name_sort_key, is_active, hierarchy_path) \
         VALUES (?1, ?2, 1000, 'Main', 'main', 1, '/')",
        params![dir_id.as_str(), org.as_str()],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO ref_article \
         (org_id, id, name, name_sort_key, is_sensitive, article_kind, nu_deductible_mode, \
          created_at, is_active, parent_path) \
         VALUES (?1, ?2, 'Revenue', 'revenue', 0, 'PNL_REV', 'DEDUCTIBLE_100', 1000, 1, '/')",
        params![org.as_str(), art_id.as_str()],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO fin_period_lock \
         (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
         VALUES (?1, 'RSBU', ?2, 'OPEN', 1, ?3, 1000)",
        params![org.as_str(), PERIOD_DEC, ctx.actor_id.as_str()],
    )?;

    let mut coa = SqliteCoaRepository::new(conn);
    let cfg = CoaLoaderConfig::new(500).map_err(|e| format!("coa cfg: {e:?}"))?;
    CoaProfileLoader::new(&mut coa, &cfg)
        .bootstrap_organization_coa(
            ctx,
            RSBU_COA,
            CurrencyCode::RUB,
            BusinessDate::parse("2024-01-01")?,
            1000,
        )
        .await
        .map_err(|e| format!("bootstrap_coa RSBU: {e:?}"))?;
    CoaProfileLoader::new(&mut coa, &cfg)
        .bootstrap_organization_coa(
            ctx,
            MGMT_COA,
            CurrencyCode::RUB,
            BusinessDate::parse("2024-01-01")?,
            1000,
        )
        .await
        .map_err(|e| format!("bootstrap_coa MGMT: {e:?}"))?;

    month_close::dispatch(
        conn,
        ctx,
        "ledger.month_close.policy.configure",
        &json!({
            "effectiveOn": AS_OF_DEC,
            "elections": close_elections_json(),
        }),
        "init-policy",
        NOW_MS,
        Some(1),
    )
    .map_err(|e| format!("configure_policy: {e:?}"))?;
    let mut ctx_inputs = ctx.clone();
    ctx_inputs.correlation_id = CommandReceiptId::generate();
    month_close::dispatch(
        conn,
        &ctx_inputs,
        "ledger.month_close.inputs.set",
        &json!({
            "bookCode": "RSBU",
            "postingPeriod": PERIOD_DEC,
            "stageData": {
                "defaultDirectionId": dir_id.as_str(),
                "defaultArticleId": art_id.as_str(),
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
        "init-inputs",
        NOW_MS,
        Some(1),
    )
    .map_err(|e| format!("set_inputs: {e:?}"))?;
    tx.commit()?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture seeds one budget limit and its revision row in SQLite"
)]
async fn seed_budget_revision(
    host: &SqliteLifecycleHost,
    org: &OrgId,
    limit_id: &PrefixedUlid,
    dir_id: &PrefixedUlid,
    art_id: &PrefixedUlid,
    rev_id: &PrefixedUlid,
    revision_no: i64,
    period_month: &str,
    start_day: &str,
    end_day: &str,
    plan_minor: i64,
    actor: &ActorId,
    attempt_key: &str,
) -> Res {
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute(
        "INSERT OR IGNORE INTO trs_bdds_limit \
         (org_id, id, currency_code, limit_minor, reserved_minor, consumed_minor, policy) \
         VALUES (?1, ?2, 'RUB', ?3, 0, 0, 'SIGNAL')",
        params![org.as_str(), limit_id.as_str(), plan_minor],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO trs_budget_scope (id, org_id, direction_id, article_id, period_month) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            limit_id.as_str(),
            org.as_str(),
            dir_id.as_str(),
            art_id.as_str(),
            period_month
        ],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO trs_budget_counter \
         (id, org_id, currency_code, schema_version, active_revision_id, active_revision_no, \
          request_reserved_minor, execution_reserved_minor, executed_minor, \
          legacy_unsplit_reserved_minor, split_status, updated_at_ms) \
         VALUES (?1, ?2, 'RUB', 1, NULL, NULL, 0, 0, 0, NULL, 'VERIFIED', 1000)",
        params![limit_id.as_str(), org.as_str()],
    )?;
    let digest = format!(
        "sha256:{}",
        jcs_sha256_hex(
            &json!({"limit": limit_id.as_str(), "rev": revision_no, "plan": plan_minor})
        )?
    );
    conn.execute(
        "INSERT INTO trs_budget_revision \
         (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, \
          period_end_day, currency_code, plan_limit_minor, execution_limit_minor, policy, \
          execution_policy, author_principal_id, basis_ref, policy_epoch, attempt_key, \
          intent_digest, published_at_ms) \
         VALUES (?1,?2,?3,?4,1,?5,?6,?7,'RUB',?8,NULL,'SIGNAL',NULL,?9,'Z133',1,?10,?11,?12)",
        params![
            rev_id.as_str(),
            org.as_str(),
            limit_id.as_str(),
            revision_no,
            period_month,
            start_day,
            end_day,
            plan_minor,
            actor.as_str(),
            attempt_key,
            &digest,
            NOW_MS + revision_no,
        ],
    )?;
    tx.commit()?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture posts one regular or late RSBU revenue journal entry via journal::dispatch"
)]
async fn post_revenue_entry(
    conn: &Connection,
    ctx: &TenantCtx,
    occurred_on: &str,
    amount_minor: i64,
    dir_id: &PrefixedUlid,
    art_id: &PrefixedUlid,
    idemp_key: &str,
    soft_override_reason: Option<&str>,
) -> Res<(JournalEntryId, PrefixedUlid)> {
    let on = BusinessDate::parse(occurred_on)?;
    let slice = TemporalSlice {
        valid_on: on,
        known_at_ms: 4_000_000_000_000,
    };
    let mut coa = SqliteCoaRepository::new(conn);
    let av_51 = coa
        .resolve_account_by_code(ctx, BookScope::Rsbu, "51", slice)
        .await
        .map_err(|e| format!("resolve 51: {e:?}"))?
        .ok_or("missing account 51")?;
    let av_90 = coa
        .resolve_account_by_code(ctx, BookScope::Rsbu, "90.01.1", slice)
        .await
        .map_err(|e| format!("resolve 90.01.1: {e:?}"))?
        .ok_or("missing account 90.01.1")?;
    let av_mcash = coa
        .resolve_account_by_code(ctx, BookScope::Mgmt, "M.CASH", slice)
        .await
        .map_err(|e| format!("resolve M.CASH: {e:?}"))?
        .ok_or("missing account M.CASH")?;
    let av_mrev = coa
        .resolve_account_by_code(ctx, BookScope::Mgmt, "M.REV", slice)
        .await
        .map_err(|e| format!("resolve M.REV: {e:?}"))?
        .ok_or("missing account M.REV")?;

    let payload = json!({
        "economicDate": occurred_on,
        "docSignedOn": occurred_on,
        "occurredOn": occurred_on,
        "functionalCurrency": "RUB",
        "reconBridgeCode": "IDENTICAL",
        "taxPeriodNu": "2026-Q4",
        "entries": [
            {
                "bookCode": "RSBU",
                "lines": [
                    {
                        "leg": {
                            "accountVersionId": av_51.id.as_str(),
                            "side": "debit",
                            "amount": rub_json(amount_minor),
                            "baseAmount": rub_json(amount_minor),
                            "hotSlots": {},
                        },
                        "nuAmount": rub_json(0),
                        "qtyMicro": "0",
                        "pbu18Origin": "pnl_99",
                    },
                    {
                        "leg": {
                            "accountVersionId": av_90.id.as_str(),
                            "side": "credit",
                            "amount": rub_json(amount_minor),
                            "baseAmount": rub_json(amount_minor),
                            "hotSlots": {
                                "directionId": dir_id.as_str(),
                                "articleId": art_id.as_str(),
                            },
                        },
                        "nuAmount": rub_json(amount_minor),
                        "qtyMicro": "0",
                        "pbu18Origin": "pnl_99",
                    },
                ],
                "pairs": [{
                    "debitLineNo": 1,
                    "creditLineNo": 2,
                    "baseAmount": rub_json(amount_minor),
                    "nuAmount": rub_json(amount_minor),
                }],
            },
            {
                "bookCode": "MGMT",
                "lines": [
                    {
                        "leg": {
                            "accountVersionId": av_mcash.id.as_str(),
                            "side": "debit",
                            "amount": rub_json(amount_minor),
                            "baseAmount": rub_json(amount_minor),
                            "hotSlots": {
                                "directionId": dir_id.as_str(),
                            },
                        },
                        "nuAmount": rub_json(0),
                        "qtyMicro": "0",
                        "pbu18Origin": "pnl_99",
                    },
                    {
                        "leg": {
                            "accountVersionId": av_mrev.id.as_str(),
                            "side": "credit",
                            "amount": rub_json(amount_minor),
                            "baseAmount": rub_json(amount_minor),
                            "hotSlots": {
                                "directionId": dir_id.as_str(),
                                "articleId": art_id.as_str(),
                            },
                        },
                        "nuAmount": rub_json(0),
                        "qtyMicro": "0",
                        "pbu18Origin": "pnl_99",
                    },
                ],
                "pairs": [{
                    "debitLineNo": 1,
                    "creditLineNo": 2,
                    "baseAmount": rub_json(amount_minor),
                    "nuAmount": rub_json(0),
                }],
            },
        ],
    });
    let (cmd_key, dispatch_payload) = if let Some(reason) = soft_override_reason {
        (SOFT_POST, json!({ "posting": payload, "reason": reason }))
    } else {
        ("ledger.post_manual_memo", payload)
    };
    let mut dispatch_ctx = ctx.clone();
    dispatch_ctx.correlation_id = CommandReceiptId::generate();
    let raw = journal::dispatch(
        conn,
        &dispatch_ctx,
        cmd_key,
        &dispatch_payload,
        idemp_key,
        NOW_MS,
    )
    .map_err(|e| format!("journal::dispatch ({cmd_key}): {e:?}"))?
    .ok_or("journal::dispatch returned None")?;
    let v: Value = serde_json::from_str(&raw)?;
    let group_id = PrefixedUlid::parse(
        v.get("postingGroupId")
            .and_then(Value::as_str)
            .ok_or("missing postingGroupId")?,
    )?;
    let entry_id_str: String = conn.query_row(
        "SELECT id FROM fin_journal_entry \
         WHERE org_id = ?1 AND posting_group_id = ?2 AND book_code = 'RSBU' ORDER BY id LIMIT 1",
        params![ctx.org_id.as_str(), group_id.as_str()],
        |r| r.get(0),
    )?;
    Ok((JournalEntryId::parse(&entry_id_str)?, group_id))
}

fn read_period_lock(conn: &Connection, ctx: &TenantCtx) -> Res<(String, i64)> {
    Ok(conn.query_row(
        "SELECT lock_status, lock_epoch FROM fin_period_lock \
         WHERE org_id = ?1 AND book_code = 'RSBU' AND period_id = ?2",
        params![ctx.org_id.as_str(), PERIOD_DEC],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn readiness_input<'a>(
    org: &'a str,
    policy_version: &'a str,
    snapshot_version: &'a str,
    extra_exceptions: Vec<ReadinessException>,
) -> ReadinessAggregationInput<'a> {
    ReadinessAggregationInput {
        org_id: org,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD_DEC,
        policy_version,
        snapshot_version,
        as_of_date: AS_OF_DEC,
        ledger_precheck: PrecheckReport {
            posting_period: PERIOD_DEC.to_owned(),
            checks_evaluated: 36,
            passed: true,
            findings: Vec::new(),
        },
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
        acknowledgements: Vec::new(),
        extra_exceptions,
        permissions: chief_full_perms(),
    }
}

async fn compute_readiness_and_fp(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    policy_version: &str,
    snapshot_version: &str,
) -> Res<(String, String, i64)> {
    let ctx_c = ctx.clone();
    let pv = policy_version.to_owned();
    let sv = snapshot_version.to_owned();
    read_on(host, move |conn| {
        let fp = compute_close_financial_fingerprint_sqlite(
            conn,
            &ctx_c,
            BookScope::Rsbu,
            PERIOD_DEC,
            false,
            Some(1),
            NOW_MS,
        )
        .map_err(|e| format!("compute_fp: {e:?}"))?;
        let readiness = compute_close_readiness_sqlite(
            conn,
            &ctx_c,
            readiness_input(ctx_c.org_id.as_str(), &pv, &sv, Vec::new()),
            Some(1),
            NOW_MS,
        )
        .map_err(|e| format!("compute_readiness: {e:?}"))?;
        let (_status, epoch) = read_period_lock(conn, &ctx_c)?;
        Ok((fp, readiness.readiness.snapshot_digest, epoch))
    })
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "test helper builds a CloseConfirmationV2 for Z161/Z162/Z164/Z167 scenarios"
)]
fn make_confirmation(
    ctx: &TenantCtx,
    intent_key: &str,
    policy_version: &str,
    predecessor: Option<PrefixedUlid>,
    budget_version: &str,
    plan_minor: i64,
    actual_minor: i64,
    readiness_digest: String,
    fp: String,
) -> CloseConfirmationV2 {
    CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        org_id: ctx.org_id.to_string(),
        actor_id: ctx.actor_id.to_string(),
        book_code: BookScope::Rsbu,
        posting_period: PERIOD_DEC.to_owned(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: policy_version.to_owned(),
        expected_predecessor_run_id: predecessor,
        budget: BudgetSliceRef {
            budget_version: budget_version.to_owned(),
            plan_amount: rub(plan_minor),
            actual_amount: rub(actual_minor),
        },
        readiness_snapshot_digest: readiness_digest,
        financial_fingerprint: fp,
        warning_acknowledgements: Vec::new(),
        audit_reason: Some("month close confirmation".to_owned()),
    }
}

fn osv_regular_credit(osv_jcs: &str, account_code: &str) -> Res<i64> {
    let v: Value = serde_json::from_str(osv_jcs)?;
    for acc in v["accounts"].as_array().ok_or("missing accounts")? {
        if acc["accountCode"].as_str() == Some(account_code) {
            let s = acc["regularCredit"]["minor"]
                .as_str()
                .ok_or("missing regularCredit.minor")?;
            return Ok(s.parse()?);
        }
    }
    Ok(0)
}

#[tokio::test]
async fn z161_confirmed_close_budget_v1_retry_and_january_v2_isolation() -> Res {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("z161.sqlite");
    let host = setup_db(&db_path, true).await?;

    let mut run_ids = Vec::new();
    let org_a = org_id(101);
    let org_b = org_id(102);

    // Primary Z161 amount + second amount on Org B (verifying multi-amount + org isolation).
    for (idx, (org, tenant, plan, actual, expected_var, sales)) in [
        (
            org_a.clone(),
            TENANT_A,
            10_000_000_i64,
            6_000_000_i64,
            -4_000_000_i64,
            900_000_i64,
        ),
        (
            org_b.clone(),
            TENANT_B,
            25_000_000_i64,
            28_500_000_i64,
            3_500_000_i64,
            1_500_000_i64,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let n = u64::try_from(idx + 1)?;
        let ctx = chief_ctx(&org, tenant, n)?;
        let dir_id = ulid("dir", 100 + n)?;
        let art_id = ulid("art", 100 + n)?;
        let limit_id = ulid("lim", 100 + n)?;
        let rev_v1 = ulid("brv", 100 + n)?;
        let rev_v2 = ulid("brv", 200 + n)?;
        seed_runnable_org(&host, &org, tenant, &ctx, &dir_id, &art_id).await?;
        seed_budget_revision(
            &host,
            &org,
            &limit_id,
            &dir_id,
            &art_id,
            &rev_v1,
            1,
            PERIOD_DEC,
            "2026-12-01",
            "2026-12-31",
            plan,
            &ctx.actor_id,
            &format!("pub-v1-{n}"),
        )
        .await?;

        {
            let tx = host.begin_immediate_write().await?;
            post_revenue_entry(
                tx.conn()?,
                &ctx,
                "2026-12-15",
                sales,
                &dir_id,
                &art_id,
                &format!("sale-{n}"),
                None,
            )
            .await?;
            tx.commit()?;
        }

        let (fp, rd, epoch) = compute_readiness_and_fp(&host, &ctx, "p7", "snap-m1").await?;
        let conf = make_confirmation(
            &ctx,
            &format!("C1-{n}"),
            "p7",
            None,
            "v1",
            plan,
            actual,
            rd.clone(),
            fp.clone(),
        );
        let binding = BudgetVerificationBinding {
            limit_id: limit_id.clone(),
            revision_no: Some(1),
            as_of_epoch_ms: Some(DEC_AS_OF_MS),
            org_tz_offset_minutes: Some(180),
        };

        // 1. Confirm C1 inside BEGIN IMMEDIATE -> COMMIT.
        let m1_res = {
            let tx = host.begin_immediate_write().await?;
            let res = execute_confirmed_month_close_sqlite(
                tx.conn()?,
                &ctx,
                SqliteConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: conf.clone(),
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: epoch,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(org.as_str(), "p7", "snap-m1", Vec::new()),
                    budget_binding: Some(binding.clone()),
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 10,
                },
            )
            .map_err(|e| format!("C1 execute: {e:?}"))?;
            tx.commit()?;
            res
        };
        let CloseAdmissionOutcome::Executed {
            receipt: m1_receipt,
            ..
        } = m1_res.outcome
        else {
            return Err("expected Executed for C1".into());
        };
        assert_eq!(m1_receipt.status, CloseRunStatus::Succeeded);
        assert_eq!(
            m1_receipt.budget_variance.as_ref().map(|m| m.minor),
            Some(expected_var)
        );
        assert_eq!(
            m1_res.verified_budget.as_ref().map(|b| b.plan_limit_minor),
            Some(plan)
        );
        let ctx_c = ctx.clone();
        let (lock_status, post_m1_epoch) =
            read_on(&host, move |r| read_period_lock(r, &ctx_c)).await?;
        assert_eq!(lock_status, "SOFT_CLOSED");

        let org_s = org.as_str().to_owned();
        let entry_count_after_m1: i64 = read_on(&host, move |r| {
            Ok(r.query_row(
                "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id = ?1",
                params![&org_s],
                |row| row.get(0),
            )?)
        })
        .await?;

        // 2. Simulate lost reply: repeat C1 with identical key -> ReplayedStored, 0 new entries.
        let replay = {
            let tx = host.begin_immediate_write().await?;
            let res = execute_confirmed_month_close_sqlite(
                tx.conn()?,
                &ctx,
                SqliteConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: conf,
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: post_m1_epoch,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(org.as_str(), "p7", "snap-m1", Vec::new()),
                    budget_binding: Some(binding.clone()),
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 20,
                },
            )
            .map_err(|e| format!("C1 replay: {e:?}"))?;
            tx.commit()?;
            res
        };
        match replay.outcome {
            CloseAdmissionOutcome::ReplayedStored { receipt: r } => {
                assert_eq!(r.close_run_id, m1_receipt.close_run_id);
                assert!(r.replayed_without_new_run);
                assert_eq!(
                    r.budget_variance.as_ref().map(|m| m.minor),
                    Some(expected_var)
                );
            }
            other => return Err(format!("expected ReplayedStored, got {other:?}").into()),
        }

        // 3. Publish January 2027 budget v2 (plan 12_000_000); re-read December M1 -> unchanged.
        seed_budget_revision(
            &host,
            &org,
            &limit_id,
            &dir_id,
            &art_id,
            &rev_v2,
            2,
            "2027-01",
            "2027-01-01",
            "2027-01-31",
            12_000_000,
            &ctx.actor_id,
            &format!("pub-v2-jan-{n}"),
        )
        .await?;
        let ctx_c = ctx.clone();
        let m1_id_c = m1_receipt.close_run_id.clone();
        let org_s = org.as_str().to_owned();
        let lim_s = limit_id.as_str().to_owned();
        let (reloaded, jan_plan) = read_on(&host, move |r| {
            let rec = load_receipt_v2_by_run_id(r, &ctx_c, &m1_id_c)
                .map_err(|e| format!("reload M1: {e:?}"))?;
            let jp: i64 = r.query_row(
                "SELECT plan_limit_minor FROM trs_budget_revision \
                 WHERE org_id = ?1 AND limit_id = ?2 AND revision_no = 2 AND period_month = '2027-01'",
                params![&org_s, &lim_s],
                |row| row.get(0),
            )?;
            Ok((rec, jp))
        })
        .await?;
        let reloaded = reloaded.ok_or("M1 receipt missing after Jan v2")?;
        assert_eq!(
            reloaded.budget.as_ref().map(|b| b.budget_version.as_str()),
            Some("v1")
        );
        assert_eq!(
            reloaded.budget_variance.as_ref().map(|m| m.minor),
            Some(expected_var)
        );
        assert_eq!(jan_plan, 12_000_000);

        // 4. Different intent key C1-ALT with identical inputs -> NoopCurrent, 0 new entries.
        let conf_alt = make_confirmation(
            &ctx,
            &format!("C1-ALT-{n}"),
            "p7",
            Some(m1_receipt.close_run_id.clone()),
            "v1",
            plan,
            actual,
            rd,
            fp,
        );
        let alt_res = {
            let tx = host.begin_immediate_write().await?;
            let res = execute_confirmed_month_close_sqlite(
                tx.conn()?,
                &ctx,
                SqliteConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: conf_alt,
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: post_m1_epoch,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(org.as_str(), "p7", "snap-m1", Vec::new()),
                    budget_binding: Some(binding),
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 30,
                },
            )
            .map_err(|e| format!("C1-ALT: {e:?}"))?;
            tx.commit()?;
            res
        };
        assert!(matches!(
            alt_res.outcome,
            CloseAdmissionOutcome::NoopCurrent { .. }
        ));
        let org_s = org.as_str().to_owned();
        let entry_count_final: i64 = read_on(&host, move |r| {
            Ok(r.query_row(
                "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id = ?1",
                params![&org_s],
                |row| row.get(0),
            )?)
        })
        .await?;
        assert_eq!(entry_count_final, entry_count_after_m1);
        run_ids.push(m1_receipt.close_run_id);
    }

    // Close and reopen encrypted SQLite file; verify durability + strict org isolation.
    drop(host);
    let reopened = open_host(&db_path)?;
    let ctx_a = chief_ctx(&org_a, TENANT_A, 1)?;
    let ctx_b = chief_ctx(&org_b, TENANT_B, 2)?;
    let id_a = run_ids[0].clone();
    let id_b = run_ids[1].clone();
    read_on(&reopened, move |r| {
        assert!(
            load_receipt_v2_by_run_id(r, &ctx_a, &id_a)
                .map_err(|e| format!("{e:?}"))?
                .is_some()
        );
        assert!(
            load_receipt_v2_by_run_id(r, &ctx_a, &id_b)
                .map_err(|e| format!("{e:?}"))?
                .is_none(),
            "Org A must not read Org B's close receipt"
        );
        assert!(
            load_receipt_v2_by_run_id(r, &ctx_b, &id_a)
                .map_err(|e| format!("{e:?}"))?
                .is_none(),
            "Org B must not read Org A's close receipt"
        );
        Ok(())
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn z162_late_shift_d1_decision_single_posting_and_reclose_m2() -> Res {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("z162.sqlite");
    let host = setup_db(&db_path, true).await?;

    let org = org_id(201);
    let ctx = chief_ctx(&org, TENANT_A, 1)?;
    let dir_id = ulid("dir", 201)?;
    let art_id = ulid("art", 201)?;
    let limit_id = ulid("lim", 201)?;
    let rev_v1 = ulid("brv", 201)?;
    seed_runnable_org(&host, &org, TENANT_A, &ctx, &dir_id, &art_id).await?;
    seed_budget_revision(
        &host,
        &org,
        &limit_id,
        &dir_id,
        &art_id,
        &rev_v1,
        1,
        PERIOD_DEC,
        "2026-12-01",
        "2026-12-31",
        10_000_000,
        &ctx.actor_id,
        "pub-z162-v1",
    )
    .await?;

    // Seed initial December sales revenue = 900_000 and confirm M1.
    let (sale_orig_entry, _) = {
        let tx = host.begin_immediate_write().await?;
        let pair = post_revenue_entry(
            tx.conn()?,
            &ctx,
            "2026-12-15",
            900_000,
            &dir_id,
            &art_id,
            "sale-orig-900k",
            None,
        )
        .await?;
        tx.commit()?;
        pair
    };
    let (fp1, rd1, ep1) = compute_readiness_and_fp(&host, &ctx, "p7", "snap-z162-m1").await?;
    let m1_res = {
        let tx = host.begin_immediate_write().await?;
        let res = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx, "C1-Z162", "p7", None, "v1", 10_000_000, 6_000_000, rd1, fp1,
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep1,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org.as_str(), "p7", "snap-z162-m1", Vec::new()),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: limit_id.clone(),
                    revision_no: Some(1),
                    as_of_epoch_ms: Some(DEC_AS_OF_MS),
                    org_tz_offset_minutes: Some(180),
                }),
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 10,
            },
        )
        .map_err(|e| format!("M1 execute: {e:?}"))?;
        tx.commit()?;
        res
    };
    let CloseAdmissionOutcome::Executed {
        receipt: m1_receipt,
        ..
    } = m1_res.outcome
    else {
        return Err("expected Executed for M1".into());
    };
    let m1_osv = m1_res.osv_snapshot_jcs.as_deref().ok_or("missing M1 osv")?;
    assert_eq!(osv_regular_credit(m1_osv, "90.01.1")?, 900_000);

    // Late shift S (2026-12-30, 124_000) arrives twice on 2027-01-03.
    // Record D1 decision, lose reply, repeat D1 -> 1 row in fin_late_doc_date_decision.
    let doc_s = ulid("doc", 201)?;
    let d1_id = ulid("drf", 201)?;
    let d1_body_digest = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"doc": doc_s.as_str(), "part": "shift-S", "amount": "124000"}))?
    );
    let d1_decision_digest = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"d1": d1_id.as_str(), "selectedDate": "2026-12-30"}))?
    );
    let ctx_c = ctx.clone();
    let (_, post_m1_ep) = read_on(&host, move |r| read_period_lock(r, &ctx_c)).await?;
    let d1_input = LateDocDateDecisionInput {
        id: &d1_id,
        book_code: "RSBU",
        document_id: &doc_s,
        external_part_key: "shift-S",
        economic_date: "2026-12-30",
        received_on: "2027-01-03",
        selected_date: "2026-12-30",
        target_period: PERIOD_DEC,
        intent_key: "D1-SHIFT-S",
        body_digest: &d1_body_digest,
        policy_version: "p7",
        reason: "late POS shift S admitted into December",
        expected_period_epoch: post_m1_ep,
        expected_document_version: "rev-1",
        currency_code: "RUB",
        amount_minor: 124_000,
        resolution: "admit_original_period",
        reopen_approval_id: None,
        decision_digest: &d1_decision_digest,
        decided_at_ms: NOW_MS + 100,
    };
    {
        let tx = host.begin_immediate_write().await?;
        let (id1, rep1) = record_late_doc_date_decision(tx.conn()?, &ctx, &d1_input)
            .map_err(|e| format!("D1 first: {e:?}"))?;
        assert!(!rep1);
        assert_eq!(id1, d1_id);
        tx.commit()?;
    }
    {
        let tx = host.begin_immediate_write().await?;
        let (id2, rep2) = record_late_doc_date_decision(tx.conn()?, &ctx, &d1_input)
            .map_err(|e| format!("D1 replay: {e:?}"))?;
        assert!(rep2);
        assert_eq!(id2, d1_id);
        tx.commit()?;
    }
    let org_s = org.as_str().to_owned();
    let d1_count: i64 = read_on(&host, move |r| {
        Ok(r.query_row(
            "SELECT COUNT(*) FROM fin_late_doc_date_decision WHERE org_id = ?1",
            params![&org_s],
            |row| row.get(0),
        )?)
    })
    .await?;
    assert_eq!(d1_count, 1);

    // Separate posting of shift S (124_000) + binding via record_late_doc_posting_link.
    let (sale_s_entry, sale_s_group) = {
        let tx = host.begin_immediate_write().await?;
        let (entry_s, group_s) = post_revenue_entry(
            tx.conn()?,
            &ctx,
            "2026-12-30",
            124_000,
            &dir_id,
            &art_id,
            "POST-SHIFT-S",
            Some("D1 admitted late shift S"),
        )
        .await?;
        let link_id = ulid("mcl", 201)?;
        let post_body_digest = format!(
            "sha256:{}",
            jcs_sha256_hex(&json!({"entry": entry_s.as_str(), "net": "124000"}))?
        );
        let (_, link_rep) = record_late_doc_posting_link(
            tx.conn()?,
            &ctx,
            &LateDocPostingLinkInput {
                id: &link_id,
                book_code: "RSBU",
                document_id: &doc_s,
                external_part_key: "shift-S",
                decision_id: &d1_id,
                decision_digest: &d1_decision_digest,
                posting_intent_key: "POST-SHIFT-S",
                body_digest: &post_body_digest,
                entry_id: &PrefixedUlid::parse(entry_s.as_str())?,
                posting_group_id: &group_s,
                target_period: PERIOD_DEC,
                close_run_id: None,
                origin: "shift_import",
                recon_bridge_code: "IDENTICAL",
                currency_code: "RUB",
                net_amount_minor: 124_000,
                nu_amount_minor: 124_000,
                pack_sha256: PACK_SHA,
                rule_snapshot_hash: RULE_SHA,
                posted_at_ms: NOW_MS + 150,
            },
        )
        .map_err(|e| format!("link shift S: {e:?}"))?;
        assert!(!link_rep);
        tx.commit()?;
        (entry_s, group_s)
    };

    // Second delivery of shift S with a different posting_intent_key -> rejected (409), no 2nd sale!
    {
        let tx = host.begin_immediate_write().await?;
        let dup_link_id = ulid("mcl", 202)?;
        let dup_digest = format!(
            "sha256:{}",
            jcs_sha256_hex(&json!({"entry": sale_s_entry.as_str(), "dup": true}))?
        );
        let err = record_late_doc_posting_link(
            tx.conn()?,
            &ctx,
            &LateDocPostingLinkInput {
                id: &dup_link_id,
                book_code: "RSBU",
                document_id: &doc_s,
                external_part_key: "shift-S",
                decision_id: &d1_id,
                decision_digest: &d1_decision_digest,
                posting_intent_key: "POST-SHIFT-S-DUP",
                body_digest: &dup_digest,
                entry_id: &PrefixedUlid::parse(sale_s_entry.as_str())?,
                posting_group_id: &sale_s_group,
                target_period: PERIOD_DEC,
                close_run_id: None,
                origin: "shift_import",
                recon_bridge_code: "IDENTICAL",
                currency_code: "RUB",
                net_amount_minor: 124_000,
                nu_amount_minor: 124_000,
                pack_sha256: PACK_SHA,
                rule_snapshot_hash: RULE_SHA,
                posted_at_ms: NOW_MS + 160,
            },
        )
        .err()
        .ok_or("duplicate external_part_key must be rejected")?;
        assert_eq!(err.status, 409);
        drop(tx);
    }

    // Before C2, M1 stored OSV snapshot still shows 900_000.
    let org_s = org.as_str().to_owned();
    let m1_s = m1_receipt.close_run_id.as_str().to_owned();
    let m1_stored_osv: String = read_on(&host, move |r| {
        Ok(r.query_row(
            "SELECT osv_snapshot_jcs FROM fin_month_close_attempt_receipt \
             WHERE org_id = ?1 AND close_run_id = ?2",
            params![&org_s, &m1_s],
            |row| row.get(0),
        )?)
    })
    .await?;
    assert_eq!(osv_regular_credit(&m1_stored_osv, "90.01.1")?, 900_000);

    // Re-close C2 -> M2 with revenue 1_024_000 (+124_000), linked to shift S.
    let (fp2, rd2, ep2) = compute_readiness_and_fp(&host, &ctx, "p7", "snap-z162-m2").await?;
    let m2_res = {
        let tx = host.begin_immediate_write().await?;
        let res = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx,
                    "C2-Z162",
                    "p7",
                    Some(m1_receipt.close_run_id.clone()),
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd2,
                    fp2,
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep2,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org.as_str(), "p7", "snap-z162-m2", Vec::new()),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: limit_id.clone(),
                    revision_no: Some(1),
                    as_of_epoch_ms: Some(DEC_AS_OF_MS),
                    org_tz_offset_minutes: Some(180),
                }),
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 200,
            },
        )
        .map_err(|e| format!("C2 execute: {e:?}"))?;
        tx.commit()?;
        res
    };
    let CloseAdmissionOutcome::Executed {
        receipt: m2_receipt,
        ..
    } = m2_res.outcome
    else {
        return Err("expected Executed for M2".into());
    };
    assert_eq!(
        m2_receipt.superseded_run_id.as_ref(),
        Some(&m1_receipt.close_run_id)
    );
    let m2_osv = m2_res.osv_snapshot_jcs.as_deref().ok_or("missing M2 osv")?;
    let m2_rev = osv_regular_credit(m2_osv, "90.01.1")?;
    assert_eq!(m2_rev, 1_024_000);
    assert_eq!(m2_rev - 900_000, 124_000);
    assert_eq!(m2_res.linked_late_posting_ids.len(), 1);

    // Verify supersede entry sets: original sales untouched, every M1 close entry reversed once.
    let org_s = org.as_str().to_owned();
    let m1_id = m1_receipt.close_run_id.clone();
    let m2_id = m2_receipt.close_run_id.clone();
    let (prior_close_entries, reversed_targets, new_close_entries) = read_on(&host, move |r| {
        let mut stmt = r.prepare(
            "SELECT id, reversal_of_id, close_run_id FROM fin_journal_entry \
             WHERE org_id = ?1 AND book_code = 'RSBU' AND posting_period = ?2 ORDER BY id",
        )?;
        let mut prior = Vec::new();
        let mut rev = Vec::new();
        let mut fresh = Vec::new();
        let rows = stmt.query_map(params![&org_s, PERIOD_DEC], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in rows {
            let (id, rev_of, run_id) = row?;
            let eid = JournalEntryId::parse(&id)?;
            if run_id.as_deref() == Some(m1_id.as_str()) && rev_of.is_none() {
                prior.push(eid);
            } else if run_id.as_deref() == Some(m2_id.as_str()) {
                if let Some(target) = rev_of {
                    rev.push(JournalEntryId::parse(&target)?);
                } else {
                    fresh.push(eid);
                }
            }
        }
        Ok((prior, rev, fresh))
    })
    .await?;
    let regular_sales = vec![sale_orig_entry, sale_s_entry];
    verify_supersede_entry_sets(
        &prior_close_entries,
        &reversed_targets,
        &new_close_entries,
        &regular_sales,
    )
    .map_err(|e| format!("verify_supersede_entry_sets: {e:?}"))?;
    Ok(())
}

#[tokio::test]
async fn z164_abort_before_commit_lost_reply_race_tamper_and_rollback() -> Res {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("z164.sqlite");
    let host = setup_db(&db_path, true).await?;

    let org = org_id(301);
    let ctx = chief_ctx(&org, TENANT_A, 1)?;
    let dir_id = ulid("dir", 301)?;
    let art_id = ulid("art", 301)?;
    let limit_id = ulid("lim", 301)?;
    let rev_v1 = ulid("brv", 301)?;
    seed_runnable_org(&host, &org, TENANT_A, &ctx, &dir_id, &art_id).await?;
    seed_budget_revision(
        &host,
        &org,
        &limit_id,
        &dir_id,
        &art_id,
        &rev_v1,
        1,
        PERIOD_DEC,
        "2026-12-01",
        "2026-12-31",
        10_000_000,
        &ctx.actor_id,
        "pub-z164-v1",
    )
    .await?;

    {
        let tx = host.begin_immediate_write().await?;
        post_revenue_entry(
            tx.conn()?,
            &ctx,
            "2026-12-15",
            900_000,
            &dir_id,
            &art_id,
            "sale-z164-1",
            None,
        )
        .await?;
        tx.commit()?;
    }

    // Confirm M1.
    let (fp1, rd1, ep1) = compute_readiness_and_fp(&host, &ctx, "p7", "snap-z164-m1").await?;
    let m1_res = {
        let tx = host.begin_immediate_write().await?;
        let res = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx, "C1-Z164", "p7", None, "v1", 10_000_000, 6_000_000, rd1, fp1,
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep1,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org.as_str(), "p7", "snap-z164-m1", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 10,
            },
        )
        .map_err(|e| format!("M1 execute: {e:?}"))?;
        tx.commit()?;
        res
    };
    let CloseAdmissionOutcome::Executed {
        receipt: m1_receipt,
        ..
    } = m1_res.outcome
    else {
        return Err("expected Executed for M1".into());
    };

    // Post late shift S (124_000) so C2 has a new fingerprint.
    {
        let tx = host.begin_immediate_write().await?;
        post_revenue_entry(
            tx.conn()?,
            &ctx,
            "2026-12-30",
            124_000,
            &dir_id,
            &art_id,
            "sale-z164-s",
            Some("D1 late shift S"),
        )
        .await?;
        tx.commit()?;
    }

    let (fp2, rd2, ep2) = compute_readiness_and_fp(&host, &ctx, "p7", "snap-z164-m2").await?;

    // 1. Abort C2 AFTER marking M1=SUPERSEDED and posting reversals, BEFORE COMMIT!
    let t_abort = Instant::now();
    {
        let tx = host.begin_immediate_write().await?;
        let abort_res = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx,
                    "C2-ABORT",
                    "p7",
                    Some(m1_receipt.close_run_id.clone()),
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd2.clone(),
                    fp2.clone(),
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep2,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org.as_str(), "p7", "snap-z164-m2", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 100,
            },
        )
        .map_err(|e| format!("C2-ABORT inside tx: {e:?}"))?;
        assert!(matches!(
            abort_res.outcome,
            CloseAdmissionOutcome::Executed { .. }
        ));
        // Inside the uncommitted tx, M1 is already marked SUPERSEDED.
        let m1_in_tx: String = tx.conn()?.query_row(
            "SELECT status FROM fin_month_close_run WHERE org_id = ?1 AND id = ?2",
            params![org.as_str(), m1_receipt.close_run_id.as_str()],
            |row| row.get(0),
        )?;
        assert_eq!(m1_in_tx, "SUPERSEDED");
        // Drop without committing -> automatic SQLite ROLLBACK!
        drop(tx);
    }
    let rollback_secs = t_abort.elapsed().as_secs_f64();
    eprintln!("Z164_SQLITE_ABORT_ROLLBACK_SECS={rollback_secs:.6}");

    // Close and reopen file to verify zero partial writes survived rollback.
    drop(host);
    let host = open_host(&db_path)?;
    {
        let org_s = org.as_str().to_owned();
        let m1_s = m1_receipt.close_run_id.as_str().to_owned();
        let (m1_after_abort, run_count, reversal_count): (String, i64, i64) =
            read_on(&host, move |r| {
                let st: String = r.query_row(
                    "SELECT status FROM fin_month_close_run WHERE org_id = ?1 AND id = ?2",
                    params![&org_s, &m1_s],
                    |row| row.get(0),
                )?;
                let rc: i64 = r.query_row(
                    "SELECT COUNT(*) FROM fin_month_close_run WHERE org_id = ?1",
                    params![&org_s],
                    |row| row.get(0),
                )?;
                let rev: i64 = r.query_row(
                    "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id = ?1 AND reversal_of_id IS NOT NULL",
                    params![&org_s],
                    |row| row.get(0),
                )?;
                Ok((st, rc, rev))
            })
            .await?;
        assert_eq!(m1_after_abort, "SUCCEEDED");
        assert_eq!(run_count, 1);
        assert_eq!(reversal_count, 0);
    }

    // 2. Two concurrent contenders racing on the SAME encrypted SQLite host with stale M1!
    // SqliteLifecycleHost's single-writer BEGIN IMMEDIATE lock serializes them:
    // exactly 1 succeeds (M2) and the other is rejected (409 predecessor mismatch).
    let shared_host = Arc::new(host);
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let spawn_contender = |h: Arc<SqliteLifecycleHost>,
                           c: TenantCtx,
                           intent: &'static str,
                           m1_id: PrefixedUlid,
                           rd: String,
                           fp: String,
                           bar: Arc<tokio::sync::Barrier>| {
        tokio::spawn(async move {
            bar.wait().await;
            let tx = h.begin_immediate_write().await.map_err(|_| 503_u16)?;
            let conn = tx.conn().map_err(|_| 500_u16)?;
            let res = execute_confirmed_month_close_sqlite(
                conn,
                &c,
                SqliteConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: make_confirmation(
                        &c,
                        intent,
                        "p7",
                        Some(m1_id),
                        "v1",
                        10_000_000,
                        6_000_000,
                        rd,
                        fp,
                    ),
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: ep2,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(
                        c.org_id.as_str(),
                        "p7",
                        "snap-z164-m2",
                        Vec::new(),
                    ),
                    budget_binding: None,
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 200,
                },
            );
            match res {
                Ok(ok) => {
                    tx.commit().map_err(|_| 500_u16)?;
                    match ok.outcome {
                        CloseAdmissionOutcome::Executed { receipt, .. } => {
                            Ok::<PrefixedUlid, u16>(receipt.close_run_id)
                        }
                        _ => Err(409),
                    }
                }
                Err(rej) => {
                    drop(tx);
                    Err(rej.problem.status)
                }
            }
        })
    };

    let t1 = spawn_contender(
        Arc::clone(&shared_host),
        ctx.clone(),
        "C2-RACE-A",
        m1_receipt.close_run_id.clone(),
        rd2.clone(),
        fp2.clone(),
        Arc::clone(&barrier),
    );
    let t2 = spawn_contender(
        Arc::clone(&shared_host),
        ctx.clone(),
        "C2-RACE-B",
        m1_receipt.close_run_id.clone(),
        rd2.clone(),
        fp2.clone(),
        Arc::clone(&barrier),
    );
    let r1 = t1.await.map_err(|_| "race task 1 panicked")?;
    let r2 = t2.await.map_err(|_| "race task 2 panicked")?;
    let (winner_key, m2_run_id, loser_status) = match (r1, r2) {
        (Ok(id), Err(st)) => ("C2-RACE-A", id, st),
        (Err(st), Ok(id)) => ("C2-RACE-B", id, st),
        other => return Err(format!("expected 1 winner + 1 rejection, got {other:?}").into()),
    };
    assert_eq!(loser_status, 409);

    drop(shared_host);
    let host = open_host(&db_path)?;

    // 3. Repeat winner key after commit (lost reply) -> ReplayedStored.
    let replay_res = {
        let tx = host.begin_immediate_write().await?;
        let res = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx,
                    winner_key,
                    "p7",
                    Some(m1_receipt.close_run_id.clone()),
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd2.clone(),
                    fp2.clone(),
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep2,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org.as_str(), "p7", "snap-z164-m2", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 250,
            },
        )
        .map_err(|e| format!("winner replay: {e:?}"))?;
        tx.commit()?;
        res
    };
    assert!(matches!(
        replay_res.outcome,
        CloseAdmissionOutcome::ReplayedStored { receipt: ref r } if r.close_run_id == m2_run_id
    ));

    // 4. Tamper body on winner key -> 409 conflict.
    {
        let tx = host.begin_immediate_write().await?;
        let tamper_err = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx,
                    winner_key,
                    "p7",
                    Some(m1_receipt.close_run_id.clone()),
                    "v1",
                    10_000_000,
                    7_777_777, // tampered actual amount
                    rd2.clone(),
                    fp2.clone(),
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep2,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org.as_str(), "p7", "snap-z164-m2", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 260,
            },
        )
        .err()
        .ok_or("tampered C2 body must be rejected")?;
        assert_eq!(tamper_err.problem.status, 409);
        drop(tx);
    }

    // 5. Rollback check (CloseIntakeGate::Closed -> 503) + old-client read of both M1 & M2.
    {
        let tx = host.begin_immediate_write().await?;
        let closed_err = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Closed {
                    reason: "rollback verification: stop new commands".to_owned(),
                },
                confirmation: make_confirmation(
                    &ctx,
                    "C3-WHILE-CLOSED",
                    "p7",
                    Some(m2_run_id.clone()),
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd2,
                    fp2,
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep2,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org.as_str(), "p7", "snap-z164-m2", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 300,
            },
        )
        .err()
        .ok_or("closed intake gate must reject writes")?;
        assert_eq!(closed_err.problem.status, 503);
        drop(tx);
    }

    let ctx_c = ctx.clone();
    let m1_id = m1_receipt.close_run_id.clone();
    let m2_id = m2_run_id.clone();
    read_on(&host, move |r| {
        let h_m1 = load_history_by_run_id(r, &ctx_c, &m1_id)
            .map_err(|e| format!("{e:?}"))?
            .ok_or("M1 history missing")?;
        let h_m2 = load_history_by_run_id(r, &ctx_c, &m2_id)
            .map_err(|e| format!("{e:?}"))?
            .ok_or("M2 history missing")?;
        assert_eq!(h_m1.status, "SUPERSEDED");
        assert_eq!(h_m2.status, "SUCCEEDED");
        assert_eq!(h_m2.superseded_run_id.as_deref(), Some(m1_id.as_str()));
        let by_key = load_history_by_intent_key(r, &ctx_c, winner_key)
            .map_err(|e| format!("{e:?}"))?
            .ok_or("winner intent key history missing")?;
        assert_eq!(by_key.close_run_id, m2_id.as_str());
        Ok(())
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn z167_legacy_v1_upgrade_readiness_drift_and_incompatible_write() -> Res {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("z167.sqlite");

    // 1. Setup DB WITHOUT 0019 and execute a legacy M1 run via month_close::dispatch.
    let host = setup_db(&db_path, false).await?;
    let org = org_id(401);
    let ctx = chief_ctx(&org, TENANT_A, 1)?;
    let dir_id = ulid("dir", 401)?;
    let art_id = ulid("art", 401)?;
    seed_runnable_org(&host, &org, TENANT_A, &ctx, &dir_id, &art_id).await?;
    {
        let tx = host.begin_immediate_write().await?;
        post_revenue_entry(
            tx.conn()?,
            &ctx,
            "2026-12-15",
            900_000,
            &dir_id,
            &art_id,
            "sale-z167",
            None,
        )
        .await?;
        tx.commit()?;
    }
    let legacy_run_id: PrefixedUlid = {
        let tx = host.begin_immediate_write().await?;
        let mut legacy_ctx = ctx.clone();
        legacy_ctx.correlation_id = CommandReceiptId::generate();
        let raw = month_close::dispatch(
            tx.conn()?,
            &legacy_ctx,
            "ledger.month_close.run",
            &json!({
                "bookCode": "RSBU",
                "postingPeriod": PERIOD_DEC,
                "functionalCurrency": "RUB",
                "isYearReformation": false,
            }),
            "legacy-exec-1",
            NOW_MS,
            Some(1),
        )
        .map_err(|e| format!("legacy execute: {e:?}"))?
        .ok_or("legacy execute returned None")?;
        tx.commit()?;
        let v: Value = serde_json::from_str(&raw)?;
        PrefixedUlid::parse(
            v.get("closeRunId")
                .and_then(Value::as_str)
                .ok_or("missing closeRunId")?,
        )?
    };

    // Close, reopen, and apply 0019 forward migration.
    drop(host);
    let host = open_host(&db_path)?;
    {
        let tx = host.begin_immediate_write().await?;
        apply_month_close_history_migration(tx.conn()?)?;
        tx.commit()?;
    }

    // Legacy run must be marked LEGACY_V1_UNKNOWN without fabricating budget or origin.
    {
        let ctx_c = ctx.clone();
        let leg_id = legacy_run_id.clone();
        read_on(&host, move |r| {
            let rec = load_receipt_v2_by_run_id(r, &ctx_c, &leg_id)
                .map_err(|e| format!("{e:?}"))?
                .ok_or("legacy receipt missing")?;
            assert_eq!(rec.schema_version, LEGACY_CLOSE_SCHEMA_V1);
            assert!(!rec.origin_confirmed);
            assert!(rec.budget.is_none());
            let h = load_history_by_run_id(r, &ctx_c, &leg_id)
                .map_err(|e| format!("{e:?}"))?
                .ok_or("legacy history missing")?;
            assert_eq!(h.origin_status, "LEGACY_V1_UNKNOWN");
            assert_eq!(h.schema_version, 1);
            assert!(h.budget_version.is_none());
            Ok(())
        })
        .await?;
    }

    // 2. Confirm a v2 close on a second org (Org B) and test readiness-only drift before fast-return
    //    AND incompatible write version ("1").
    let org_b = org_id(402);
    let ctx_b = chief_ctx(&org_b, TENANT_B, 2)?;
    let dir_b = ulid("dir", 402)?;
    let art_b = ulid("art", 402)?;
    seed_runnable_org(&host, &org_b, TENANT_B, &ctx_b, &dir_b, &art_b).await?;
    {
        let tx = host.begin_immediate_write().await?;
        post_revenue_entry(
            tx.conn()?,
            &ctx_b,
            "2026-12-15",
            900_000,
            &dir_b,
            &art_b,
            "sale-z167-b",
            None,
        )
        .await?;
        tx.commit()?;
    }
    let (fp_b, rd_b, ep_b) = compute_readiness_and_fp(&host, &ctx_b, "p7", "snap-z167-b").await?;
    let m1_b = {
        let tx = host.begin_immediate_write().await?;
        let res = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx_b,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx_b,
                    "C1-Z167-B",
                    "p7",
                    None,
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd_b.clone(),
                    fp_b.clone(),
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep_b,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org_b.as_str(), "p7", "snap-z167-b", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 10,
            },
        )
        .map_err(|e| format!("C1-Z167-B: {e:?}"))?;
        tx.commit()?;
        match res.outcome {
            CloseAdmissionOutcome::Executed { receipt, .. } => receipt,
            other => return Err(format!("expected Executed, got {other:?}").into()),
        }
    };

    // Change ONLY readiness (add blocking finding) with IDENTICAL financial fingerprint!
    // Must stop stale action BEFORE fast-return.
    let blocking_exc = ReadinessException {
        exception_id: "exc-draft-1".to_owned(),
        provider: ReadinessProviderKind::DocumentDrafts,
        severity: PrecheckSeverity::Blocking,
        code: "DRAFT-OPEN".to_owned(),
        object_ref: "doc_late_draft".to_owned(),
        assignee_role: "accountant".to_owned(),
        case_ref: Some("drafts/doc_late_draft".to_owned()),
        finding_ref: None,
        status: ExceptionStatus::Open,
        resolution_note: None,
    };
    {
        let tx = host.begin_immediate_write().await?;
        let drift_err = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx_b,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx_b,
                    "C1-Z167-B-DRIFT",
                    "p7",
                    Some(m1_b.close_run_id.clone()),
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd_b.clone(),
                    fp_b.clone(),
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep_b,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(
                    org_b.as_str(),
                    "p7",
                    "snap-z167-b",
                    vec![blocking_exc],
                ),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 20,
            },
        )
        .err()
        .ok_or("readiness-only drift must stop stale action before fast-return")?;
        assert!(matches!(drift_err.problem.status, 409 | 422));
        drop(tx);
    }

    // Incompatible write schema_version = "1" -> rejected, historical receipt remains readable.
    {
        let mut legacy_write = make_confirmation(
            &ctx_b,
            "C1-Z167-LEGACY-WRITE",
            "p7",
            Some(m1_b.close_run_id.clone()),
            "v1",
            10_000_000,
            6_000_000,
            rd_b,
            fp_b,
        );
        legacy_write.schema_version = LEGACY_CLOSE_SCHEMA_V1.to_owned();
        let tx = host.begin_immediate_write().await?;
        let incompat = execute_confirmed_month_close_sqlite(
            tx.conn()?,
            &ctx_b,
            SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: legacy_write,
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep_b,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(org_b.as_str(), "p7", "snap-z167-b", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 30,
            },
        )
        .err()
        .ok_or("incompatible v1 write must be rejected")?;
        assert_eq!(incompat.problem.status, 422);
        drop(tx);
    }

    let ctx_b_c = ctx_b.clone();
    let m1_b_id = m1_b.close_run_id.clone();
    read_on(&host, move |r| {
        let still_readable = load_receipt_v2_by_intent_key(r, &ctx_b_c, "C1-Z167-B")
            .map_err(|e| format!("{e:?}"))?
            .ok_or("historical receipt must remain readable")?;
        assert_eq!(still_readable.close_run_id, m1_b_id);
        Ok(())
    })
    .await?;
    Ok(())
}
