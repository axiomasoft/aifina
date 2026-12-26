//! Live PostgreSQL 19 `FORCE RLS` integration tests for `J06d`:
//! transactional confirmed month-close execution, budget-revision verification on date,
//! predecessor superseding, abort-before-commit rollback, concurrent race serialization,
//! lost-reply replay, tampered-body refusal, `D1`-bound late shift posting, and legacy v1
//! non-fabrication (`Z161`, `Z162`, `Z164`, `Z167`).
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
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, JournalEntryId, OrgId,
    PrefixedUlid, SessionId, TenantCtx, TenantId, WireMoney, domain::temporal::TemporalSlice,
    jcs_sha256_hex,
};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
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
use aifina_schema_gen::budget_version_tables;
use aifina_store_pg::{
    TenantPrologueCtx,
    adapters::{
        coa::PgCoaRepository,
        journal,
        month_close::{
            self, BudgetVerificationBinding, LateDocDateDecisionInput, LateDocPostingLinkInput,
            PgConfirmedCloseRequest, apply_month_close_history_migration,
            apply_month_close_migration, compute_close_financial_fingerprint_pg,
            compute_close_readiness_pg, execute_confirmed_month_close_pg,
            history::{load_history_by_intent_key, load_history_by_run_id},
            load_receipt_v2_by_intent_key, load_receipt_v2_by_run_id,
            record_late_doc_date_decision, record_late_doc_posting_link,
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
const AS_OF_DEC: &str = "2026-12-31";
/// 2026-12-31T12:00:00Z
const DEC_AS_OF_MS: i64 = 1_798_718_400_000;
/// 2027-01-03T12:00:00Z
const JAN_AS_OF_MS: i64 = 1_798_977_600_000;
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

async fn setup_db(db_name: &'static str, apply_0019: bool) -> Res<(PgPool, PgPool)> {
    let dbs = TestDatabases::create("aifina_j06d_pg", db_name, None, async |pool| {
        apply_dp_ddl(pool).await?;
        apply_month_close_migration(pool)
            .await
            .map_err(|e| e.to_string())?;
        let budget_sql = budget_version_tables::upgrade_sql(true).map_err(|e| e.to_string())?;
        sqlx::raw_sql(AssertSqlSafe(budget_sql))
            .execute(pool)
            .await
            .map_err(|e| format!("budget upgrade: {e}"))?;
        if apply_0019 {
            apply_month_close_history_migration(pool)
                .await
                .map_err(|e| e.to_string())?;
        }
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
    let runtime = PgPoolOptions::new()
        .max_connections(6)
        .connect(&dbs.dsn(db_name, "aifina_runtime", "aifina_rt_pw"))
        .await?;
    Ok((admin, runtime))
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
    }
    month_close::dispatch(
        tx.conn(),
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
    reason = "test fixture seeds one budget limit and its revision rows in PG19"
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
    reason = "test fixture posts one regular or late RSBU revenue journal entry via journal::dispatch"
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
    let raw = journal::dispatch(conn, ctx, cmd_key, &dispatch_payload, idemp_key, NOW_MS)
        .await
        .map_err(|e| format!("journal::dispatch ({cmd_key}): {e:?}"))?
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

async fn read_period_lock(pool: &PgPool, ctx: &TenantCtx) -> Res<(String, i64)> {
    let mut tx = begin_read_tx(pool, &prologue(ctx)).await?;
    let row: (String, i64) = sqlx::query_as(
        "SELECT lock_status, lock_epoch FROM public.fin_period_lock \
         WHERE org_id = $1 AND book_code = 'RSBU' AND period_id = $2",
    )
    .bind(ctx.org_id.as_str())
    .bind(PERIOD_DEC)
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(row)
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
        readiness_input(
            ctx.org_id.as_str(),
            policy_version,
            snapshot_version,
            Vec::new(),
        ),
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
    let (admin, runtime) = setup_db("j06d_z161", true).await?;

    // Primary Z161 amount + second amount on Org B (verifying multi-amount + RLS isolation).
    for (idx, (org, tenant, plan, actual, expected_var, sales)) in [
        (
            org_id(101),
            TENANT_A,
            10_000_000_i64,
            6_000_000_i64,
            -4_000_000_i64,
            900_000_i64,
        ),
        (
            org_id(102),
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
        seed_runnable_org(&admin, &runtime, &org, tenant, &ctx, &dir_id, &art_id).await?;
        seed_budget_revision(
            &admin,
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

        let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
        post_revenue_entry(
            tx.conn(),
            &ctx,
            "2026-12-15",
            sales,
            &dir_id,
            &art_id,
            &format!("sale-{n}"),
            None,
        )
        .await?;
        tx.commit().await?;

        let (fp, rd, epoch) = compute_readiness_and_fp(&runtime, &ctx, "p7", "S1").await?;
        let c1_key = format!("C1-{n}");
        let conf = make_confirmation(
            &ctx,
            &c1_key,
            "p7",
            None,
            "v1",
            plan,
            actual,
            rd.clone(),
            fp.clone(),
        );

        // Execute C1 under lock with live budget revision verification on December date.
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
        let res1 = execute_confirmed_month_close_pg(
            tx.conn(),
            &ctx,
            PgConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: conf.clone(),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: epoch,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S1", Vec::new()),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: limit_id.clone(),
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
        .map_err(|e| format!("C1 failed: {:?}", e.problem))?;
        tx.commit().await?;

        let m1_id = res1.outcome.receipt().close_run_id.clone();
        assert!(matches!(
            res1.outcome,
            CloseAdmissionOutcome::Executed { .. }
        ));
        assert_eq!(
            res1.outcome.receipt().budget_variance,
            Some(rub(expected_var))
        );
        assert!(!res1.outcome.receipt().emitted_entry_ids.is_empty());
        assert_eq!(read_period_lock(&runtime, &ctx).await?.0, "SOFT_CLOSED");

        // Lost response: repeat C1 -> ReplayedStored with 0 new runs/entries.
        let (entries_before, runs_before): (i64, i64) = {
            let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
            let ec: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM public.fin_journal_entry WHERE org_id = $1",
            )
            .bind(org.as_str())
            .fetch_one(rtx.conn())
            .await?;
            let rc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM public.fin_month_close_run WHERE org_id = $1",
            )
            .bind(org.as_str())
            .fetch_one(rtx.conn())
            .await?;
            rtx.commit().await?;
            (ec, rc)
        };

        // Lost response: repeat C1 even after month rollover (January as_of_epoch_ms) -> ReplayedStored with 0 new runs/entries.
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
        let replay = execute_confirmed_month_close_pg(
            tx.conn(),
            &ctx,
            PgConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: conf.clone(),
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: epoch,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S1", Vec::new()),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: limit_id.clone(),
                    revision_no: Some(1),
                    as_of_epoch_ms: Some(JAN_AS_OF_MS),
                    org_tz_offset_minutes: Some(180),
                }),
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 10,
            },
        )
        .await
        .map_err(|e| format!("C1 replay failed: {:?}", e.problem))?;
        tx.commit().await?;
        assert!(matches!(
            replay.outcome,
            CloseAdmissionOutcome::ReplayedStored { .. }
        ));
        assert!(replay.outcome.receipt().replayed_without_new_run);
        assert_eq!(replay.outcome.receipt().close_run_id, m1_id);

        // J06D-02 order & budget validation checks on first org:
        if idx == 0 {
            // 1) CloseIntakeGate::Closed + budget_binding -> 503 (never 404/409).
            let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
            let closed_err = execute_confirmed_month_close_pg(
                tx.conn(),
                &ctx,
                PgConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Closed {
                        reason: "maintenance".to_owned(),
                    },
                    confirmation: make_confirmation(
                        &ctx,
                        "C1-CLOSED-BUDGET",
                        "p7",
                        Some(m1_id.clone()),
                        "v1",
                        plan,
                        actual,
                        rd.clone(),
                        fp.clone(),
                    ),
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: epoch,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S1", Vec::new()),
                    budget_binding: Some(BudgetVerificationBinding {
                        limit_id: limit_id.clone(),
                        revision_no: Some(99),
                        as_of_epoch_ms: Some(JAN_AS_OF_MS),
                        org_tz_offset_minutes: Some(180),
                    }),
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 11,
                },
            )
            .await
            .expect_err("Closed intake gate must return 503 before budget check");
            assert_eq!(closed_err.problem.status, 503);
            tx.rollback().await?;

            // 2) Missing can_run_close + budget_binding -> 403 (no budget plan leak).
            let mut no_run_perms = chief_full_perms();
            no_run_perms.can_run_close = false;
            let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
            let auth_err = execute_confirmed_month_close_pg(
                tx.conn(),
                &ctx,
                PgConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: make_confirmation(
                        &ctx,
                        "C1-NO-PERM-BUDGET",
                        "p7",
                        Some(m1_id.clone()),
                        "v1",
                        plan + 999,
                        actual,
                        rd.clone(),
                        fp.clone(),
                    ),
                    current_policy_version: "p7",
                    permissions: no_run_perms,
                    expected_period_epoch: epoch,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S1", Vec::new()),
                    budget_binding: Some(BudgetVerificationBinding {
                        limit_id: limit_id.clone(),
                        revision_no: Some(1),
                        as_of_epoch_ms: Some(DEC_AS_OF_MS),
                        org_tz_offset_minutes: Some(180),
                    }),
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 12,
                },
            )
            .await
            .expect_err("missing can_run_close must fail with 403 before budget check");
            assert_eq!(auth_err.problem.status, 403);
            tx.rollback().await?;

            // 3) Arbitrary / mismatched budget_version -> 422 / 409.
            for (key_suffix, bver, bound_rev, as_of, tz, expected_status) in [
                (
                    "ARB",
                    "arbitrary-label",
                    None,
                    Some(DEC_AS_OF_MS),
                    Some(180),
                    422_u16,
                ),
                (
                    "MISMATCH",
                    "v1",
                    Some(2),
                    Some(DEC_AS_OF_MS),
                    Some(180),
                    409_u16,
                ),
                ("HALFTZ", "v1", Some(1), Some(DEC_AS_OF_MS), None, 422_u16),
                (
                    "OUTRANGE",
                    "v1",
                    Some(1),
                    Some(JAN_AS_OF_MS),
                    Some(180),
                    409_u16,
                ),
            ] {
                let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
                let err = execute_confirmed_month_close_pg(
                    tx.conn(),
                    &ctx,
                    PgConfirmedCloseRequest {
                        intake_gate: CloseIntakeGate::Open,
                        confirmation: make_confirmation(
                            &ctx,
                            &format!("C1-BAD-BUDGET-{key_suffix}"),
                            "p7",
                            Some(m1_id.clone()),
                            bver,
                            plan,
                            actual,
                            rd.clone(),
                            fp.clone(),
                        ),
                        current_policy_version: "p7",
                        permissions: chief_full_perms(),
                        expected_period_epoch: epoch,
                        confirmed_import_boundary: None,
                        readiness_input: readiness_input(
                            ctx.org_id.as_str(),
                            "p7",
                            "S1",
                            Vec::new(),
                        ),
                        budget_binding: Some(BudgetVerificationBinding {
                            limit_id: limit_id.clone(),
                            revision_no: bound_rev,
                            as_of_epoch_ms: as_of,
                            org_tz_offset_minutes: tz,
                        }),
                        license_admission_epoch: Some(1),
                        permission_epoch: 1,
                        now_ms: NOW_MS + 13,
                    },
                )
                .await
                .expect_err("invalid budget binding must be rejected");
                assert_eq!(err.problem.status, expected_status, "case {key_suffix}");
                tx.rollback().await?;
            }
        }

        // Publish January v2 (plan 12_000_000) and verify December M1 stays pinned to v1.
        seed_budget_revision(
            &admin,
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
            &format!("pub-v2-{n}"),
        )
        .await?;

        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let hist = load_history_by_run_id(rtx.conn(), &ctx, &m1_id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing M1 history")?;
        assert_eq!(hist.status, "SUCCEEDED");
        assert_eq!(hist.budget_version.as_deref(), Some("v1"));
        assert_eq!(hist.budget_variance_minor, Some(expected_var));
        let jan_plan: i64 = sqlx::query_scalar(
            "SELECT plan_limit_minor FROM public.trs_budget_revision \
             WHERE org_id = $1 AND limit_id = $2 AND period_month = '2027-01' AND revision_no = 2",
        )
        .bind(org.as_str())
        .bind(limit_id.as_str())
        .fetch_one(rtx.conn())
        .await?;
        assert_eq!(jan_plan, 12_000_000);
        rtx.commit().await?;

        // Different intent_key with same inputs -> NoopCurrent, 0 new entries/runs.
        let (_st, epoch_after) = read_period_lock(&runtime, &ctx).await?;
        let conf_alt = make_confirmation(
            &ctx,
            &format!("C1-ALT-{n}"),
            "p7",
            Some(m1_id.clone()),
            "v1",
            plan,
            actual,
            rd,
            fp,
        );
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
        let noop = execute_confirmed_month_close_pg(
            tx.conn(),
            &ctx,
            PgConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: conf_alt,
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: epoch_after,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S1", Vec::new()),
                budget_binding: Some(BudgetVerificationBinding {
                    limit_id: limit_id.clone(),
                    revision_no: Some(1),
                    as_of_epoch_ms: Some(DEC_AS_OF_MS),
                    org_tz_offset_minutes: Some(180),
                }),
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 20,
            },
        )
        .await
        .map_err(|e| format!("C1-ALT failed: {:?}", e.problem))?;
        tx.commit().await?;
        assert!(matches!(
            noop.outcome,
            CloseAdmissionOutcome::NoopCurrent { .. }
        ));

        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let ec_after: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_journal_entry WHERE org_id = $1")
                .bind(org.as_str())
                .fetch_one(rtx.conn())
                .await?;
        let rc_after: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_run WHERE org_id = $1")
                .bind(org.as_str())
                .fetch_one(rtx.conn())
                .await?;
        rtx.commit().await?;
        assert_eq!(ec_after, entries_before);
        assert_eq!(rc_after, runs_before);
    }

    // Cross-org RLS check: Org A cannot see Org B's C1-2 receipt.
    let ctx_a = chief_ctx(&org_id(101), TENANT_A, 1)?;
    let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_a)).await?;
    assert!(
        load_history_by_intent_key(rtx.conn(), &ctx_a, "C1-2")
            .await
            .map_err(|e| format!("{e:?}"))?
            .is_none()
    );
    rtx.commit().await?;
    Ok(())
}

#[tokio::test]
async fn z162_late_shift_d1_decision_single_posting_and_reclose_m2() -> Res {
    let (admin, runtime) = setup_db("j06d_z162", true).await?;
    let org = org_id(201);
    let ctx = chief_ctx(&org, TENANT_A, 1)?;
    let dir_id = ulid("dir", 201)?;
    let art_id = ulid("art", 201)?;
    seed_runnable_org(&admin, &runtime, &org, TENANT_A, &ctx, &dir_id, &art_id).await?;

    // Post initial December revenue 900_000 and run M1.
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let (orig_sale_id, _) = post_revenue_entry(
        tx.conn(),
        &ctx,
        "2026-12-20",
        900_000,
        &dir_id,
        &art_id,
        "orig-sale-900k",
        None,
    )
    .await?;
    tx.commit().await?;

    let (fp1, rd1, ep1) = compute_readiness_and_fp(&runtime, &ctx, "p7", "S1").await?;
    let c1 = make_confirmation(
        &ctx, "C1", "p7", None, "v1", 10_000_000, 6_000_000, rd1, fp1,
    );
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let r1 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: c1,
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep1,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS,
        },
    )
    .await
    .map_err(|e| format!("M1 failed: {:?}", e.problem))?;
    tx.commit().await?;
    let m1_id = r1.outcome.receipt().close_run_id.clone();
    let m1_emitted = r1.outcome.receipt().emitted_entry_ids.clone();
    let m1_osv = r1.osv_snapshot_jcs.as_deref().ok_or("missing M1 OSV")?;
    assert_eq!(osv_regular_credit(m1_osv, "90.01.1")?, 900_000);

    // Late shift S (2026-12-30, 124_000) arrives twice on 2027-01-03.
    // Record D1 decision, simulate lost reply, repeat D1 -> single row.
    let doc_s = ulid("doc", 202)?;
    let d1_id = ulid("drf", 202)?;
    let d1_body = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"shift": "S", "amt": -124_000}))?
    );
    let d1_digest = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"d1": "admit_original_period", "date": "2026-12-30"}))?
    );
    let (_st, ep_soft) = read_period_lock(&runtime, &ctx).await?;
    let d1_input = LateDocDateDecisionInput {
        id: &d1_id,
        book_code: "RSBU",
        document_id: &doc_s,
        external_part_key: "shift-S",
        economic_date: "2026-12-30",
        received_on: "2027-01-03",
        selected_date: "2026-12-30",
        target_period: PERIOD_DEC,
        intent_key: "D1",
        body_digest: &d1_body,
        policy_version: "p7",
        reason: "late shift S admitted to 2026-12",
        expected_period_epoch: ep_soft,
        expected_document_version: "v1",
        currency_code: "RUB",
        amount_minor: -124_000,
        resolution: "admit_original_period",
        reopen_approval_id: None,
        decision_digest: &d1_digest,
        decided_at_ms: NOW_MS + 100,
    };
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let (id_a, rep_a) = record_late_doc_date_decision(tx.conn(), &ctx, &d1_input)
        .await
        .map_err(|e| format!("D1 insert: {e:?}"))?;
    tx.commit().await?;
    assert!(!rep_a);
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let (id_b, rep_b) = record_late_doc_date_decision(tx.conn(), &ctx, &d1_input)
        .await
        .map_err(|e| format!("D1 replay: {e:?}"))?;
    tx.commit().await?;
    assert!(rep_b);
    assert_eq!(id_a, id_b);

    // Separate posting of shift S (124_000) bound to D1; duplicate shift S rejected.
    let link_id = ulid("mcl", 202)?;
    let link_body = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"post": "shift-S", "amt": -124_000}))?
    );
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let (shift_s_entry, shift_s_group) = post_revenue_entry(
        tx.conn(),
        &ctx,
        "2026-12-30",
        124_000,
        &dir_id,
        &art_id,
        "POST-S-1",
        Some("D1 approved late shift S for 2026-12"),
    )
    .await?;
    let shift_s_entry_ulid = PrefixedUlid::parse(shift_s_entry.as_str())?;
    let link_in = LateDocPostingLinkInput {
        id: &link_id,
        book_code: "RSBU",
        document_id: &doc_s,
        external_part_key: "shift-S",
        decision_id: &d1_id,
        decision_digest: &d1_digest,
        posting_intent_key: "POST-S-1",
        body_digest: &link_body,
        entry_id: &shift_s_entry_ulid,
        posting_group_id: &shift_s_group,
        target_period: PERIOD_DEC,
        close_run_id: None,
        origin: "shift_import",
        recon_bridge_code: "BU_NU_EQUAL",
        currency_code: "RUB",
        net_amount_minor: -124_000,
        nu_amount_minor: -124_000,
        pack_sha256: PACK_SHA,
        rule_snapshot_hash: RULE_SHA,
        posted_at_ms: NOW_MS + 200,
    };
    let (_, link_rep) = record_late_doc_posting_link(tx.conn(), &ctx, &link_in)
        .await
        .map_err(|e| format!("link S: {e:?}"))?;
    assert!(!link_rep);
    tx.commit().await?;

    // Duplicate shift S with different key must fail on fin_late_doc_posting_part_uq (409).
    let link_dup_id = ulid("mcl", 203)?;
    let mut dup_in = link_in.clone();
    dup_in.id = &link_dup_id;
    dup_in.posting_intent_key = "POST-S-2";
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let dup_err = record_late_doc_posting_link(tx.conn(), &ctx, &dup_in)
        .await
        .expect_err("duplicate external_part_key must fail");
    assert_eq!(dup_err.status, 409);
    tx.rollback().await?;

    // Before C2, M1 stored OSV still reports 900_000.
    let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
    let m1_stored_osv: String = sqlx::query_scalar(
        "SELECT osv_snapshot_jcs FROM public.fin_month_close_attempt_receipt \
         WHERE org_id = $1 AND close_run_id = $2",
    )
    .bind(org.as_str())
    .bind(m1_id.as_str())
    .fetch_one(rtx.conn())
    .await?;
    assert_eq!(osv_regular_credit(&m1_stored_osv, "90.01.1")?, 900_000);
    rtx.commit().await?;

    // Run C2 -> M2 supersedes M1 with revenue 1_024_000 (+124_000 linked to S), 0 reversals of sales.
    let (fp2, rd2, ep2) = compute_readiness_and_fp(&runtime, &ctx, "p7", "S2").await?;
    let c2 = make_confirmation(
        &ctx,
        "C2",
        "p7",
        Some(m1_id.clone()),
        "v1",
        10_000_000,
        6_000_000,
        rd2,
        fp2,
    );
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let r2 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: c2,
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep2,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S2", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 300,
        },
    )
    .await
    .map_err(|e| format!("M2 failed: {:?}", e.problem))?;
    tx.commit().await?;

    let m2_osv = r2.osv_snapshot_jcs.as_deref().ok_or("missing M2 OSV")?;
    let m2_rev = osv_regular_credit(m2_osv, "90.01.1")?;
    assert_eq!(m2_rev, 1_024_000);
    assert_eq!(m2_rev - 900_000, 124_000);
    assert_eq!(
        r2.linked_late_posting_ids,
        vec![link_id.as_str().to_owned()]
    );

    // Verify exact supersede sets: M1 entries reversed once, original sales untouched.
    let rev_targets: Vec<JournalEntryId> = {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let raw: Vec<String> = sqlx::query_scalar(
            "SELECT reversal_of_id FROM public.fin_journal_entry \
             WHERE org_id = $1 AND reversal_of_id IS NOT NULL ORDER BY id",
        )
        .bind(org.as_str())
        .fetch_all(rtx.conn())
        .await?;
        rtx.commit().await?;
        raw.iter()
            .map(|s| JournalEntryId::parse(s))
            .collect::<Result<_, _>>()?
    };
    verify_supersede_entry_sets(
        &m1_emitted,
        &rev_targets,
        &r2.outcome.receipt().emitted_entry_ids,
        &[orig_sale_id, shift_s_entry],
    )
    .map_err(|e| format!("verify_supersede_entry_sets: {e:?}"))?;

    // Acquiring reconciliation boundary: verify stored recon_bridge_code on the late-doc posting link
    // (full bank/acquiring gateway reconciliation is external to aifina-store-pg and covered by B28/J10).
    let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
    let recon_bridge: String = sqlx::query_scalar(
        "SELECT recon_bridge_code FROM public.fin_late_doc_posting_link \
         WHERE org_id = $1 AND id = $2",
    )
    .bind(org.as_str())
    .bind(link_id.as_str())
    .fetch_one(rtx.conn())
    .await?;
    assert!(!recon_bridge.is_empty());
    rtx.commit().await?;

    // Second-amount replay for Z162 (Org B: base 1_500_000 + late shift S2 255_000 -> M2 1_755_000).
    let org_b = org_id(202);
    let ctx_b = chief_ctx(&org_b, TENANT_B, 2)?;
    let dir_b = ulid("dir", 212)?;
    let art_b = ulid("art", 212)?;
    seed_runnable_org(&admin, &runtime, &org_b, TENANT_B, &ctx_b, &dir_b, &art_b).await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let (sale_b_id, _) = post_revenue_entry(
        tx.conn(),
        &ctx_b,
        "2026-12-20",
        1_500_000,
        &dir_b,
        &art_b,
        "orig-sale-1500k",
        None,
    )
    .await?;
    tx.commit().await?;
    let (fp_b1, rd_b1, ep_b1) = compute_readiness_and_fp(&runtime, &ctx_b, "p7", "S1").await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let rb1 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_b,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_b, "C1-B", "p7", None, "v1", 20_000_000, 12_000_000, rd_b1, fp_b1,
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_b1,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_b.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS,
        },
    )
    .await
    .map_err(|e| format!("M1-B failed: {:?}", e.problem))?;
    tx.commit().await?;
    let m1_b_id = rb1.outcome.receipt().close_run_id.clone();
    let m1_b_emitted = rb1.outcome.receipt().emitted_entry_ids.clone();
    assert_eq!(
        osv_regular_credit(
            rb1.osv_snapshot_jcs.as_deref().ok_or("missing M1-B OSV")?,
            "90.01.1"
        )?,
        1_500_000
    );

    let doc_s2 = ulid("doc", 222)?;
    let d1_b_id = ulid("drf", 222)?;
    let d1_b_body = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"shift": "S2", "amt": -255_000}))?
    );
    let d1_b_digest = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"d": "D1-B", "amt": -255_000}))?
    );
    let (_, ep_b_soft) = read_period_lock(&runtime, &ctx_b).await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let (_, replayed_b) = record_late_doc_date_decision(
        tx.conn(),
        &ctx_b,
        &LateDocDateDecisionInput {
            id: &d1_b_id,
            book_code: "RSBU",
            document_id: &doc_s2,
            external_part_key: "shift-S2",
            economic_date: "2026-12-30",
            received_on: "2027-01-03",
            selected_date: "2026-12-30",
            target_period: PERIOD_DEC,
            intent_key: "D1-SHIFT-S2",
            body_digest: &d1_b_body,
            policy_version: "p7",
            reason: "late shift S2",
            expected_period_epoch: ep_b_soft,
            expected_document_version: "v1",
            currency_code: "RUB",
            amount_minor: -255_000,
            resolution: "admit_original_period",
            reopen_approval_id: None,
            decision_digest: &d1_b_digest,
            decided_at_ms: NOW_MS + 50,
        },
    )
    .await
    .map_err(|e| format!("D1-B failed: {e:?}"))?;
    assert!(!replayed_b);
    let (shift_s2_entry, shift_s2_group) = post_revenue_entry(
        tx.conn(),
        &ctx_b,
        "2026-12-30",
        255_000,
        &dir_b,
        &art_b,
        "late-shift-S2-255k",
        Some("D1-SHIFT-S2"),
    )
    .await?;
    let link_b_id = ulid("mcl", 222)?;
    let link_b_body = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!({"post": "S2", "amt": -255_000}))?
    );
    let (_, link_b_replayed) = record_late_doc_posting_link(
        tx.conn(),
        &ctx_b,
        &LateDocPostingLinkInput {
            id: &link_b_id,
            book_code: "RSBU",
            document_id: &doc_s2,
            external_part_key: "shift-S2",
            decision_id: &d1_b_id,
            decision_digest: &d1_b_digest,
            posting_intent_key: "POST-SHIFT-S2",
            body_digest: &link_b_body,
            entry_id: &PrefixedUlid::parse(shift_s2_entry.as_str())?,
            posting_group_id: &shift_s2_group,
            target_period: PERIOD_DEC,
            close_run_id: None,
            origin: "shift_import",
            recon_bridge_code: "ACQ_SHIFT_RECON",
            currency_code: "RUB",
            net_amount_minor: -255_000,
            nu_amount_minor: -255_000,
            pack_sha256: PACK_SHA,
            rule_snapshot_hash: RULE_SHA,
            posted_at_ms: NOW_MS + 100,
        },
    )
    .await
    .map_err(|e| format!("link B failed: {e:?}"))?;
    assert!(!link_b_replayed);
    tx.commit().await?;

    let (fp_b2, rd_b2, ep_b2) = compute_readiness_and_fp(&runtime, &ctx_b, "p7", "S2").await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let rb2 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_b,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_b,
                "C2-B",
                "p7",
                Some(m1_b_id),
                "v1",
                20_000_000,
                12_000_000,
                rd_b2,
                fp_b2,
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_b2,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_b.org_id.as_str(), "p7", "S2", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 300,
        },
    )
    .await
    .map_err(|e| format!("M2-B failed: {:?}", e.problem))?;
    tx.commit().await?;
    let m2_b_rev = osv_regular_credit(
        rb2.osv_snapshot_jcs.as_deref().ok_or("missing M2-B OSV")?,
        "90.01.1",
    )?;
    assert_eq!(m2_b_rev, 1_755_000);
    assert_eq!(m2_b_rev - 1_500_000, 255_000);
    assert_eq!(
        rb2.linked_late_posting_ids,
        vec![link_b_id.as_str().to_owned()]
    );
    let rev_b_targets: Vec<JournalEntryId> = {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_b)).await?;
        let raw: Vec<String> = sqlx::query_scalar(
            "SELECT reversal_of_id FROM public.fin_journal_entry \
             WHERE org_id = $1 AND reversal_of_id IS NOT NULL ORDER BY id",
        )
        .bind(org_b.as_str())
        .fetch_all(rtx.conn())
        .await?;
        rtx.commit().await?;
        raw.iter()
            .map(|s| JournalEntryId::parse(s))
            .collect::<Result<_, _>>()?
    };
    verify_supersede_entry_sets(
        &m1_b_emitted,
        &rev_b_targets,
        &rb2.outcome.receipt().emitted_entry_ids,
        &[sale_b_id, shift_s2_entry],
    )
    .map_err(|e| format!("verify_supersede_entry_sets B: {e:?}"))?;
    Ok(())
}

#[tokio::test]
async fn z164_abort_before_commit_lost_reply_race_tamper_and_rollback() -> Res {
    let (admin, runtime) = setup_db("j06d_z164", true).await?;
    let org = org_id(301);
    let ctx = chief_ctx(&org, TENANT_A, 1)?;
    let dir_id = ulid("dir", 301)?;
    let art_id = ulid("art", 301)?;
    seed_runnable_org(&admin, &runtime, &org, TENANT_A, &ctx, &dir_id, &art_id).await?;

    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    post_revenue_entry(
        tx.conn(),
        &ctx,
        "2026-12-20",
        900_000,
        &dir_id,
        &art_id,
        "z164-orig",
        None,
    )
    .await?;
    tx.commit().await?;

    let (fp1, rd1, ep1) = compute_readiness_and_fp(&runtime, &ctx, "p7", "S1").await?;
    let c1 = make_confirmation(
        &ctx, "C1", "p7", None, "v1", 10_000_000, 6_000_000, rd1, fp1,
    );
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let r1 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: c1,
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep1,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS,
        },
    )
    .await
    .map_err(|e| format!("M1 failed: {:?}", e.problem))?;
    tx.commit().await?;
    let m1_id = r1.outcome.receipt().close_run_id.clone();

    // Post late shift S (124_000) so C2 will supersede M1.
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    post_revenue_entry(
        tx.conn(),
        &ctx,
        "2026-12-30",
        124_000,
        &dir_id,
        &art_id,
        "z164-shift-s",
        Some("D1 approved shift S"),
    )
    .await?;
    tx.commit().await?;

    let (fp2, rd2, ep2) = compute_readiness_and_fp(&runtime, &ctx, "p7", "S2").await?;
    let c2_abort = make_confirmation(
        &ctx,
        "C2-ABORT",
        "p7",
        Some(m1_id.clone()),
        "v1",
        10_000_000,
        6_000_000,
        rd2.clone(),
        fp2.clone(),
    );

    // 1. Abort C2 AFTER marking predecessor M1 as SUPERSEDED and BEFORE commit.
    let t_abort = Instant::now();
    {
        let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
        let r_uncommitted = execute_confirmed_month_close_pg(
            tx.conn(),
            &ctx,
            PgConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation: c2_abort,
                current_policy_version: "p7",
                permissions: chief_full_perms(),
                expected_period_epoch: ep2,
                confirmed_import_boundary: None,
                readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S2", Vec::new()),
                budget_binding: None,
                license_admission_epoch: Some(1),
                permission_epoch: 1,
                now_ms: NOW_MS + 100,
            },
        )
        .await
        .map_err(|e| format!("uncommitted C2 failed: {:?}", e.problem))?;
        assert!(!r_uncommitted.reversed_entry_ids.is_empty());
        let m1_in_tx: String = sqlx::query_scalar(
            "SELECT status FROM public.fin_month_close_run WHERE org_id = $1 AND id = $2",
        )
        .bind(org.as_str())
        .bind(m1_id.as_str())
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(m1_in_tx, "SUPERSEDED");
        tx.rollback().await?;
    }
    let abort_recovery_secs = t_abort.elapsed().as_secs_f64();
    eprintln!("Z164_ABORT_BEFORE_COMMIT_SECS={abort_recovery_secs:.6}");

    // Verify committed DB still has M1=SUCCEEDED and 0 partial reversals.
    {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let m1_status: String = sqlx::query_scalar(
            "SELECT status FROM public.fin_month_close_run WHERE org_id = $1 AND id = $2",
        )
        .bind(org.as_str())
        .bind(m1_id.as_str())
        .fetch_one(rtx.conn())
        .await?;
        let rev_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM public.fin_journal_entry \
             WHERE org_id = $1 AND reversal_of_id IS NOT NULL",
        )
        .bind(org.as_str())
        .fetch_one(rtx.conn())
        .await?;
        let run_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_month_close_run WHERE org_id = $1")
                .bind(org.as_str())
                .fetch_one(rtx.conn())
                .await?;
        rtx.commit().await?;
        assert_eq!(m1_status, "SUCCEEDED");
        assert_eq!(rev_count, 0);
        assert_eq!(run_count, 1);
    }

    // 2. True concurrent race: two contenders try to supersede M1 simultaneously under lock.
    let c2_a = make_confirmation(
        &ctx,
        "C2-RACE-A",
        "p7",
        Some(m1_id.clone()),
        "v1",
        10_000_000,
        6_000_000,
        rd2.clone(),
        fp2.clone(),
    );
    let c2_b = make_confirmation(
        &ctx,
        "C2-RACE-B",
        "p7",
        Some(m1_id.clone()),
        "v1",
        10_000_000,
        6_000_000,
        rd2.clone(),
        fp2.clone(),
    );
    let pool_a = runtime.clone();
    let pool_b = runtime.clone();
    let ctx_a = ctx.clone();
    let ctx_b = ctx.clone();
    let conf_a = c2_a.clone();
    let conf_b = c2_b.clone();
    let (res_a, res_b) = tokio::join!(
        async {
            let mut tx = begin_write_tx(&pool_a, &prologue(&ctx_a)).await.ok()?;
            let r = execute_confirmed_month_close_pg(
                tx.conn(),
                &ctx_a,
                PgConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: conf_a,
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: ep2,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(ctx_a.org_id.as_str(), "p7", "S2", Vec::new()),
                    budget_binding: None,
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 200,
                },
            )
            .await;
            if r.is_ok() {
                tx.commit().await.ok()?;
            } else {
                let _ = tx.rollback().await;
            }
            Some(r)
        },
        async {
            let mut tx = begin_write_tx(&pool_b, &prologue(&ctx_b)).await.ok()?;
            let r = execute_confirmed_month_close_pg(
                tx.conn(),
                &ctx_b,
                PgConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: conf_b,
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: ep2,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(ctx_b.org_id.as_str(), "p7", "S2", Vec::new()),
                    budget_binding: None,
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 201,
                },
            )
            .await;
            if r.is_ok() {
                tx.commit().await.ok()?;
            } else {
                let _ = tx.rollback().await;
            }
            Some(r)
        }
    );
    let ra = res_a.ok_or("task A tx failed")?;
    let rb = res_b.ok_or("task B tx failed")?;
    let (win_conf, win_res, lose_err) = match (ra, rb) {
        (Ok(w), Err(l)) => (c2_a, w, l),
        (Err(l), Ok(w)) => (c2_b, w, l),
        (Ok(_), Ok(_)) => return Err("both concurrent contenders succeeded!".into()),
        (Err(e1), Err(e2)) => return Err(format!("both failed: {e1:?} / {e2:?}").into()),
    };
    assert_eq!(lose_err.problem.status, 409);
    let m2_id = win_res.outcome.receipt().close_run_id.clone();

    // 3. Lost response retry of winning C2 key -> ReplayedStored.
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let replay = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: win_conf.clone(),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep2,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S2", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 300,
        },
    )
    .await
    .map_err(|e| format!("winning C2 replay failed: {:?}", e.problem))?;
    tx.commit().await?;
    assert!(matches!(
        replay.outcome,
        CloseAdmissionOutcome::ReplayedStored { .. }
    ));
    assert_eq!(replay.outcome.receipt().close_run_id, m2_id);

    // 4. Tampered body under winning C2 key -> 409 payload_mismatch.
    let mut tampered = win_conf.clone();
    tampered.audit_reason = Some("tampered body".to_owned());
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let tamper_err = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: tampered,
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep2,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S2", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 310,
        },
    )
    .await
    .expect_err("tampered body must fail");
    assert_eq!(tamper_err.problem.status, 409);
    tx.rollback().await?;

    // 5. Verify exact 1 active M2, M1=SUPERSEDED, and exact 1 reversal per replaced M1 entry.
    {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let active_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM public.fin_month_close_run \
             WHERE org_id = $1 AND status = 'SUCCEEDED'",
        )
        .bind(org.as_str())
        .fetch_one(rtx.conn())
        .await?;
        let max_revs_per_orig: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(cnt), 0) FROM ( \
                 SELECT COUNT(*) AS cnt FROM public.fin_journal_entry \
                 WHERE org_id = $1 AND reversal_of_id IS NOT NULL GROUP BY reversal_of_id \
             ) t",
        )
        .bind(org.as_str())
        .fetch_one(rtx.conn())
        .await?;
        assert_eq!(active_cnt, 1);
        assert_eq!(max_revs_per_orig, 1);

        // Old client read compatibility: both v2 reader AND legacy readers
        // (fin_month_close_history_view + MonthCloseQuery::Runs) read M1 (SUPERSEDED) and M2 (SUCCEEDED).
        let r_m1 = load_receipt_v2_by_run_id(rtx.conn(), &ctx, &m1_id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing M1 receipt")?;
        let r_m2 = load_receipt_v2_by_run_id(rtx.conn(), &ctx, &m2_id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing M2 receipt")?;
        assert_eq!(r_m1.status, CloseRunStatus::Superseded);
        assert_eq!(r_m2.status, CloseRunStatus::Succeeded);

        let h_m1 = load_history_by_run_id(rtx.conn(), &ctx, &m1_id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing M1 history view row")?;
        let h_m2 = load_history_by_run_id(rtx.conn(), &ctx, &m2_id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing M2 history view row")?;
        assert_eq!(h_m1.status, "SUPERSEDED");
        assert_eq!(h_m2.status, "SUCCEEDED");
        let legacy_runs = month_close::query(
            rtx.conn(),
            &ctx,
            MonthCloseQuery::Runs {
                book_code: BookScope::Rsbu,
                posting_period: PERIOD_DEC.to_owned(),
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        let runs_arr = legacy_runs["runs"].as_array().ok_or("runs array missing")?;
        assert_eq!(runs_arr.len(), 2);
        assert_eq!(runs_arr[0]["id"].as_str(), Some(m1_id.as_str()));
        assert_eq!(runs_arr[0]["status"].as_str(), Some("SUPERSEDED"));
        assert_eq!(runs_arr[1]["id"].as_str(), Some(m2_id.as_str()));
        assert_eq!(runs_arr[1]["status"].as_str(), Some("SUCCEEDED"));
        rtx.commit().await?;
    }

    // 6. Rollback check (Проверка возврата): CloseIntakeGate::Closed blocks new writes while reads stay open.
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let gate_err = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Closed {
                reason: "rollback inspection window".to_owned(),
            },
            confirmation: make_confirmation(
                &ctx,
                "C3-BLOCKED",
                "p7",
                Some(m2_id.clone()),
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
            readiness_input: readiness_input(ctx.org_id.as_str(), "p7", "S2", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 400,
        },
    )
    .await
    .expect_err("closed intake gate must reject writes");
    assert_eq!(gate_err.problem.status, 503);
    tx.rollback().await?;

    // 7. Second-amount replay for Z164 (Org B: 1_800_000 + 310_000 -> abort before commit, then M2 2_110_000).
    let org_b = org_id(302);
    let ctx_b = chief_ctx(&org_b, TENANT_B, 2)?;
    let dir_b = ulid("dir", 312)?;
    let art_b = ulid("art", 312)?;
    seed_runnable_org(&admin, &runtime, &org_b, TENANT_B, &ctx_b, &dir_b, &art_b).await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let _ = post_revenue_entry(
        tx.conn(),
        &ctx_b,
        "2026-12-20",
        1_800_000,
        &dir_b,
        &art_b,
        "z164-b-sale",
        None,
    )
    .await?;
    tx.commit().await?;
    let (fp_b1, rd_b1, ep_b1) = compute_readiness_and_fp(&runtime, &ctx_b, "p7", "S1").await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let rb1 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_b,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_b, "C1-B", "p7", None, "v1", 18_000_000, 11_000_000, rd_b1, fp_b1,
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_b1,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_b.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS,
        },
    )
    .await
    .map_err(|e| format!("Z164-B M1 failed: {:?}", e.problem))?;
    tx.commit().await?;
    let m1_b_id = rb1.outcome.receipt().close_run_id.clone();

    let (_, _ep_b_soft) = read_period_lock(&runtime, &ctx_b).await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let _ = post_revenue_entry(
        tx.conn(),
        &ctx_b,
        "2026-12-30",
        310_000,
        &dir_b,
        &art_b,
        "z164-b-late",
        Some("D1-B"),
    )
    .await?;
    tx.commit().await?;
    let (fp_b2, rd_b2, ep_b2) = compute_readiness_and_fp(&runtime, &ctx_b, "p7", "S2").await?;
    let c2_b = make_confirmation(
        &ctx_b,
        "C2-B",
        "p7",
        Some(m1_b_id.clone()),
        "v1",
        18_000_000,
        11_000_000,
        rd_b2,
        fp_b2,
    );
    // Abort C2-B before commit -> M1-B stays SUCCEEDED.
    let mut tx_abort = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let _ = execute_confirmed_month_close_pg(
        tx_abort.conn(),
        &ctx_b,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: c2_b.clone(),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_b2,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_b.org_id.as_str(), "p7", "S2", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 100,
        },
    )
    .await
    .map_err(|e| format!("Z164-B abort run failed: {:?}", e.problem))?;
    tx_abort.rollback().await?;
    // Commit C2-B -> M2-B 2_110_000.
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_b)).await?;
    let rb2 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_b,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: c2_b,
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_b2,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_b.org_id.as_str(), "p7", "S2", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 200,
        },
    )
    .await
    .map_err(|e| format!("Z164-B M2 failed: {:?}", e.problem))?;
    tx.commit().await?;
    assert_eq!(
        osv_regular_credit(
            rb2.osv_snapshot_jcs.as_deref().ok_or("missing M2-B OSV")?,
            "90.01.1"
        )?,
        2_110_000
    );
    Ok(())
}

#[tokio::test]
async fn z167_legacy_v1_upgrade_readiness_drift_and_incompatible_write() -> Res {
    let (admin, runtime) = setup_db("j06d_z167", false).await?;
    let org_legacy = org_id(401);
    let org_v2 = org_id(402);
    let ctx_leg = chief_ctx(&org_legacy, TENANT_A, 1)?;
    let ctx_v2 = chief_ctx(&org_v2, TENANT_B, 2)?;
    let dir_l = ulid("dir", 401)?;
    let art_l = ulid("art", 401)?;
    let dir_2 = ulid("dir", 402)?;
    let art_2 = ulid("art", 402)?;
    seed_runnable_org(
        &admin,
        &runtime,
        &org_legacy,
        TENANT_A,
        &ctx_leg,
        &dir_l,
        &art_l,
    )
    .await?;
    seed_runnable_org(&admin, &runtime, &org_v2, TENANT_B, &ctx_v2, &dir_2, &art_2).await?;

    // Insert pre-upgrade legacy v1 SUCCEEDED run on org_legacy before applying 0019.
    let legacy_run_id = ulid("mcr", 401)?;
    let (fp_leg, ep_leg) = {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_leg)).await?;
        let fp = compute_close_financial_fingerprint_pg(
            rtx.conn(),
            &ctx_leg,
            BookScope::Rsbu,
            PERIOD_DEC,
            false,
            Some(1),
            NOW_MS,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        rtx.commit().await?;
        (fp, 1_i64)
    };
    {
        let mut tx = admin.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO public.fin_month_close_run \
             (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
              input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
              pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
             VALUES ($1,$2,'RSBU',$3,FALSE,1,$4,NULL,'{}','[]',0,0,'SUCCEEDED',1000,1100)",
        )
        .bind(legacy_run_id.as_str())
        .bind(org_legacy.as_str())
        .bind(PERIOD_DEC)
        .bind(&fp_leg)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }

    // Apply 0019 forward migration and verify legacy origin is LEGACY_V1_UNKNOWN.
    apply_month_close_history_migration(&admin).await?;
    {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_leg)).await?;
        let leg_rec = load_receipt_v2_by_run_id(rtx.conn(), &ctx_leg, &legacy_run_id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing legacy receipt")?;
        assert!(!leg_rec.origin_confirmed);
        assert!(leg_rec.refresh_required);
        assert_eq!(leg_rec.schema_version, LEGACY_CLOSE_SCHEMA_V1);
        assert!(leg_rec.budget.is_none());
        rtx.commit().await?;
    }

    // Per accepted J05A-01/J05C-01: a fresh confirmed v2 close supersedes a LEGACY_V1_UNKNOWN
    // active run (never NoopCurrent / fast-return), preserving the legacy row as SUPERSEDED.
    let (_, rd_leg, _) = compute_readiness_and_fp(&runtime, &ctx_leg, "p7", "S1").await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_leg)).await?;
    let leg_sup = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_leg,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_leg,
                "C-LEG",
                "p7",
                Some(legacy_run_id.clone()),
                "v1",
                10_000_000,
                6_000_000,
                rd_leg,
                fp_leg,
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_leg,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_leg.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 100,
        },
    )
    .await
    .map_err(|e| {
        format!(
            "fresh v2 supersede of legacy v1 must succeed: {:?}",
            e.problem
        )
    })?;
    assert!(matches!(
        leg_sup.outcome,
        CloseAdmissionOutcome::Executed { .. }
    ));
    assert_eq!(
        leg_sup.outcome.receipt().superseded_run_id.as_ref(),
        Some(&legacy_run_id)
    );
    assert!(leg_sup.outcome.receipt().origin_confirmed);
    tx.commit().await?;

    {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_leg)).await?;
        let old_leg = load_receipt_v2_by_run_id(rtx.conn(), &ctx_leg, &legacy_run_id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("legacy run must remain readable after supersede")?;
        assert_eq!(old_leg.status, CloseRunStatus::Superseded);
        assert!(!old_leg.origin_confirmed);
        rtx.commit().await?;
    }

    // Part 2: On confirmed v2 org, change ONLY readiness (same financial fingerprint) -> stops BEFORE fast-return!
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_v2)).await?;
    post_revenue_entry(
        tx.conn(),
        &ctx_v2,
        "2026-12-20",
        900_000,
        &dir_2,
        &art_2,
        "z167-v2-sale",
        None,
    )
    .await?;
    tx.commit().await?;
    let (fp_v2, rd_v2, ep_v2) = compute_readiness_and_fp(&runtime, &ctx_v2, "p7", "S1").await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_v2)).await?;
    let r_v2 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_v2,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_v2,
                "C1-V2",
                "p7",
                None,
                "v1",
                10_000_000,
                6_000_000,
                rd_v2.clone(),
                fp_v2.clone(),
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_v2,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_v2.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 200,
        },
    )
    .await
    .map_err(|e| format!("C1-V2 failed: {:?}", e.problem))?;
    tx.commit().await?;
    let m1_v2 = r_v2.outcome.receipt().close_run_id.clone();

    let (_st, ep_v2_after) = read_period_lock(&runtime, &ctx_v2).await?;
    let new_blocker = ReadinessException {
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
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_v2)).await?;
    let drift_err = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_v2,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_v2,
                "C1-V2-DRIFT",
                "p7",
                Some(m1_v2.clone()),
                "v1",
                10_000_000,
                6_000_000,
                rd_v2.clone(),
                fp_v2.clone(),
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_v2_after,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(
                ctx_v2.org_id.as_str(),
                "p7",
                "S1",
                vec![new_blocker.clone()],
            ),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 300,
        },
    )
    .await
    .expect_err("readiness-only change must stop stale action before fingerprint fast-return");
    assert!(matches!(drift_err.problem.status, 409 | 422));
    tx.rollback().await?;

    // Fresh readiness digest WITH the new blocker and EQUAL financial_fingerprint must ALSO be
    // rejected (readiness_blocked) before any fingerprint fast-return / NoopCurrent (J06D-04).
    let fresh_blocked_digest = {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_v2)).await?;
        let agg = compute_close_readiness_pg(
            rtx.conn(),
            &ctx_v2,
            readiness_input(
                ctx_v2.org_id.as_str(),
                "p7",
                "S1",
                vec![new_blocker.clone()],
            ),
            Some(1),
            NOW_MS + 305,
        )
        .await
        .map_err(|e| format!("compute blocked readiness: {e:?}"))?;
        rtx.commit().await?;
        assert!(!agg.readiness.exceptions.is_empty());
        agg.readiness.snapshot_digest
    };
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_v2)).await?;
    let fresh_block_err = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_v2,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_v2,
                "C1-V2-DRIFT-FRESH",
                "p7",
                Some(m1_v2.clone()),
                "v1",
                10_000_000,
                6_000_000,
                fresh_blocked_digest,
                fp_v2.clone(),
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_v2_after,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(
                ctx_v2.org_id.as_str(),
                "p7",
                "S1",
                vec![new_blocker.clone()],
            ),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 310,
        },
    )
    .await
    .expect_err("fresh blocked readiness with equal financial_fingerprint must not NoopCurrent");
    assert_eq!(fresh_block_err.problem.status, 409);
    assert!(
        fresh_block_err.problem.code.contains("readiness_blocked")
            || fresh_block_err.problem.detail.contains("blocking"),
        "unexpected error: {:?}",
        fresh_block_err.problem
    );
    tx.rollback().await?;

    // Incompatible write version ("1") rejected while historical receipt stays readable.
    let mut bad_ver = make_confirmation(
        &ctx_v2,
        "C1-V1-OLD",
        "p7",
        Some(m1_v2.clone()),
        "v1",
        10_000_000,
        6_000_000,
        rd_v2,
        fp_v2,
    );
    bad_ver.schema_version = LEGACY_CLOSE_SCHEMA_V1.to_owned();
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_v2)).await?;
    let ver_err = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_v2,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: bad_ver,
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_v2_after,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_v2.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 350,
        },
    )
    .await
    .expect_err("incompatible schema_version=1 write must be rejected");
    assert!(matches!(ver_err.problem.status, 409 | 422 | 426));
    tx.rollback().await?;

    let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_v2)).await?;
    let stored = load_receipt_v2_by_intent_key(rtx.conn(), &ctx_v2, "C1-V2")
        .await
        .map_err(|e| format!("{e:?}"))?
        .ok_or("historical C1-V2 receipt must stay readable")?;
    assert_eq!(stored.close_run_id, m1_v2);
    rtx.commit().await?;

    // Second-amount replay for Z167 (Org C: revenue 1_200_000, plan 15_000_000 / actual 9_000_000).
    let org_c = org_id(403);
    let ctx_c = chief_ctx(&org_c, TENANT_A, 3)?;
    let dir_c = ulid("dir", 403)?;
    let art_c = ulid("art", 403)?;
    seed_runnable_org(&admin, &runtime, &org_c, TENANT_A, &ctx_c, &dir_c, &art_c).await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_c)).await?;
    let _ = post_revenue_entry(
        tx.conn(),
        &ctx_c,
        "2026-12-20",
        1_200_000,
        &dir_c,
        &art_c,
        "z167-c-sale",
        None,
    )
    .await?;
    tx.commit().await?;
    let (fp_c, rd_c, ep_c) = compute_readiness_and_fp(&runtime, &ctx_c, "p7", "S1").await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_c)).await?;
    let rc1 = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_c,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_c,
                "C1-V2-C",
                "p7",
                None,
                "v1",
                15_000_000,
                9_000_000,
                rd_c,
                fp_c.clone(),
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_c,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_c.org_id.as_str(), "p7", "S1", Vec::new()),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 400,
        },
    )
    .await
    .map_err(|e| format!("C1-V2-C failed: {:?}", e.problem))?;
    tx.commit().await?;
    let m1_c = rc1.outcome.receipt().close_run_id.clone();
    assert_eq!(rc1.outcome.receipt().budget_variance, Some(rub(-6_000_000)));
    let (_st, ep_c_after) = read_period_lock(&runtime, &ctx_c).await?;
    let fresh_c_blocked = {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx_c)).await?;
        let agg = compute_close_readiness_pg(
            rtx.conn(),
            &ctx_c,
            readiness_input(ctx_c.org_id.as_str(), "p7", "S1", vec![new_blocker.clone()]),
            Some(1),
            NOW_MS + 410,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        rtx.commit().await?;
        agg.readiness.snapshot_digest
    };
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_c)).await?;
    let err_c = execute_confirmed_month_close_pg(
        tx.conn(),
        &ctx_c,
        PgConfirmedCloseRequest {
            intake_gate: CloseIntakeGate::Open,
            confirmation: make_confirmation(
                &ctx_c,
                "C1-V2-C-BLOCK",
                "p7",
                Some(m1_c),
                "v1",
                15_000_000,
                9_000_000,
                fresh_c_blocked,
                fp_c,
            ),
            current_policy_version: "p7",
            permissions: chief_full_perms(),
            expected_period_epoch: ep_c_after,
            confirmed_import_boundary: None,
            readiness_input: readiness_input(ctx_c.org_id.as_str(), "p7", "S1", vec![new_blocker]),
            budget_binding: None,
            license_admission_epoch: Some(1),
            permission_epoch: 1,
            now_ms: NOW_MS + 420,
        },
    )
    .await
    .expect_err("second-amount fresh blocked readiness must stop before fast-return");
    assert_eq!(err_c.problem.status, 409);
    tx.rollback().await?;
    Ok(())
}

/// Live PG19 test for `J06D-01` (period-row + FinBridge lock serialization against concurrent
/// `transition_book_period` / late posting) and `J06D-03` (`month_close::dispatch` v2 wiring,
/// `schemaVersion: "1"` 422 refusal, and `load_receipt_v2_*` 403 on restricted/revoked scope).
#[tokio::test]
async fn lock_serialization_dispatch_v2_and_receipt_scope_pg() -> Res {
    let (admin, runtime) = setup_db("j06d_wiring_locks", true).await?;
    let org = org_id(501);
    let ctx = chief_ctx(&org, TENANT_A, 1)?;
    let dir_id = ulid("dir", 501)?;
    let art_id = ulid("art", 501)?;
    seed_runnable_org(&admin, &runtime, &org, TENANT_A, &ctx, &dir_id, &art_id).await?;

    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let _ = post_revenue_entry(
        tx.conn(),
        &ctx,
        "2026-12-20",
        800_000,
        &dir_id,
        &art_id,
        "j06d-w-sale",
        None,
    )
    .await?;
    tx.commit().await?;

    // 1. J06D-03: incompatible schemaVersion "1" through month_close::dispatch -> 422.
    let (fp1, rd1, _ep1) = compute_readiness_and_fp(&runtime, &ctx, "p7", "S1").await?;
    let mut bad_v1 = make_confirmation(
        &ctx,
        "DISP-V1",
        "p7",
        None,
        "v1",
        10_000_000,
        6_000_000,
        rd1.clone(),
        fp1.clone(),
    );
    bad_v1.schema_version = LEGACY_CLOSE_SCHEMA_V1.to_owned();
    let bad_v1_val = serde_json::to_value(&bad_v1)?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let err_v1 = month_close::dispatch(
        tx.conn(),
        &ctx,
        "ledger.month_close.run",
        &bad_v1_val,
        "DISP-V1",
        NOW_MS,
        Some(1),
    )
    .await
    .expect_err("dispatch must reject schemaVersion=1 with 422");
    assert_eq!(err_v1.status, 422);
    tx.rollback().await?;

    // 2. J06D-03: v2 confirmation through real month_close::dispatch persists receipt + source snaps.
    let v2_conf = make_confirmation(
        &ctx,
        "DISP-V2-C1",
        "p7",
        None,
        "v1",
        10_000_000,
        6_000_000,
        rd1,
        fp1,
    );
    let v2_val = serde_json::to_value(&v2_conf)?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let disp_jcs = month_close::dispatch(
        tx.conn(),
        &ctx,
        "ledger.month_close.run",
        &v2_val,
        "DISP-V2-C1",
        NOW_MS + 10,
        Some(1),
    )
    .await
    .map_err(|e| format!("dispatch v2 failed: {e:?}"))?
    .ok_or("dispatch returned None")?;
    tx.commit().await?;
    let disp_receipt: Value = serde_json::from_str(&disp_jcs)?;
    let m1_id = PrefixedUlid::parse(
        disp_receipt["closeRunId"]
            .as_str()
            .ok_or("missing closeRunId")?,
    )?;

    {
        let mut rtx = begin_read_tx(&runtime, &prologue(&ctx)).await?;
        let rec_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM public.fin_month_close_attempt_receipt \
             WHERE org_id = $1 AND close_run_id = $2",
        )
        .bind(org.as_str())
        .bind(m1_id.as_str())
        .fetch_one(rtx.conn())
        .await?;
        let snap_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM public.fin_month_close_source_snap \
             WHERE org_id = $1 AND close_run_id = $2",
        )
        .bind(org.as_str())
        .bind(m1_id.as_str())
        .fetch_one(rtx.conn())
        .await?;
        assert_eq!(rec_cnt, 1);
        assert!(snap_cnt >= 2);
        rtx.commit().await?;
    }

    // 3. J06D-03: load_receipt_v2_by_run_id and load_receipt_v2_by_intent_key enforce 403 on restricted/revoked scope.
    for mut bad_ctx in [
        {
            let mut c = ctx.clone();
            c.read_sensitive = false;
            c
        },
        {
            let mut c = ctx.clone();
            c.visible_direction_ids = dir_id.as_str().to_owned();
            c
        },
        {
            let mut c = ctx.clone();
            c.active_role_id = "revoked".to_owned();
            c
        },
    ] {
        bad_ctx.correlation_id = CommandReceiptId::generate();
        let mut rtx = begin_read_tx(&runtime, &prologue(&bad_ctx)).await?;
        let e1 = load_receipt_v2_by_run_id(rtx.conn(), &bad_ctx, &m1_id)
            .await
            .expect_err("restricted caller must get 403 by run_id");
        assert_eq!(e1.status, 403);
        let e2 = load_receipt_v2_by_intent_key(rtx.conn(), &bad_ctx, "DISP-V2-C1")
            .await
            .expect_err("restricted caller must get 403 by intent_key");
        assert_eq!(e2.status, 403);
        rtx.commit().await?;
    }

    // 4. J06D-01: Concurrent execute_confirmed_month_close_pg vs transition_book_period (hard_close)
    //    must serialize on {org}:period:RSBU:2026-12 + fin_period_lock row lock.
    let (_st, _ep_soft) = read_period_lock(&runtime, &ctx).await?;
    let mut tx_post = begin_write_tx(&runtime, &prologue(&ctx)).await?;
    let _ = post_revenue_entry(
        tx_post.conn(),
        &ctx,
        "2026-12-30",
        150_000,
        &dir_id,
        &art_id,
        "j06d-w-late",
        Some("D1-W"),
    )
    .await?;
    tx_post.commit().await?;

    let (fp2, rd2, ep2) = compute_readiness_and_fp(&runtime, &ctx, "p7", "S2").await?;
    let c2 = make_confirmation(
        &ctx,
        "DISP-V2-C2",
        "p7",
        Some(m1_id.clone()),
        "v1",
        10_000_000,
        6_000_000,
        rd2,
        fp2.clone(),
    );

    let rt_a = runtime.clone();
    let rt_b = runtime.clone();
    let ctx_a = ctx.clone();
    let ctx_b = ctx.clone();
    let (res_close, res_hard) = tokio::join!(
        async move {
            let mut tx = begin_write_tx(&rt_a, &prologue(&ctx_a)).await?;
            let r = execute_confirmed_month_close_pg(
                tx.conn(),
                &ctx_a,
                PgConfirmedCloseRequest {
                    intake_gate: CloseIntakeGate::Open,
                    confirmation: c2,
                    current_policy_version: "p7",
                    permissions: chief_full_perms(),
                    expected_period_epoch: ep2,
                    confirmed_import_boundary: None,
                    readiness_input: readiness_input(ctx_a.org_id.as_str(), "p7", "S2", Vec::new()),
                    budget_binding: None,
                    license_admission_epoch: Some(1),
                    permission_epoch: 1,
                    now_ms: NOW_MS + 100,
                },
            )
            .await;
            match r {
                Ok(v) => {
                    tx.commit().await?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(Ok(v))
                }
                Err(e) => {
                    tx.rollback().await?;
                    Ok(Err(e.problem.status))
                }
            }
        },
        async move {
            let mut tx = begin_write_tx(&rt_b, &prologue(&ctx_b)).await?;
            let r = sqlx::query("SELECT axioma.transition_book_period($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind("ledger.period.hard_close")
                .bind("RSBU")
                .bind(PERIOD_DEC)
                .bind(ep2)
                .bind("concurrent hard close serialization test")
                .bind(Option::<String>::None)
                .bind(Option::<String>::None)
                .bind(Option::<String>::None)
                .bind(NOW_MS + 101)
                .execute(tx.conn())
                .await;
            match r {
                Ok(_) => {
                    tx.commit().await?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(true)
                }
                Err(_) => {
                    tx.rollback().await?;
                    Ok(false)
                }
            }
        }
    );
    let close_out = res_close?;
    let hard_won = res_hard?;
    // Either close succeeded (with exact 950_000 OSV consistent with fp2) and hard_close then succeeded
    // or failed epoch; OR hard_close succeeded first and close cleanly failed with 409 (period closed/epoch).
    match close_out {
        Ok(r2) => {
            let osv = r2.osv_snapshot_jcs.as_deref().ok_or("missing M2 OSV")?;
            assert_eq!(osv_regular_credit(osv, "90.01.1")?, 950_000);
            assert_eq!(r2.outcome.receipt().financial_fingerprint, fp2);
        }
        Err(status) => {
            assert!(
                hard_won,
                "if close failed, hard_close must have won the period lock"
            );
            assert_eq!(status, 409);
        }
    }
    Ok(())
}
