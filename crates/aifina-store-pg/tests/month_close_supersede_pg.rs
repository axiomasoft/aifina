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
                    as_of_epoch_ms: Some(DEC_AS_OF_MS),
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

        // Old client read compatibility: both M1 (SUPERSEDED) and M2 (SUCCEEDED) remain readable.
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

    // Attempting execute_confirmed against legacy active run must fail closed (409 legacy_origin_unknown).
    let (_, rd_leg, _) = compute_readiness_and_fp(&runtime, &ctx_leg, "p7", "S1").await?;
    let mut tx = begin_write_tx(&runtime, &prologue(&ctx_leg)).await?;
    let leg_err = execute_confirmed_month_close_pg(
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
    .expect_err("legacy v1 active run must reject fast-return/overwrite");
    assert_eq!(leg_err.problem.status, 409);
    tx.rollback().await?;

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
            readiness_input: readiness_input(ctx_v2.org_id.as_str(), "p7", "S1", vec![new_blocker]),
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
    Ok(())
}
