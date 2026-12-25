//! Live encrypted SQLite 3.54+ STRICT (`sqlite3mc 2.8.0`) integration tests for `J07b`:
//! immutable close-run snapshot reads scoped by `(org_id, book_code, posting_period, id)` and
//! original `intent_key`, separate `M1`/`M2` visibility after reopen and January budget `v2`,
//! cross-org / wrong-book / wrong-period / restricted-scope refusals, and pre-`0019` rollback /
//! `LEGACY_V1_UNKNOWN` non-fabrication (`Z161`, `Z162`, `Z164`, `Z167`).
#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Instant;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, JournalEntryId, OrgId,
    PrefixedUlid, SessionId, TenantCtx, TenantId, WireMoney, domain::temporal::TemporalSlice,
    jcs_sha256_hex,
};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::adapters::periods::SOFT_POST;
use aifina_ledger::application::coa_profile_loader::{CoaLoaderConfig, CoaProfileLoader};
use aifina_ledger::application::month_close_admission::{CloseAdmissionOutcome, CloseIntakeGate};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseConfirmationV2, LEGACY_ORIGIN_UNKNOWN,
};
use aifina_ledger::domain::month_close::precheck::PrecheckReport;
use aifina_ledger::domain::month_close::readiness::{
    MandatorySourcePorts, ReadinessAggregationInput, ReadinessPermissions,
};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, budget_version_tables};
use aifina_store_sqlite::adapters::{
    apply_data_plane_migrations,
    coa::SqliteCoaRepository,
    journal,
    month_close::{
        self, BudgetVerificationBinding, LateDocDateDecisionInput, LateDocPostingLinkInput,
        RunSnapshotFilter, SqliteConfirmedCloseRequest, apply_month_close_history_migration,
        compute_close_financial_fingerprint_sqlite, compute_close_readiness_sqlite,
        execute_confirmed_month_close_sqlite, load_run_snapshot_by_id,
        load_run_snapshot_by_intent_key, query as query_month_close, query_runs_by_scope,
        record_late_doc_date_decision, record_late_doc_posting_link,
        require_confirmed_run_snapshot_by_id,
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

const DB_KEY: [u8; 32] = [27; 32];
const TENANT_A: &str = "ten_01J000000000000000000000A1";
const TENANT_B: &str = "ten_01J000000000000000000000B2";
const RSBU_COA: &str = include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MGMT_COA: &str = include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");
const PERIOD_DEC: &str = "2026-12";
const PERIOD_JAN: &str = "2027-01";
const AS_OF_DEC: &str = "2026-12-31";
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
        session_id: SessionId::from_parts(1, 0, actor_n),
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
    conn.execute_batch(&cal_sql)?;
    conn.execute_batch(&seed_month_close_tax_pack_sql())?;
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
        .map_err(|e| format!("bootstrap RSBU: {e:?}"))?;
    CoaProfileLoader::new(&mut coa, &cfg)
        .bootstrap_organization_coa(
            ctx,
            MGMT_COA,
            CurrencyCode::RUB,
            BusinessDate::parse("2024-01-01")?,
            1000,
        )
        .await
        .map_err(|e| format!("bootstrap MGMT: {e:?}"))?;

    month_close::dispatch(
        conn,
        ctx,
        "ledger.month_close.policy.configure",
        &json!({ "effectiveOn": AS_OF_DEC, "elections": close_elections_json() }),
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
    reason = "test fixture posts one regular or late RSBU/MGMT revenue journal entry"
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
                            "hotSlots": { "directionId": dir_id.as_str() },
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

fn readiness_input<'a>(
    org: &'a str,
    policy_version: &'a str,
    snapshot_version: &'a str,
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
        extra_exceptions: Vec::new(),
        permissions: chief_full_perms(),
    }
}

fn read_lock_epoch(conn: &Connection, org: &OrgId) -> Res<i64> {
    Ok(conn.query_row(
        "SELECT lock_epoch FROM fin_period_lock \
         WHERE org_id = ?1 AND book_code = 'RSBU' AND period_id = ?2",
        params![org.as_str(), PERIOD_DEC],
        |r| r.get(0),
    )?)
}

async fn compute_fp_and_readiness(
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
            readiness_input(ctx_c.org_id.as_str(), &pv, &sv),
            Some(1),
            NOW_MS,
        )
        .map_err(|e| format!("compute_readiness: {e:?}"))?;
        let epoch = read_lock_epoch(conn, &ctx_c.org_id)?;
        Ok((fp, readiness.readiness.snapshot_digest, epoch))
    })
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "test helper builds a CloseConfirmationV2 payload"
)]
fn make_confirmation(
    ctx: &TenantCtx,
    intent_key: &str,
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
        expected_policy_version: "p7".to_owned(),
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

fn osv_regular_credit(osv: &Value, account_code: &str) -> Res<i64> {
    for acc in osv["accounts"].as_array().ok_or("missing accounts")? {
        if acc["accountCode"].as_str() == Some(account_code) {
            return Ok(acc["regularCredit"]["minor"]
                .as_str()
                .ok_or("missing regularCredit.minor")?
                .parse()?);
        }
    }
    Ok(0)
}

#[expect(
    clippy::too_many_arguments,
    reason = "executes one confirmed close attempt in a single SQLite writer TX"
)]
async fn run_confirmed_close(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    confirmation: CloseConfirmationV2,
    expected_epoch: i64,
    limit_id: &PrefixedUlid,
    revision_no: i64,
    snapshot_version: &str,
    now_ms: i64,
) -> Res<(PrefixedUlid, Vec<String>)> {
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    let res = execute_confirmed_month_close_sqlite(
        conn,
        ctx,
        SqliteConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation,
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: expected_epoch,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx.org_id.as_str(), "p7", snapshot_version),
            budget_binding: Some(BudgetVerificationBinding {
                limit_id: limit_id.clone(),
                revision_no: Some(revision_no),
                as_of_epoch_ms: Some(DEC_AS_OF_MS),
                org_tz_offset_minutes: Some(180),
            }),
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms,
        },
    )
    .map_err(|e| format!("execute_confirmed_month_close_sqlite: {e:?}"))?;
    let CloseAdmissionOutcome::Executed { receipt, .. } = res.outcome else {
        return Err(format!("expected Executed, got {:?}", res.outcome).into());
    };
    tx.commit()?;
    Ok((receipt.close_run_id, res.reversed_entry_ids))
}

#[tokio::test]
async fn runs_snapshot_preserves_m1_and_m2_after_restart_and_january_v2() -> Res {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("run_snapshot.sqlite");
    let host = setup_db(&db_path, true).await?;

    let org_a = org_id(701);
    let org_b = org_id(702);
    let ctx_a = chief_ctx(&org_a, TENANT_A, 1)?;
    let ctx_b = chief_ctx(&org_b, TENANT_B, 2)?;
    let dir_a = ulid("dir", 701)?;
    let art_a = ulid("art", 701)?;
    let lim_a = ulid("lim", 701)?;
    let dir_b = ulid("dir", 702)?;
    let art_b = ulid("art", 702)?;
    let lim_b = ulid("lim", 702)?;

    seed_runnable_org(&host, &org_a, TENANT_A, &ctx_a, &dir_a, &art_a).await?;
    seed_runnable_org(&host, &org_b, TENANT_B, &ctx_b, &dir_b, &art_b).await?;
    seed_budget_revision(
        &host,
        &org_a,
        &lim_a,
        &dir_a,
        &art_a,
        &ulid("brv", 701)?,
        1,
        PERIOD_DEC,
        "2026-12-01",
        "2026-12-31",
        10_000_000,
        &ctx_a.actor_id,
        "b-a-v1",
    )
    .await?;
    seed_budget_revision(
        &host,
        &org_b,
        &lim_b,
        &dir_b,
        &art_b,
        &ulid("brv", 702)?,
        1,
        PERIOD_DEC,
        "2026-12-01",
        "2026-12-31",
        25_000_000,
        &ctx_b.actor_id,
        "b-b-v1",
    )
    .await?;

    // Post initial sales: Org A = 900_000 (Z161/Z162), Org B = 450_000 (isolation check).
    {
        let tx = host.begin_immediate_write().await?;
        post_revenue_entry(
            tx.conn()?,
            &ctx_a,
            "2026-12-20",
            900_000,
            &dir_a,
            &art_a,
            "sale-a-1",
            None,
        )
        .await?;
        post_revenue_entry(
            tx.conn()?,
            &ctx_b,
            "2026-12-21",
            450_000,
            &dir_b,
            &art_b,
            "sale-b-1",
            None,
        )
        .await?;
        tx.commit()?;
    }

    // Execute M1 on Org A and Org B.
    let (fp_a1, dig_a1, ep_a1) = compute_fp_and_readiness(&host, &ctx_a, "p7", "s1").await?;
    let (m1_a, _) = run_confirmed_close(
        &host,
        &ctx_a,
        make_confirmation(
            &ctx_a,
            "intent-a-c1",
            None,
            "v1",
            10_000_000,
            6_000_000,
            dig_a1,
            fp_a1,
        ),
        ep_a1,
        &lim_a,
        1,
        "s1",
        NOW_MS,
    )
    .await?;
    let (fp_b1, dig_b1, ep_b1) = compute_fp_and_readiness(&host, &ctx_b, "p7", "sb1").await?;
    let (m1_b, _) = run_confirmed_close(
        &host,
        &ctx_b,
        make_confirmation(
            &ctx_b,
            "intent-b-c1",
            None,
            "v1",
            25_000_000,
            28_500_000,
            dig_b1,
            fp_b1,
        ),
        ep_b1,
        &lim_b,
        1,
        "sb1",
        NOW_MS + 10,
    )
    .await?;

    // Publish January budget v2 (12_000_000) for Org A (Z161): must NOT alter M1.
    seed_budget_revision(
        &host,
        &org_a,
        &lim_a,
        &dir_a,
        &art_a,
        &ulid("brv", 703)?,
        2,
        PERIOD_JAN,
        "2027-01-01",
        "2027-01-31",
        12_000_000,
        &ctx_a.actor_id,
        "b-a-v2",
    )
    .await?;

    // Record D1 + late shift S (124_000) + posting link (Z162).
    let doc_s = ulid("doc", 701)?;
    let d1_id = ulid("drf", 701)?;
    let link_id = ulid("mcl", 701)?;
    let d1_digest = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"doc": doc_s.as_str(), "part": "shift-S", "amt": 124_000}))?
    );
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let (entry_s, group_s) = post_revenue_entry(
            conn,
            &ctx_a,
            "2026-12-30",
            124_000,
            &dir_a,
            &art_a,
            "post-shift-s",
            Some("Z162 approved late shift S"),
        )
        .await?;
        let (d1_res, _) = record_late_doc_date_decision(
            conn,
            &ctx_a,
            &LateDocDateDecisionInput {
                id: &d1_id,
                book_code: "RSBU",
                document_id: &doc_s,
                external_part_key: "shift-S",
                economic_date: "2026-12-30",
                received_on: "2027-01-03",
                selected_date: "2026-12-30",
                target_period: PERIOD_DEC,
                intent_key: "decision-d1",
                body_digest: &d1_digest,
                policy_version: "p7",
                reason: "Late shift S approved for December",
                expected_period_epoch: ep_a1 + 1,
                expected_document_version: "v1",
                currency_code: "RUB",
                amount_minor: 124_000,
                resolution: "admit_original_period",
                reopen_approval_id: None,
                decision_digest: &d1_digest,
                decided_at_ms: NOW_MS + 1000,
            },
        )
        .map_err(|e| format!("record_d1: {e:?}"))?;
        assert_eq!(d1_res, d1_id);
        let entry_ulid = PrefixedUlid::parse(entry_s.as_str())?;
        record_late_doc_posting_link(
            conn,
            &ctx_a,
            &LateDocPostingLinkInput {
                id: &link_id,
                book_code: "RSBU",
                document_id: &doc_s,
                external_part_key: "shift-S",
                decision_id: &d1_id,
                decision_digest: &d1_digest,
                posting_intent_key: "post-shift-s",
                body_digest: &d1_digest,
                entry_id: &entry_ulid,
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
                posted_at_ms: NOW_MS + 1100,
            },
        )
        .map_err(|e| format!("record_link: {e:?}"))?;
        tx.commit()?;
    }

    // Before C2: M1 snapshot must still show 900_000 and 0 late links.
    {
        let ctx_c = ctx_a.clone();
        let m1_c = m1_a.clone();
        let snap = read_on(&host, move |conn| {
            Ok(load_run_snapshot_by_id(
                conn,
                &ctx_c,
                RunSnapshotFilter {
                    book_code: BookScope::Rsbu,
                    posting_period: PERIOD_DEC,
                    close_run_id: &m1_c,
                },
            )
            .map_err(|e| format!("m1 before c2: {e:?}"))?)
        })
        .await?;
        assert_eq!(snap.status, "SUCCEEDED");
        assert_eq!(
            osv_regular_credit(snap.osv_snapshot.as_ref().ok_or("no osv")?, "90.01.1")?,
            900_000
        );
        assert!(snap.late_posting_links.is_empty());
    }

    // Execute C2 -> M2 superseding M1.
    let (fp_a2, dig_a2, ep_a2) = compute_fp_and_readiness(&host, &ctx_a, "p7", "s2").await?;
    let (m2_a, reversed_ids) = run_confirmed_close(
        &host,
        &ctx_a,
        make_confirmation(
            &ctx_a,
            "intent-a-c2",
            Some(m1_a.clone()),
            "v1",
            10_000_000,
            6_000_000,
            dig_a2,
            fp_a2,
        ),
        ep_a2,
        &lim_a,
        1,
        "s2",
        NOW_MS + 2000,
    )
    .await?;
    assert!(!reversed_ids.is_empty());

    // Simulate restart: drop writer/reader host and reopen encrypted SQLite file.
    let restart_t0 = Instant::now();
    drop(host);
    let host = open_host(&db_path)?;
    let restart_secs = restart_t0.elapsed().as_secs_f64();
    eprintln!("J07b reopen_encrypted_sqlite_s={restart_secs:.6}");

    // Read M1, M2, and Org B after reopen.
    let ctx_a_c = ctx_a.clone();
    let ctx_b_c = ctx_b.clone();
    let m1_a_c = m1_a.clone();
    let m2_a_c = m2_a.clone();
    let m1_b_c = m1_b.clone();
    let (m1_snap, m2_snap, m1_by_key, b_snap, runs_json) = read_on(&host, move |conn| {
        let m1 = load_run_snapshot_by_id(
            conn,
            &ctx_a_c,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &m1_a_c,
            },
        )
        .map_err(|e| format!("m1 after reopen: {e:?}"))?;
        let m2 = load_run_snapshot_by_id(
            conn,
            &ctx_a_c,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &m2_a_c,
            },
        )
        .map_err(|e| format!("m2 after reopen: {e:?}"))?;
        let m1_key = load_run_snapshot_by_intent_key(
            conn,
            &ctx_a_c,
            BookScope::Rsbu,
            PERIOD_DEC,
            "intent-a-c1",
        )
        .map_err(|e| format!("m1 by intent: {e:?}"))?;
        let b = load_run_snapshot_by_id(
            conn,
            &ctx_b_c,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &m1_b_c,
            },
        )
        .map_err(|e| format!("org b: {e:?}"))?;
        let runs = query_runs_by_scope(conn, &ctx_a_c, BookScope::Rsbu, PERIOD_DEC, None)
            .map_err(|e| format!("query_runs_by_scope: {e:?}"))?;
        Ok((m1, m2, m1_key, b, runs))
    })
    .await?;

    assert_eq!(m1_snap.status, "SUPERSEDED");
    assert_eq!(m1_snap.budget_version.as_deref(), Some("v1"));
    assert_eq!(m1_snap.budget_plan, Some(rub(10_000_000)));
    assert_eq!(m1_snap.budget_actual, Some(rub(6_000_000)));
    assert_eq!(m1_snap.budget_variance, Some(rub(-4_000_000)));
    assert_eq!(
        osv_regular_credit(m1_snap.osv_snapshot.as_ref().ok_or("no m1 osv")?, "90.01.1")?,
        900_000
    );
    assert!(m1_snap.late_posting_links.is_empty());
    assert_eq!(m1_by_key.id, m1_snap.id);
    assert_eq!(m1_by_key.budget_variance, Some(rub(-4_000_000)));

    assert_eq!(m2_snap.status, "SUCCEEDED");
    assert_eq!(m2_snap.superseded_run_id.as_deref(), Some(m1_a.as_str()));
    assert_eq!(
        osv_regular_credit(m2_snap.osv_snapshot.as_ref().ok_or("no m2 osv")?, "90.01.1")?,
        1_024_000
    );
    assert_eq!(m2_snap.late_posting_links.len(), 1);
    assert_eq!(
        m2_snap.late_posting_links[0]["externalPartKey"].as_str(),
        Some("shift-S")
    );
    assert_eq!(
        m2_snap.reversed_entry_ids.as_ref().map(Vec::len),
        Some(reversed_ids.len())
    );
    assert_eq!(
        m2_snap.receipt_v2.as_ref().map(|r| r.status),
        Some(aifina_ledger::domain::month_close::CloseRunStatus::Succeeded)
    );
    assert_eq!(
        m1_snap.receipt_v2.as_ref().map(|r| r.status),
        Some(aifina_ledger::domain::month_close::CloseRunStatus::Superseded)
    );

    // Org B isolation.
    assert_eq!(b_snap.budget_plan, Some(rub(25_000_000)));
    assert_eq!(b_snap.budget_actual, Some(rub(28_500_000)));
    assert_eq!(b_snap.budget_variance, Some(rub(3_500_000)));
    assert_eq!(
        osv_regular_credit(b_snap.osv_snapshot.as_ref().ok_or("no b osv")?, "90.01.1")?,
        450_000
    );

    assert_eq!(runs_json["originMetadataAvailable"], json!(true));
    assert_eq!(runs_json["runs"].as_array().map(Vec::len), Some(2));

    // Negative cases: 404 without falling back to M2.
    let missing_id = ulid("mcr", 999_999)?;
    let ctx_a_c = ctx_a.clone();
    let m1_a_c = m1_a.clone();
    let m1_b_c = m1_b.clone();
    read_on(&host, move |conn| {
        for (label, book, period, id) in [
            ("nonexistent", BookScope::Rsbu, PERIOD_DEC, &missing_id),
            ("foreign_org", BookScope::Rsbu, PERIOD_DEC, &m1_b_c),
            ("wrong_book", BookScope::Mgmt, PERIOD_DEC, &m1_a_c),
            ("wrong_period", BookScope::Rsbu, PERIOD_JAN, &m1_a_c),
        ] {
            let err = load_run_snapshot_by_id(
                conn,
                &ctx_a_c,
                RunSnapshotFilter {
                    book_code: book,
                    posting_period: period,
                    close_run_id: id,
                },
            )
            .expect_err(label);
            assert_eq!(err.status, 404, "{label}");
            assert_eq!(err.code, "aifina.ledger.close_run_not_found", "{label}");
        }
        let err_key = load_run_snapshot_by_intent_key(
            conn,
            &ctx_a_c,
            BookScope::Rsbu,
            PERIOD_DEC,
            "intent-b-c1",
        )
        .expect_err("foreign intent key");
        assert_eq!(err_key.status, 404);
        Ok(())
    })
    .await?;

    // Restricted scope checks: redacted header + 403 on detail endpoints.
    for (label, read_sensitive, dirs) in [
        ("no_sensitive", false, "*"),
        ("narrow_dir", true, "dir_only_one"),
    ] {
        let mut restricted = ctx_a.clone();
        restricted.read_sensitive = read_sensitive;
        restricted.visible_direction_ids = dirs.into();
        let m1_c = m1_a.clone();
        read_on(&host, move |conn| {
            let header = load_run_snapshot_by_id(
                conn,
                &restricted,
                RunSnapshotFilter {
                    book_code: BookScope::Rsbu,
                    posting_period: PERIOD_DEC,
                    close_run_id: &m1_c,
                },
            )
            .map_err(|e| format!("{label} header: {e:?}"))?;
            assert!(!header.detail_allowed, "{label}");
            assert!(header.author_id.is_none(), "{label}");
            assert!(header.intent_key.is_none(), "{label}");
            assert!(header.osv_snapshot.is_none(), "{label}");
            assert!(header.source_snapshots.is_empty(), "{label}");
            assert!(header.late_posting_links.is_empty(), "{label}");
            assert!(header.receipt_v2.is_none(), "{label}");
            assert!(header.vat170_count.is_none(), "{label}");
            assert!(
                header
                    .warnings
                    .iter()
                    .any(|w| w == "RESTRICTED_DETAIL_SCOPE"),
                "{label}"
            );
            for (qname, q) in [
                (
                    "Vat170",
                    MonthCloseQuery::Vat170 {
                        close_run_id: Some(m1_c.clone()),
                        vat_period: None,
                    },
                ),
                (
                    "DeferredBalances",
                    MonthCloseQuery::DeferredBalances {
                        close_run_id: m1_c.clone(),
                    },
                ),
                (
                    "DeferredItems",
                    MonthCloseQuery::DeferredItems {
                        close_run_id: m1_c.clone(),
                    },
                ),
            ] {
                let err = query_month_close(conn, &restricted, q).expect_err(qname);
                assert_eq!(err.status, 403, "{label}/{qname}");
                assert_eq!(
                    err.code, "aifina.authz.close_detail_forbidden",
                    "{label}/{qname}"
                );
            }
            let err_req = require_confirmed_run_snapshot_by_id(
                conn,
                &restricted,
                RunSnapshotFilter {
                    book_code: BookScope::Rsbu,
                    posting_period: PERIOD_DEC,
                    close_run_id: &m1_c,
                },
            )
            .expect_err("require_confirmed");
            assert_eq!(err_req.status, 403, "{label}");
            let err_intent = load_run_snapshot_by_intent_key(
                conn,
                &restricted,
                BookScope::Rsbu,
                PERIOD_DEC,
                "intent-a-c1",
            )
            .expect_err("intent restricted");
            assert_eq!(err_intent.status, 403, "{label}");
            let runs_val = query_month_close(
                conn,
                &restricted,
                MonthCloseQuery::Runs {
                    book_code: BookScope::Rsbu,
                    posting_period: PERIOD_DEC.into(),
                },
            )
            .map_err(|e| format!("{label} runs: {e:?}"))?;
            for row in runs_val["runs"].as_array().ok_or("runs array")? {
                assert_eq!(row["detailAllowed"], json!(false), "{label}");
                assert!(row.get("authorId").is_none(), "{label}");
                assert!(row.get("intentKey").is_none(), "{label}");
            }
            Ok(())
        })
        .await?;
    }

    Ok(())
}

#[tokio::test]
async fn legacy_run_without_metadata_and_pre_0019_rollback_view() -> Res {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("legacy_pre_0019.sqlite");
    let host = setup_db(&db_path, false).await?;

    let org = org_id(801);
    let ctx = chief_ctx(&org, TENANT_A, 10)?;
    let dir_id = ulid("dir", 801)?;
    let art_id = ulid("art", 801)?;
    seed_runnable_org(&host, &org, TENANT_A, &ctx, &dir_id, &art_id).await?;

    let legacy_id = ulid("mcr", 801)?;
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute(
            "UPDATE fin_period_lock SET lock_status = 'SOFT_CLOSED', lock_epoch = lock_epoch + 1, updated_at = 1000 \
             WHERE org_id = ?1 AND book_code = 'RSBU' AND period_id = ?2",
            params![org.as_str(), PERIOD_DEC],
        )?;
        conn.execute(
            "INSERT INTO fin_month_close_run \
             (id, org_id, book_code, posting_period, is_year_reformation, license_admission_epoch, \
              input_fingerprint, superseded_run_id, precheck_36_report_jcs, completed_stages_jcs, \
              pbu18_rounded_terms_count, pbu18_identity_residual_minor, status, started_at, completed_at) \
             VALUES (?1, ?2, 'RSBU', ?3, 0, 1, '0000000000000000000000000000000000000000000000000000000000000000', \
                     NULL, '{\"catalog\":\"L1\",\"checksEvaluated\":36,\"passed\":true}', '[]', 0, 0, 'RUNNING', 1000, NULL)",
            params![legacy_id.as_str(), org.as_str(), PERIOD_DEC],
        )?;
        let vat_id = ulid("vts", 801)?;
        conn.execute(
            "INSERT INTO tax_vat_170_proportion_snap \
             (id,org_id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,\
              direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,\
              exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,\
              deductible_6802_minor,capitalized_cost_minor,posted_entry_id,created_at) \
             VALUES (?1,?2,?3,?4,1000000,0,0,0,1000000,0,1,0,0,0,NULL,1000)",
            params![
                vat_id.as_str(),
                org.as_str(),
                legacy_id.as_str(),
                PERIOD_DEC
            ],
        )?;
        conn.execute(
            "UPDATE fin_month_close_run \
             SET completed_stages_jcs = '[\"STAGE0_PRECHECK\",\"STAGE1A_ASSETS\",\"STAGE1B_PREPAID_DEFERRED\",\"STAGE1C_VACATION_RESERVE\",\"STAGE1D_AVCO_TRUE_UP\",\"STAGE2_FX_REVALUATION\",\"STAGE3_DOUBTFUL_DEBT\",\"STAGE4_NORMATIVE_EXPENSES\",\"STAGE5_COST_POOLS\",\"STAGE6_ADMIN_SELLING\",\"STAGE6V_VAT_PROPORTION\",\"STAGE7_FINANCIAL_RESULT\",\"STAGE8_CURRENT_TAX\",\"STAGE9_DEFERRED_TAX\",\"STAGE10_FINALIZE\"]', \
                 status = 'SUCCEEDED', completed_at = 1100 \
             WHERE org_id = ?1 AND id = ?2",
            params![org.as_str(), legacy_id.as_str()],
        )?;
        tx.commit()?;
    }

    // Pre-0019: Runs keeps legacy shape without provenance/detail links; snapshot returns LEGACY_V1_UNKNOWN.
    let ctx_c = ctx.clone();
    let leg_c = legacy_id.clone();
    read_on(&host, move |conn| {
        let runs = query_month_close(
            conn,
            &ctx_c,
            MonthCloseQuery::Runs {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.into(),
            },
        )
        .map_err(|e| format!("pre-0019 runs: {e:?}"))?;
        let row = &runs["runs"][0];
        assert_eq!(row["id"], json!(leg_c.as_str()));
        assert!(row.get("originStatus").is_none());
        assert!(row.get("authorId").is_none());
        assert!(row.get("detailAllowed").is_none());

        let snap = load_run_snapshot_by_id(
            conn,
            &ctx_c,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &leg_c,
            },
        )
        .map_err(|e| format!("pre-0019 snap: {e:?}"))?;
        assert_eq!(snap.origin_status, "LEGACY_V1_UNKNOWN");
        assert!(!snap.origin_confirmed);
        assert!(snap.refresh_required);
        assert!(!snap.detail_allowed);
        assert!(snap.osv_snapshot.is_none());
        assert!(snap.warnings.iter().any(|w| w == LEGACY_ORIGIN_UNKNOWN));

        let err = require_confirmed_run_snapshot_by_id(
            conn,
            &ctx_c,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &leg_c,
            },
        )
        .expect_err("legacy snapshot missing");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.ledger.close_run_snapshot_missing");
        Ok(())
    })
    .await?;

    // Apply 0019: backfill preserves LEGACY_V1_UNKNOWN with zero fabricated metadata.
    {
        let tx = host.begin_immediate_write().await?;
        apply_month_close_history_migration(tx.conn()?)?;
        tx.commit()?;
    }

    let ctx_c = ctx.clone();
    let leg_c = legacy_id.clone();
    read_on(&host, move |conn| {
        let runs = query_month_close(
            conn,
            &ctx_c,
            MonthCloseQuery::Runs {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.into(),
            },
        )
        .map_err(|e| format!("post-0019 runs: {e:?}"))?;
        let row = &runs["runs"][0];
        assert_eq!(row["originStatus"], json!("LEGACY_V1_UNKNOWN"));
        assert_eq!(row["originConfirmed"], json!(false));
        assert_eq!(row["refreshRequired"], json!(true));
        assert_eq!(row["detailAllowed"], json!(false));
        assert!(row.get("authorId").is_none());

        let snap = load_run_snapshot_by_id(
            conn,
            &ctx_c,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &leg_c,
            },
        )
        .map_err(|e| format!("post-0019 snap: {e:?}"))?;
        assert_eq!(snap.origin_status, "LEGACY_V1_UNKNOWN");
        assert!(!snap.origin_confirmed);
        assert!(snap.refresh_required);
        assert!(!snap.detail_allowed);
        assert!(snap.author_id.is_none());
        assert!(snap.budget_version.is_none());
        assert!(snap.osv_snapshot.is_none());
        Ok(())
    })
    .await?;

    Ok(())
}
