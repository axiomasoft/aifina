//! Live PostgreSQL 19 `FORCE RLS` integration tests for `J07a`:
//! immutable close-run snapshot reads scoped by `(org_id, book_code, posting_period, id)`,
//! original `intent_key` reconciliation, per-detail access enforcement, restart durability,
//! cross-org/period/book refusals, January `v2` non-interference, and `LEGACY_V1_UNKNOWN`
//! / pre-`0019` rollback-safe listing (`Z161`, `Z162`, `Z164`, `Z167`).
#![forbid(unsafe_code)]

#[expect(
    dead_code,
    reason = "reused PG19 testcontainer helper exposes src_db for multi-db cloning tests"
)]
#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;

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
use aifina_schema_gen::budget_version_tables;
use aifina_store_pg::{
    TenantPrologueCtx,
    adapters::{
        coa::PgCoaRepository,
        journal,
        month_close::{
            self, BudgetVerificationBinding, LateDocDateDecisionInput, LateDocPostingLinkInput,
            PgConfirmedCloseRequest, RunSnapshotFilter, apply_month_close_history_migration,
            apply_month_close_migration, compute_close_financial_fingerprint_pg,
            compute_close_readiness_pg, execute_confirmed_month_close_pg, load_run_snapshot_by_id,
            load_run_snapshot_by_intent_key, query_runs_by_scope, record_late_doc_date_decision,
            record_late_doc_posting_link, require_confirmed_run_snapshot_by_id,
        },
    },
    begin_read_tx, begin_write_tx,
};
use aifina_testkit::month_close_fixtures::{
    close_elections_json, rub_json, seed_month_close_tax_pack_sql,
    seed_weekday_production_calendar_sql,
};
use pg_databases::TestDatabases;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, postgres::PgPoolOptions};
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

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

fn restricted_ctx(base: &TenantCtx, read_sensitive: bool, directions: &str) -> TenantCtx {
    let mut c = base.clone();
    c.read_sensitive = read_sensitive;
    c.visible_direction_ids = directions.to_owned();
    c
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

fn chief_full_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&[
        "ledger.month_close.run",
        "ledger.period.soft_close",
        "ledger.entry.read",
    ])
}

async fn setup_db(db_name: &'static str, apply_0019: bool) -> Res<(TestDatabases, PgPool, PgPool)> {
    let dbs = TestDatabases::create("aifina_j07a_pg", db_name, None, async |pool| {
        apply_dp_ddl(pool).await?;
        apply_month_close_migration(pool)
            .await
            .map_err(|e| e.to_string())?;
        let budget_sql = budget_version_tables::upgrade_sql(true).map_err(|e| e.to_string())?;
        sqlx::raw_sql(AssertSqlSafe(budget_sql))
            .execute(pool)
            .await
            .map_err(|e| format!("budget upgrade: {e}"))?;
        let cal_sql = seed_weekday_production_calendar_sql("RU", 2026)
            .map_err(|e| format!("cal sql: {e}"))?;
        let pack_sql = seed_month_close_tax_pack_sql();
        let mut atx = pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *atx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::raw_sql(AssertSqlSafe(cal_sql))
            .execute(&mut *atx)
            .await
            .map_err(|e| format!("cal seed: {e}"))?;
        sqlx::raw_sql(AssertSqlSafe(pack_sql))
            .execute(&mut *atx)
            .await
            .map_err(|e| format!("pack seed: {e}"))?;
        atx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| format!("create test pg19 db: {e}"))?;
    let admin = dbs.superuser(db_name).await?;
    if apply_0019 {
        apply_month_close_history_migration(&admin).await?;
    }
    let runtime = PgPoolOptions::new()
        .max_connections(4)
        .connect(&dbs.dsn(db_name, "aifina_runtime", "aifina_rt_pw"))
        .await?;
    Ok((dbs, admin, runtime))
}

async fn seed_runnable_org(
    admin: &PgPool,
    runtime: &PgPool,
    org: &OrgId,
    tenant: &str,
    ctx: &TenantCtx,
    dir_id: &PrefixedUlid,
    art_id: &PrefixedUlid,
) -> Res {
    seed_pg_org_and_accounts(admin, tenant, org.as_str(), 1, "ACTIVE", false)
        .await
        .map_err(|e| format!("seed org: {e}"))?;
    let mut atx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *atx)
        .await?;
    sqlx::query("UPDATE public.core_organization SET functional_currency = 'RUB' WHERE id = $1")
        .bind(org.as_str())
        .execute(&mut *atx)
        .await?;
    sqlx::query(
        "INSERT INTO public.ref_direction \
         (id, org_id, created_at, name, name_sort_key, is_active, hierarchy_path) \
         VALUES ($1, $2, 1000, 'Main', 'main', TRUE, '/') ON CONFLICT DO NOTHING",
    )
    .bind(dir_id.as_str())
    .bind(org.as_str())
    .execute(&mut *atx)
    .await?;
    sqlx::query(
        "INSERT INTO public.ref_article \
         (org_id, id, name, name_sort_key, is_sensitive, article_kind, nu_deductible_mode, \
          created_at, is_active, parent_path) \
         VALUES ($1, $2, 'Revenue', 'revenue', FALSE, 'PNL_REV', 'DEDUCTIBLE_100', 1000, TRUE, '/') \
         ON CONFLICT DO NOTHING",
    )
    .bind(org.as_str())
    .bind(art_id.as_str())
    .execute(&mut *atx)
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_period_lock \
         (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
         VALUES ($1, 'RSBU', $2, 'OPEN', 1, $3, 1000) ON CONFLICT DO NOTHING",
    )
    .bind(org.as_str())
    .bind(PERIOD_DEC)
    .bind(ctx.actor_id.as_str())
    .execute(&mut *atx)
    .await?;
    atx.commit().await?;

    let mut tx = begin_write_tx(runtime, &prologue(ctx)).await?;
    {
        let mut coa = PgCoaRepository::new(tx.conn());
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
    }
    month_close::dispatch(
        tx.conn(),
        ctx,
        "ledger.month_close.policy.configure",
        &json!({ "effectiveOn": AS_OF_DEC, "elections": close_elections_json() }),
        "init-policy",
        NOW_MS,
        Some(1),
    )
    .await
    .map_err(|e| format!("configure_policy: {e:?}"))?;
    month_close::dispatch(
        tx.conn(),
        ctx,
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
    .await
    .map_err(|e| format!("set_inputs: {e:?}"))?;
    tx.commit().await?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture seeds one budget limit and revision row in PG19"
)]
async fn seed_budget_revision(
    admin: &PgPool,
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
    let mut atx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *atx)
        .await?;
    sqlx::query(
        "INSERT INTO public.trs_budget_scope (id, org_id, direction_id, article_id, period_month) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
    )
    .bind(limit_id.as_str())
    .bind(org.as_str())
    .bind(dir_id.as_str())
    .bind(art_id.as_str())
    .bind(period_month)
    .execute(&mut *atx)
    .await?;
    sqlx::query(
        "INSERT INTO public.trs_bdds_limit \
         (org_id, id, currency_code, limit_minor, reserved_minor, consumed_minor, policy) \
         VALUES ($1, $2, 'RUB', $3, 0, 0, 'SIGNAL') ON CONFLICT DO NOTHING",
    )
    .bind(org.as_str())
    .bind(limit_id.as_str())
    .bind(plan_minor)
    .execute(&mut *atx)
    .await?;
    sqlx::query(
        "INSERT INTO public.trs_budget_counter \
         (id, org_id, currency_code, schema_version, active_revision_id, active_revision_no, \
          request_reserved_minor, execution_reserved_minor, executed_minor, \
          legacy_unsplit_reserved_minor, split_status, updated_at_ms) \
         VALUES ($1, $2, 'RUB', 1, NULL, NULL, 0, 0, 0, NULL, 'VERIFIED', 1000) \
         ON CONFLICT DO NOTHING",
    )
    .bind(limit_id.as_str())
    .bind(org.as_str())
    .execute(&mut *atx)
    .await?;
    let digest = format!(
        "sha256:{}",
        jcs_sha256_hex(
            &json!({"limit": limit_id.as_str(), "rev": revision_no, "plan": plan_minor})
        )?
    );
    sqlx::query(
        "INSERT INTO public.trs_budget_revision \
         (id, org_id, limit_id, revision_no, schema_version, period_month, period_start_day, \
          period_end_day, currency_code, plan_limit_minor, execution_limit_minor, policy, \
          execution_policy, author_principal_id, basis_ref, policy_epoch, attempt_key, \
          intent_digest, published_at_ms) \
         VALUES ($1,$2,$3,$4,1,$5,$6,$7,'RUB',$8,NULL,'SIGNAL',NULL,$9,'Z133',1,$10,$11,$12)",
    )
    .bind(rev_id.as_str())
    .bind(org.as_str())
    .bind(limit_id.as_str())
    .bind(revision_no)
    .bind(period_month)
    .bind(start_day)
    .bind(end_day)
    .bind(plan_minor)
    .bind(actor.as_str())
    .bind(attempt_key)
    .bind(&digest)
    .bind(NOW_MS + revision_no)
    .execute(&mut *atx)
    .await?;
    atx.commit().await?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture posts one regular or late RSBU revenue journal entry"
)]
async fn post_revenue_entry(
    conn: &mut PgConnection,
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
    let mut coa = PgCoaRepository::new(conn);
    let av_51 = coa
        .resolve_account_by_code(ctx, BookScope::Rsbu, "51", slice)
        .await
        .map_err(|e| format!("resolve 51: {e:?}"))?
        .ok_or("missing 51")?;
    let av_90 = coa
        .resolve_account_by_code(ctx, BookScope::Rsbu, "90.01.1", slice)
        .await
        .map_err(|e| format!("resolve 90.01.1: {e:?}"))?
        .ok_or("missing 90.01.1")?;
    let av_mcash = coa
        .resolve_account_by_code(ctx, BookScope::Mgmt, "M.CASH", slice)
        .await
        .map_err(|e| format!("resolve M.CASH: {e:?}"))?
        .ok_or("missing M.CASH")?;
    let av_mrev = coa
        .resolve_account_by_code(ctx, BookScope::Mgmt, "M.REV", slice)
        .await
        .map_err(|e| format!("resolve M.REV: {e:?}"))?
        .ok_or("missing M.REV")?;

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
    let raw = journal::dispatch(conn, ctx, cmd_key, &dispatch_payload, idemp_key, NOW_MS)
        .await
        .map_err(|e| format!("journal::dispatch: {e:?}"))?
        .ok_or("journal::dispatch returned None")?;
    let v: Value = serde_json::from_str(&raw)?;
    let group_id = PrefixedUlid::parse(
        v.get("postingGroupId")
            .and_then(Value::as_str)
            .ok_or("missing postingGroupId")?,
    )?;
    let entry_id_str: String = sqlx::query_scalar(
        "SELECT id FROM public.fin_journal_entry \
         WHERE org_id = $1 AND posting_group_id = $2 AND book_code = 'RSBU' ORDER BY id LIMIT 1",
    )
    .bind(ctx.org_id.as_str())
    .bind(group_id.as_str())
    .fetch_one(&mut *conn)
    .await?;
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

async fn compute_readiness_and_fp(
    pool: &PgPool,
    ctx: &TenantCtx,
    policy_version: &str,
    snapshot_version: &str,
) -> Res<(String, String, i64)> {
    let mut tx = begin_read_tx(pool, &prologue(ctx)).await?;
    let fp = compute_close_financial_fingerprint_pg(
        tx.conn(),
        ctx,
        BookScope::Rsbu,
        PERIOD_DEC,
        false,
        Some(1),
        NOW_MS,
    )
    .await
    .map_err(|e| format!("compute_fp: {e:?}"))?;
    let readiness = compute_close_readiness_pg(
        tx.conn(),
        ctx,
        readiness_input(ctx.org_id.as_str(), policy_version, snapshot_version),
        Some(1),
        NOW_MS,
    )
    .await
    .map_err(|e| format!("compute_readiness: {e:?}"))?;
    let (_status, epoch): (String, i64) = sqlx::query_as(
        "SELECT lock_status, lock_epoch FROM public.fin_period_lock \
         WHERE org_id = $1 AND book_code = 'RSBU' AND period_id = $2",
    )
    .bind(ctx.org_id.as_str())
    .bind(PERIOD_DEC)
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    Ok((fp, readiness.readiness.snapshot_digest, epoch))
}

#[expect(
    clippy::too_many_arguments,
    reason = "test helper builds CloseConfirmationV2 for snapshot verification"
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_snapshot_preserves_m1_and_m2_after_restart_and_january_v2() -> Res {
    let db_name = "j07a_snap_main";
    let (dbs, admin, runtime) = setup_db(db_name, true).await?;

    let org_a = org_id(701);
    let org_b = org_id(702);
    let ctx_a = chief_ctx(&org_a, TENANT_A, 11)?;
    let ctx_b = chief_ctx(&org_b, TENANT_B, 22)?;
    let dir_a = ulid("dir", 710)?;
    let art_a = ulid("art", 711)?;
    let dir_b = ulid("dir", 720)?;
    let art_b = ulid("art", 721)?;
    let lim_a = ulid("bds", 712)?;
    let lim_b = ulid("bds", 722)?;
    let rev_a_dec = ulid("brv", 713)?;
    let rev_a_jan = ulid("brv", 714)?;
    let rev_b_dec = ulid("brv", 723)?;

    seed_runnable_org(&admin, &runtime, &org_a, TENANT_A, &ctx_a, &dir_a, &art_a).await?;
    seed_runnable_org(&admin, &runtime, &org_b, TENANT_B, &ctx_b, &dir_b, &art_b).await?;
    seed_budget_revision(
        &admin,
        &org_a,
        &lim_a,
        &dir_a,
        &art_a,
        &rev_a_dec,
        1,
        PERIOD_DEC,
        "2026-12-01",
        "2026-12-31",
        10_000_000,
        &ctx_a.actor_id,
        "bud-a-dec-v1",
    )
    .await?;
    seed_budget_revision(
        &admin,
        &org_b,
        &lim_b,
        &dir_b,
        &art_b,
        &rev_b_dec,
        1,
        PERIOD_DEC,
        "2026-12-01",
        "2026-12-31",
        25_000_000,
        &ctx_b.actor_id,
        "bud-b-dec-v1",
    )
    .await?;

    // Post initial December revenue: Org A = 900_000, Org B = 450_000.
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        post_revenue_entry(
            tx.conn(),
            &ctx_a,
            "2026-12-20",
            900_000,
            &dir_a,
            &art_a,
            "rev-a-1",
            None,
        )
        .await?;
        tx.commit().await?;
    }
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
        post_revenue_entry(
            tx.conn(),
            &ctx_b,
            "2026-12-21",
            450_000,
            &dir_b,
            &art_b,
            "rev-b-1",
            None,
        )
        .await?;
        tx.commit().await?;
    }

    // Confirm M1 for Org A (plan 10_000_000, actual 6_000_000 -> variance -4_000_000) and Org B.
    let (fp_a1, rd_a1, ep_a1) = compute_readiness_and_fp(&runtime, &ctx_a, "p7", "snap-a1").await?;
    let m1_a = {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let res = execute_confirmed_month_close_pg(
            tx.conn(),
            &ctx_a,
            PgConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx_a,
                    "intent-a-c1",
                    "p7",
                    None,
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd_a1,
                    fp_a1,
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep_a1,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(ctx_a.org_id.as_str(), "p7", "snap-a1"),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: lim_a.clone(),
                    revision_no: Some(1),
                    as_of_epoch_ms: Some(DEC_AS_OF_MS),
                    org_tz_offset_minutes: Some(180),
                }),
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS,
            },
        )
        .await
        .map_err(|e| format!("M1 Org A: {e:?}"))?;
        tx.commit().await?;
        match res.outcome {
            CloseAdmissionOutcome::Executed { receipt, .. } => receipt.close_run_id,
            other => return Err(format!("expected Executed, got {other:?}").into()),
        }
    };

    let (fp_b1, rd_b1, ep_b1) = compute_readiness_and_fp(&runtime, &ctx_b, "p7", "snap-b1").await?;
    let m1_b = {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
        let res = execute_confirmed_month_close_pg(
            tx.conn(),
            &ctx_b,
            PgConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx_b,
                    "intent-b-c1",
                    "p7",
                    None,
                    "v1",
                    25_000_000,
                    28_500_000,
                    rd_b1,
                    fp_b1,
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep_b1,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(ctx_b.org_id.as_str(), "p7", "snap-b1"),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: lim_b.clone(),
                    revision_no: Some(1),
                    as_of_epoch_ms: Some(DEC_AS_OF_MS),
                    org_tz_offset_minutes: Some(180),
                }),
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 10,
            },
        )
        .await
        .map_err(|e| format!("M1 Org B: {e:?}"))?;
        tx.commit().await?;
        match res.outcome {
            CloseAdmissionOutcome::Executed { receipt, .. } => receipt.close_run_id,
            other => return Err(format!("expected Executed Org B, got {other:?}").into()),
        }
    };

    // Capture original M1 snapshot before January v2 and before late shift S.
    let m1_before = {
        let mut tx = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
        let s = load_run_snapshot_by_id(
            tx.conn(),
            &ctx_a,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &m1_a,
            },
        )
        .await
        .map_err(|e| format!("read m1_before: {e:?}"))?;
        tx.commit().await?;
        s
    };
    assert_eq!(m1_before.status, "SUCCEEDED");
    assert_eq!(m1_before.origin_status, "CONFIRMED_V2");
    assert!(m1_before.origin_confirmed);
    assert!(m1_before.snapshot_available);
    assert!(m1_before.detail_allowed);
    assert_eq!(
        m1_before.author_id.as_deref(),
        Some(ctx_a.actor_id.as_str())
    );
    assert_eq!(m1_before.budget_version.as_deref(), Some("v1"));
    assert_eq!(m1_before.budget_plan, Some(rub(10_000_000)));
    assert_eq!(m1_before.budget_actual, Some(rub(6_000_000)));
    assert_eq!(m1_before.budget_variance, Some(rub(-4_000_000)));
    assert_eq!(m1_before.late_posting_links.len(), 0);
    assert_eq!(
        osv_regular_credit(
            m1_before.osv_snapshot.as_ref().ok_or("missing osv")?,
            "90.01.1"
        )?,
        900_000
    );

    // Publish January v2 (12_000_000) -> December M1 must remain untouched.
    seed_budget_revision(
        &admin,
        &org_a,
        &lim_a,
        &dir_a,
        &art_a,
        &rev_a_jan,
        2,
        PERIOD_JAN,
        "2027-01-01",
        "2027-01-31",
        12_000_000,
        &ctx_a.actor_id,
        "bud-a-jan-v2",
    )
    .await?;

    // Record D1 decision and post late shift S (124_000) for December.
    let doc_s = ulid("doc", 730)?;
    let dec_s = ulid("drf", 731)?;
    let link_s = ulid("mcl", 732)?;
    let d1_digest = jcs_sha256_hex(&json!({"doc": doc_s.as_str(), "amt": 124_000}))?;
    let body_d1 = jcs_sha256_hex(&json!({"kind": "d1", "doc": doc_s.as_str()}))?;
    let body_post = jcs_sha256_hex(&json!({"kind": "post", "doc": doc_s.as_str()}))?;
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let (_did, replayed) = record_late_doc_date_decision(
            tx.conn(),
            &ctx_a,
            &LateDocDateDecisionInput {
                id: &dec_s,
                book_code: "RSBU",
                document_id: &doc_s,
                external_part_key: "shift-S",
                economic_date: "2026-12-30",
                received_on: "2027-01-03",
                selected_date: "2026-12-30",
                target_period: PERIOD_DEC,
                intent_key: "d1-shift-s",
                body_digest: &body_d1,
                policy_version: "p7",
                reason: "authorized late shift posting",
                expected_period_epoch: ep_a1 + 1,
                expected_document_version: "rev1",
                currency_code: "RUB",
                amount_minor: 124_000,
                resolution: "admit_original_period",
                reopen_approval_id: None,
                decision_digest: &d1_digest,
                decided_at_ms: NOW_MS + 100,
            },
        )
        .await
        .map_err(|e| format!("record D1: {e:?}"))?;
        assert!(!replayed);
        let (entry_s, group_s) = post_revenue_entry(
            tx.conn(),
            &ctx_a,
            "2026-12-30",
            124_000,
            &dir_a,
            &art_a,
            "post-shift-s",
            Some("D1 authorized late shift"),
        )
        .await?;
        let entry_s_id = PrefixedUlid::parse(entry_s.as_str())?;
        record_late_doc_posting_link(
            tx.conn(),
            &ctx_a,
            &LateDocPostingLinkInput {
                id: &link_s,
                book_code: "RSBU",
                document_id: &doc_s,
                external_part_key: "shift-S",
                decision_id: &dec_s,
                decision_digest: &format!("sha256:{d1_digest}"),
                posting_intent_key: "post-shift-s",
                body_digest: &format!("sha256:{body_post}"),
                entry_id: &entry_s_id,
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
                posted_at_ms: NOW_MS + 120,
            },
        )
        .await
        .map_err(|e| format!("record late link: {e:?}"))?;
        tx.commit().await?;
    }

    // Reclose C2 -> M2 superseding M1 with revenue 1_024_000 and linked shift S.
    let (fp_a2, rd_a2, ep_a2) = compute_readiness_and_fp(&runtime, &ctx_a, "p7", "snap-a2").await?;
    let m2_a = {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx_a)).await?;
        let res = execute_confirmed_month_close_pg(
            tx.conn(),
            &ctx_a,
            PgConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: make_confirmation(
                    &ctx_a,
                    "intent-a-c2",
                    "p7",
                    Some(m1_a.clone()),
                    "v1",
                    10_000_000,
                    6_000_000,
                    rd_a2,
                    fp_a2,
                ),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep_a2,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(ctx_a.org_id.as_str(), "p7", "snap-a2"),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: lim_a.clone(),
                    revision_no: Some(1),
                    as_of_epoch_ms: Some(DEC_AS_OF_MS),
                    org_tz_offset_minutes: Some(180),
                }),
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 200,
            },
        )
        .await
        .map_err(|e| format!("M2 Org A: {e:?}"))?;
        tx.commit().await?;
        match res.outcome {
            CloseAdmissionOutcome::Executed { receipt, .. } => receipt.close_run_id,
            other => return Err(format!("expected Executed M2, got {other:?}").into()),
        }
    };

    // Simulate restart: close runtime pool and open a brand-new pool.
    runtime.close().await;
    let restarted = PgPoolOptions::new()
        .max_connections(4)
        .connect(&dbs.dsn(db_name, "aifina_runtime", "aifina_rt_pw"))
        .await?;

    let mut tx = begin_read_tx(&restarted, &prologue(&ctx_a)).await?;
    // 1. Both M1 (SUPERSEDED) and M2 (SUCCEEDED) remain readable separately with exact frozen OSV.
    let m1_after = load_run_snapshot_by_id(
        tx.conn(),
        &ctx_a,
        RunSnapshotFilter {
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC,
            close_run_id: &m1_a,
        },
    )
    .await
    .map_err(|e| format!("reload M1: {e:?}"))?;
    let m2_after = load_run_snapshot_by_id(
        tx.conn(),
        &ctx_a,
        RunSnapshotFilter {
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC,
            close_run_id: &m2_a,
        },
    )
    .await
    .map_err(|e| format!("reload M2: {e:?}"))?;

    assert_eq!(m1_after.status, "SUPERSEDED");
    assert_eq!(
        m1_after.financial_fingerprint,
        m1_before.financial_fingerprint
    );
    assert_eq!(
        m1_after.composite_input_digest,
        m1_before.composite_input_digest
    );
    assert_eq!(m1_after.osv_snapshot, m1_before.osv_snapshot);
    assert_eq!(m1_after.budget_variance, Some(rub(-4_000_000)));
    assert_eq!(m1_after.late_posting_links.len(), 0);
    assert_eq!(m1_after.emitted_entry_ids, m1_before.emitted_entry_ids);
    assert_eq!(m1_after.source_snapshots, m1_before.source_snapshots);
    assert_eq!(
        osv_regular_credit(m1_after.osv_snapshot.as_ref().ok_or("m1 osv")?, "90.01.1")?,
        900_000
    );

    assert_eq!(m2_after.status, "SUCCEEDED");
    assert_eq!(m2_after.superseded_run_id.as_deref(), Some(m1_a.as_str()));
    assert_eq!(m2_after.late_posting_links.len(), 1);
    assert_eq!(
        m2_after.late_posting_links[0]["externalPartKey"].as_str(),
        Some("shift-S")
    );
    assert!(
        m2_after
            .reversed_entry_ids
            .as_ref()
            .is_some_and(|v| !v.is_empty()),
        "M2 must record exact reversal IDs of M1"
    );
    assert_eq!(
        osv_regular_credit(m2_after.osv_snapshot.as_ref().ok_or("m2 osv")?, "90.01.1")?,
        1_024_000
    );

    // 2. Original intent_key lookup returns the exact historical run.
    let by_key = load_run_snapshot_by_intent_key(
        tx.conn(),
        &ctx_a,
        BookScope::Rsbu,
        PERIOD_DEC,
        "intent-a-c1",
    )
    .await
    .map_err(|e| format!("by_key M1: {e:?}"))?;
    assert_eq!(by_key.id, m1_a.as_str());
    assert_eq!(by_key.status, "SUPERSEDED");

    // 3. Extended Runs list + standard MonthCloseQuery::Runs expose provenance cleanly.
    let scoped = query_runs_by_scope(tx.conn(), &ctx_a, BookScope::Rsbu, PERIOD_DEC, None)
        .await
        .map_err(|e| format!("scoped list: {e:?}"))?;
    assert_eq!(scoped["originMetadataAvailable"], json!(true));
    assert_eq!(scoped["runs"].as_array().map(Vec::len), Some(2));
    let single = query_runs_by_scope(tx.conn(), &ctx_a, BookScope::Rsbu, PERIOD_DEC, Some(&m1_a))
        .await
        .map_err(|e| format!("scoped single: {e:?}"))?;
    assert_eq!(single["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(single["runs"][0]["id"], json!(m1_a.as_str()));

    let legacy_runs = month_close::query(
        tx.conn(),
        &ctx_a,
        MonthCloseQuery::Runs {
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC.to_owned(),
        },
    )
    .await
    .map_err(|e| format!("MonthCloseQuery::Runs: {e:?}"))?;
    assert_eq!(legacy_runs["runs"].as_array().map(Vec::len), Some(2));
    assert_eq!(legacy_runs["runs"][0]["detailAllowed"], json!(true));
    assert_eq!(
        legacy_runs["runs"][0]["authorId"],
        json!(ctx_a.actor_id.as_str())
    );
    assert_eq!(
        legacy_runs["runs"][0]["budgetVariance"],
        json!(rub(-4_000_000))
    );

    // 4. Missing ID, foreign Org B ID, wrong book, wrong period, and wrong intent_key all return 404 (never substitute M2).
    let missing_id = ulid("mcr", 99999)?;
    for (label, book, period, id) in [
        ("missing_id", BookScope::Rsbu, PERIOD_DEC, &missing_id),
        ("foreign_org_id", BookScope::Rsbu, PERIOD_DEC, &m1_b),
        ("wrong_book", BookScope::Mgmt, PERIOD_DEC, &m1_a),
        ("wrong_period", BookScope::Rsbu, PERIOD_JAN, &m1_a),
    ] {
        let err = load_run_snapshot_by_id(
            tx.conn(),
            &ctx_a,
            RunSnapshotFilter {
                book_code: book,
                posting_period: period,
                close_run_id: id,
            },
        )
        .await
        .expect_err(label);
        assert_eq!(err.status, 404, "{label}: {err:?}");
        assert_eq!(err.code, "aifina.ledger.close_run_not_found");
    }
    for (label, book, period, key) in [
        ("unknown_key", BookScope::Rsbu, PERIOD_DEC, "no-such-key"),
        (
            "foreign_org_key",
            BookScope::Rsbu,
            PERIOD_DEC,
            "intent-b-c1",
        ),
        (
            "wrong_period_key",
            BookScope::Rsbu,
            PERIOD_JAN,
            "intent-a-c1",
        ),
    ] {
        let err = load_run_snapshot_by_intent_key(tx.conn(), &ctx_a, book, period, key)
            .await
            .expect_err(label);
        assert_eq!(err.status, 404, "{label}: {err:?}");
    }

    // 5. Restricted caller cannot read sensitive provenance, OSV, sources, late links, or tax details.
    for restr in [
        restricted_ctx(&ctx_a, false, "*"),
        restricted_ctx(&ctx_a, true, "dir_only_one"),
    ] {
        let view = load_run_snapshot_by_id(
            tx.conn(),
            &restr,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &m2_a,
            },
        )
        .await
        .map_err(|e| format!("restricted header: {e:?}"))?;
        assert!(!view.detail_allowed);
        assert!(!view.detail_access.can_read_provenance);
        assert!(!view.detail_access.can_read_osv);
        assert!(!view.detail_access.can_read_sources);
        assert!(!view.detail_access.can_read_late_links);
        assert!(!view.detail_access.can_read_tax_details);
        assert!(view.author_id.is_none());
        assert!(view.intent_key.is_none());
        assert!(view.osv_snapshot.is_none());
        assert!(view.source_snapshots.is_empty());
        assert!(view.late_posting_links.is_empty());
        assert!(view.receipt_v2.is_none());
        assert!(view.vat170_count.is_none());
        assert!(view.warnings.iter().any(|w| w == "RESTRICTED_DETAIL_SCOPE"));

        assert_eq!(
            require_confirmed_run_snapshot_by_id(
                tx.conn(),
                &restr,
                RunSnapshotFilter {
                    book_code: BookScope::Rsbu,
                    posting_period: PERIOD_DEC,
                    close_run_id: &m2_a,
                },
            )
            .await
            .expect_err("require_confirmed restricted")
            .status,
            403
        );
        assert_eq!(
            load_run_snapshot_by_intent_key(
                tx.conn(),
                &restr,
                BookScope::Rsbu,
                PERIOD_DEC,
                "intent-a-c2"
            )
            .await
            .expect_err("intent_key restricted")
            .status,
            403
        );
        for q in [
            MonthCloseQuery::Vat170 {
                close_run_id: Some(m2_a.clone()),
                vat_period: None,
            },
            MonthCloseQuery::DeferredBalances {
                close_run_id: m2_a.clone(),
            },
            MonthCloseQuery::DeferredItems {
                close_run_id: m2_a.clone(),
            },
        ] {
            let err = month_close::query(tx.conn(), &restr, q)
                .await
                .expect_err("restricted tax detail");
            assert_eq!(err.status, 403);
        }
        let restr_runs = month_close::query(
            tx.conn(),
            &restr,
            MonthCloseQuery::Runs {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.to_owned(),
            },
        )
        .await
        .map_err(|e| format!("restricted runs: {e:?}"))?;
        assert_eq!(restr_runs["runs"][0]["detailAllowed"], json!(false));
        assert!(restr_runs["runs"][0].get("authorId").is_none());
        assert!(restr_runs["runs"][0].get("intentKey").is_none());
    }
    tx.commit().await?;

    // 6. Org B remains completely isolated with its own second budget variance (+3_500_000).
    let mut tx_b = begin_read_tx(&restarted, &prologue(&ctx_b)).await?;
    let snap_b = load_run_snapshot_by_id(
        tx_b.conn(),
        &ctx_b,
        RunSnapshotFilter {
            book_code: BookScope::Rsbu,
            posting_period: PERIOD_DEC,
            close_run_id: &m1_b,
        },
    )
    .await
    .map_err(|e| format!("read Org B: {e:?}"))?;
    assert_eq!(snap_b.budget_variance, Some(rub(3_500_000)));
    assert_eq!(
        osv_regular_credit(snap_b.osv_snapshot.as_ref().ok_or("b osv")?, "90.01.1")?,
        450_000
    );
    tx_b.commit().await?;

    restarted.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_run_without_metadata_and_pre_0019_rollback_view() -> Res {
    let (_dbs, admin, runtime) = setup_db("j07a_legacy", false).await?;
    let org = org_id(750);
    let ctx = chief_ctx(&org, TENANT_A, 33)?;
    let dir = ulid("dir", 751)?;
    let art = ulid("art", 752)?;
    let legacy_run_id = ulid("mcr", 753)?;

    seed_runnable_org(&admin, &runtime, &org, TENANT_A, &ctx, &dir, &art).await?;
    {
        let mut atx = admin.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *atx)
            .await?;
        sqlx::query(
            "INSERT INTO public.fin_month_close_run \
             (id, org_id, book_code, posting_period, is_year_reformation, license_admission_epoch, \
              input_fingerprint, superseded_run_id, precheck_36_report_jcs, completed_stages_jcs, \
              pbu18_rounded_terms_count, pbu18_identity_residual_minor, status, started_at, completed_at) \
             VALUES ($1,$2,'RSBU',$3,FALSE,1,$4,NULL,'{}','[]',0,0,'SUCCEEDED',1000,2000)",
        )
        .bind(legacy_run_id.as_str())
        .bind(org.as_str())
        .bind(PERIOD_DEC)
        .bind("cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc")
        .execute(&mut *atx)
        .await?;
        atx.commit().await?;
    }

    // Before 0019 (rollback/old-schema state): list preserves exact legacy shape without unverified transitions.
    {
        let mut tx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let old_runs = month_close::query(
            tx.conn(),
            &ctx,
            MonthCloseQuery::Runs {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.to_owned(),
            },
        )
        .await
        .map_err(|e| format!("pre-0019 runs: {e:?}"))?;
        let row = &old_runs["runs"][0];
        assert_eq!(row["id"], json!(legacy_run_id.as_str()));
        assert!(row.get("originStatus").is_none());
        assert!(row.get("authorId").is_none());
        assert!(row.get("detailAllowed").is_none());

        let snap = load_run_snapshot_by_id(
            tx.conn(),
            &ctx,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &legacy_run_id,
            },
        )
        .await
        .map_err(|e| format!("pre-0019 snap: {e:?}"))?;
        assert_eq!(snap.origin_status, "LEGACY_V1_UNKNOWN");
        assert_eq!(snap.schema_version, 1);
        assert!(!snap.origin_confirmed);
        assert!(snap.refresh_required);
        assert!(!snap.snapshot_available);
        assert!(!snap.detail_allowed);
        assert!(snap.author_id.is_none());
        assert!(snap.osv_snapshot.is_none());
        assert!(snap.warnings.iter().any(|w| w == LEGACY_ORIGIN_UNKNOWN));

        let err = require_confirmed_run_snapshot_by_id(
            tx.conn(),
            &ctx,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &legacy_run_id,
            },
        )
        .await
        .expect_err("pre-0019 require_confirmed");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.ledger.close_run_snapshot_missing");
        tx.commit().await?;
    }

    // Apply 0019 forward migration -> legacy row backfilled as LEGACY_V1_UNKNOWN without fabrication.
    apply_month_close_history_migration(&admin).await?;
    {
        let mut tx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let snap = load_run_snapshot_by_id(
            tx.conn(),
            &ctx,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &legacy_run_id,
            },
        )
        .await
        .map_err(|e| format!("post-0019 legacy snap: {e:?}"))?;
        assert_eq!(snap.origin_status, "LEGACY_V1_UNKNOWN");
        assert_eq!(snap.schema_version, 1);
        assert!(!snap.origin_confirmed);
        assert!(snap.refresh_required);
        assert!(!snap.snapshot_available);
        assert!(!snap.detail_allowed);
        assert!(snap.author_id.is_none());
        assert!(snap.intent_key.is_none());
        assert!(snap.policy_version.is_none());
        assert!(snap.budget_version.is_none());
        assert!(snap.budget_variance.is_none());
        assert!(snap.osv_snapshot.is_none());
        assert!(snap.warnings.iter().any(|w| w == LEGACY_ORIGIN_UNKNOWN));

        let post_runs = month_close::query(
            tx.conn(),
            &ctx,
            MonthCloseQuery::Runs {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.to_owned(),
            },
        )
        .await
        .map_err(|e| format!("post-0019 runs: {e:?}"))?;
        assert_eq!(
            post_runs["runs"][0]["originStatus"],
            json!("LEGACY_V1_UNKNOWN")
        );
        assert_eq!(post_runs["runs"][0]["detailAllowed"], json!(false));
        assert_eq!(post_runs["runs"][0]["refreshRequired"], json!(true));
        assert!(post_runs["runs"][0].get("authorId").is_none());

        let err = require_confirmed_run_snapshot_by_id(
            tx.conn(),
            &ctx,
            RunSnapshotFilter {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC,
                close_run_id: &legacy_run_id,
            },
        )
        .await
        .expect_err("post-0019 require_confirmed");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.ledger.close_run_snapshot_missing");
        tx.commit().await?;
    }

    runtime.close().await;
    Ok(())
}
