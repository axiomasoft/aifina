//! PostgreSQL 19 transaction-bound month-close repository, migration, and query dispatch.

mod assets_repo;
pub mod confirmed;
pub mod history;
mod ledger_facts;
mod period_bridge;
mod policy_loader;
mod reads;
mod repo;
pub mod run_snapshot;
mod snapshots;

pub use confirmed::{
    BudgetVerificationBinding, LateDocDateDecisionInput, PgConfirmedCloseRequest,
    PgConfirmedCloseResult, VerifiedBudgetRevision, compute_close_financial_fingerprint_pg,
    compute_close_readiness_pg, execute_confirmed_month_close_pg, load_receipt_v2_by_intent_key,
    load_receipt_v2_by_run_id, record_late_doc_date_decision,
};
pub use history::{
    LateDocPostingLinkInput, apply_month_close_history_migration, record_late_doc_posting_link,
};
pub use reads::query;
pub use run_snapshot::{
    RunDetailAccess, RunSnapshotDetail, RunSnapshotFilter, RunSourceSnapshotView,
    load_run_snapshot_by_id, load_run_snapshot_by_intent_key, query_runs_by_scope,
    require_confirmed_run_snapshot_by_id,
};

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ledger::adapters::month_close;
use aifina_ports::ports::payroll::{PayrollCommandHandler, uses_controlled_egress};
use aifina_schema_gen::{DualDbDdlCompiler, month_close_tables, payroll_tables};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{AssertSqlSafe, PgPool};

use crate::PgStoreError;
use crate::adapters::settlement::PgSettlementRepository;

pub(super) fn db_err(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    let (code, status) = if detail.contains("ERR_MONTH_CLOSE_FINALIZE_GUARD")
        || detail.contains("ERR_MONTH_CLOSE_PRECHECK_INCOMPLETE")
        || detail.contains("ERR_MONTH_CLOSE_STAGES_INCOMPLETE")
        || detail.contains("ERR_MONTH_CLOSE_VAT170_MISSING")
        || detail.contains("ERR_MONTH_CLOSE_REFORMATION_MISSING")
        || detail.contains("ERR_MONTH_CLOSE_PERIOD_NOT_SOFT_CLOSED")
        || detail.contains("ERR_MONTH_CLOSE_PNL_UNCLOSED")
        || detail.contains("ERR_MONTH_CLOSE_REFORMATION_UNCLOSED")
        || detail.contains("ERR_PBU18_RECONCILIATION_MISMATCH")
        || detail.contains("ERR_PBU18_AGGREGATE_MISMATCH")
    {
        ("aifina.ledger.pbu18_reconciliation_mismatch", 422)
    } else if detail.contains("ERR_MONTH_CLOSE_INVALID_TRANSITION")
        || detail.contains("ERR_MONTH_CLOSE_MUST_START_RUNNING")
        || detail.contains("ERR_MONTH_CLOSE_STAGE_GUARD")
        || detail.contains("ERR_MONTH_CLOSE_INVALID_STAGE")
        || detail.contains("ERR_MONTH_CLOSE_IMMUTABLE")
        || detail.contains("ERR_MONTH_CLOSE_RUN_IMMUTABLE")
        || detail.contains("ERR_CLOSE_RUN_NOT_RUNNING")
        || detail.contains("ERR_CLOSE_PREDECESSOR_SELF")
        || detail.contains("ERR_CLOSE_PREDECESSOR_MISMATCH")
        || detail.contains("ERR_CLOSE_PREDECESSOR_INVALID_STATUS")
        || detail.contains("ERR_CLOSE_RECEIPT_RUN_MISMATCH")
        || detail.contains("ERR_CLOSE_RUN_SCOPE_MISMATCH")
        || detail.contains("ERR_LATE_POSTING_REUSES_D1_KEY")
        || detail.contains("ERR_LATE_DECISION_DIGEST_MISMATCH")
        || detail.contains("ERR_LATE_DECISION_NOT_POSTABLE")
        || detail.contains("ERR_LATE_PERIOD_MISMATCH")
        || detail.contains("ERR_LATE_AMOUNT_MISMATCH")
        || detail.contains("fin_month_close_active_succeeded_uq")
        || detail.contains("fin_month_close_attempt_key_uq")
        || detail.contains("fin_month_close_attempt_run_uq")
        || detail.contains("fin_late_doc_decision_intent_uq")
        || detail.contains("fin_late_doc_posting_intent_uq")
        || detail.contains("fin_late_doc_posting_part_uq")
    {
        ("aifina.ledger.invalid_period_transition", 409)
    } else if detail.contains("ERR_PERIOD_CLOSED") || detail.contains("ERR_TAX_PERIOD_CLOSED") {
        ("aifina.ledger.period_closed", 409)
    } else if detail.contains("ERR_SEALED_BFO_IMMUTABLE") {
        ("aifina.ledger.sealed_bfo_immutable", 409)
    } else if detail.contains("ERR_LEDGER_IMMUTABLE") {
        ("aifina.ledger.immutable", 409)
    } else {
        ("aifina.ledger.storage_error", 500)
    };
    aifina_core::problem_from_code(code, detail).with_status(status)
}

/// Redacts HR PII from outbox/changelog payloads with a host-keyed HMAC and runs pre-TX egress
/// verification ONLY when `(org_id, idempotency_key)` is not already completed in `cmd_receipt`.
#[expect(
    clippy::too_many_arguments,
    reason = "pre-TX preparation takes router, handler, tenant ctx, command key, idempotency key, payload, raw JCS, and timestamp"
)]
pub(crate) async fn prepare_command_before_tx(
    router: &crate::PlacementRouter,
    handler: Option<&dyn PayrollCommandHandler>,
    entitlement: Option<&crate::PgEntitlementStore>,
    ctx: &TenantCtx,
    key: &str,
    idemp_key: &str,
    payload: &Value,
    raw_jcs: &str,
    now_ms: i64,
) -> Result<(String, Value), ProblemDetails> {
    let org_id = ctx.org_id.as_str();
    let has_pii = matches!(
        key,
        "hr.order.hire" | "hr.efs1.submit_signed" | "payroll.npd.confirm_receipt"
    ) || payload.as_object().is_some_and(|m| {
        m.contains_key("snilsRaw")
            || m.contains_key("innRaw")
            || m.contains_key("fullNamePii")
            || m.contains_key("operationalContactPii")
    });
    let safe_jcs = if has_pii {
        let secret = handler
            .and_then(PayrollCommandHandler::redaction_key_material)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.payroll.handler_not_configured",
                    "host-derived redaction key missing for sensitive HR command",
                )
                .with_status(503)
            })?;
        let mut kh = Sha256::new();
        kh.update(b"aifina.pg.outbox_pii_key.v1|");
        kh.update(secret);
        kh.update(b"|");
        kh.update(org_id.as_bytes());
        let hkey: [u8; 32] = kh.finalize().into();
        let mut mac = <Hmac<Sha256>>::new_from_slice(&hkey).map_err(db_err)?;
        mac.update(org_id.as_bytes());
        mac.update(b"|");
        mac.update(key.as_bytes());
        mac.update(b"|");
        mac.update(raw_jcs.as_bytes());
        let mut red = serde_json::Map::new();
        red.insert("sensitivePayloadRedacted".into(), Value::Bool(true));
        red.insert(
            "requestDigestHmac".into(),
            Value::String(hex::encode(mac.finalize().into_bytes())),
        );
        if let Some(obj) = payload.as_object() {
            for k in [
                "directionId",
                "staffingSlotId",
                "signedEventId",
                "employmentKind",
                "hiredOn",
            ] {
                if let Some(v) = obj.get(k) {
                    red.insert(k.into(), v.clone());
                }
            }
        }
        canonicalize_jcs_string(&json!(red)).map_err(db_err)?
    } else {
        raw_jcs.to_owned()
    };

    if !uses_controlled_egress(key) {
        return Ok((safe_jcs, payload.clone()));
    }
    let Some(h) = handler else {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.handler_not_configured",
            "payroll handler not registered on PgCommandBus",
        )
        .with_status(503));
    };
    h.authorize_egress(ctx, key)?;
    let claims =
        crate::adapters::payroll::delivery::PgDeliveryClaims::new(router, ctx, idemp_key).await?;
    if claims
        .preflight(entitlement, key, payload, now_ms / 1000)
        .await?
    {
        return Ok((safe_jcs, payload.clone()));
    }
    let prepared = match h.pre_tx_prepare(ctx, key, raw_jcs, now_ms, &claims).await? {
        Some(p) => serde_json::from_str(&p).map_err(db_err)?,
        None => payload.clone(),
    };
    Ok((safe_jcs, prepared))
}

/// Dispatches a registered month-close write command inside the caller's admitted PG TX2.
pub async fn dispatch(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
    license_admission_epoch: Option<i64>,
) -> Result<Option<String>, ProblemDetails> {
    if month_close::ability(key).is_none() {
        return Ok(None);
    }
    if key == "ledger.month_close.run" && payload.get("schemaVersion").is_some() {
        return dispatch_confirmed_v2(
            conn,
            ctx,
            payload,
            idempotency,
            now_ms,
            license_admission_epoch,
        )
        .await
        .map(Some);
    }
    if key == "ledger.month_close.run" {
        aifina_bridges::finbridge::lock_close(
            &mut crate::adapters::tax::transaction::Transaction(conn),
            ctx.org_id.as_str(),
        )
        .await?;
    }
    let request_hash = jcs_sha256_hex(payload).map_err(db_err)?;
    let raw_jcs = canonicalize_jcs_string(payload).map_err(db_err)?;
    let mut repo = PgSettlementRepository::new(conn, ctx, now_ms, request_hash, idempotency)
        .with_license_admission_epoch(license_admission_epoch);
    month_close::dispatch(&mut repo, key, &raw_jcs, now_ms).await
}

async fn dispatch_confirmed_v2(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
    license_admission_epoch: Option<i64>,
) -> Result<String, ProblemDetails> {
    use aifina_ledger::domain::month_close::consent::{
        CloseConfirmationV2, reject_incompatible_write_version,
    };
    use aifina_ledger::domain::month_close::readiness::ReadinessPermissions;

    let schema_ver = payload
        .get("schemaVersion")
        .and_then(Value::as_str)
        .unwrap_or("");
    reject_incompatible_write_version(schema_ver)?;

    let confirmation: CloseConfirmationV2 =
        serde_json::from_value(payload.clone()).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid v2 close confirmation: {e}"),
            )
            .with_status(422)
        })?;
    if !idempotency.is_empty() && confirmation.intent_key != idempotency {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.intent_key_mismatch",
            "v2 confirmation intentKey must match Idempotency-Key",
        )
        .with_status(422));
    }

    let persona = ctx
        .active_role_id
        .strip_prefix("builtin.")
        .unwrap_or(ctx.active_role_id.as_str());
    let full_scope = run_snapshot::can_read_full_close_detail(ctx);
    let can_close = full_scope && matches!(persona, "owner" | "cfo" | "chief_accountant");
    let permissions = ReadinessPermissions {
        can_view: full_scope,
        can_acknowledge_warning: can_close,
        can_run_close: can_close,
    };

    let expected_period_epoch: i64 = sqlx::query_scalar(
        "SELECT lock_epoch FROM public.fin_period_lock \
         WHERE org_id = $1 AND book_code = $2 AND period_id = $3",
    )
    .bind(ctx.org_id.as_str())
    .bind(confirmation.book_code.as_str())
    .bind(&confirmation.posting_period)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?
    .unwrap_or(1);

    let current_policy_version: String = sqlx::query_scalar(
        "SELECT value FROM public.org_setting \
         WHERE org_id = $1 AND key = 'ledger.month_close.policy_version'",
    )
    .bind(ctx.org_id.as_str())
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?
    .unwrap_or_else(|| confirmation.expected_policy_version.clone());

    let snapshot_version: String = sqlx::query_scalar(
        "SELECT value FROM public.org_setting \
         WHERE org_id = $1 AND key = 'ledger.month_close.snapshot_version'",
    )
    .bind(ctx.org_id.as_str())
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?
    .unwrap_or_else(|| "S1".to_owned());

    let res = confirmed::execute_confirmed_v2_dispatch_pg(
        conn,
        ctx,
        confirmation,
        &current_policy_version,
        &snapshot_version,
        permissions,
        expected_period_epoch,
        license_admission_epoch,
        i64::try_from(ctx.policy_epoch).unwrap_or(1).max(1),
        now_ms,
    )
    .await?;

    res.outcome.receipt().to_jcs()
}

/// Dispatches month-close or host-injected payroll commands inside an admitted PG TX2.
#[expect(
    clippy::too_many_arguments,
    reason = "TX2 dispatcher carries connection, tenant context, command envelope, and admitted license epoch"
)]
pub async fn dispatch_or_payroll(
    handler: Option<&dyn aifina_ports::ports::payroll::PayrollCommandHandler>,
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
    license_admission_epoch: Option<i64>,
) -> Result<Option<String>, ProblemDetails> {
    if crate::adapters::tax::command_ability(key).is_some() {
        return crate::adapters::tax::command(conn, ctx, key, payload, idempotency, now_ms)
            .await
            .map(Some);
    }
    if crate::adapters::ru_vat::command_ability(key).is_some() {
        return crate::adapters::ru_vat::command(conn, ctx, key, payload, idempotency, now_ms)
            .await;
    }
    if crate::adapters::ru_regimes::command_ability(key).is_some() {
        return crate::adapters::ru_regimes::command(conn, ctx, key, payload, idempotency, now_ms)
            .await;
    }
    if let Some(res) = dispatch(
        conn,
        ctx,
        key,
        payload,
        idempotency,
        now_ms,
        license_admission_epoch,
    )
    .await?
    {
        return Ok(Some(res));
    }
    crate::adapters::payroll::dispatch(handler, conn, ctx, key, payload, idempotency, now_ms).await
}

/// Applies month-close & M1 HR Lite Data Plane tables, paired FORCE RLS, guards, and CDC triggers.
pub async fn apply_month_close_migration(pool: &PgPool) -> Result<(), PgStoreError> {
    let backend = |e: String| PgStoreError::Backend(e);
    let mut tx = pool.begin().await.map_err(|e| backend(e.to_string()))?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320030701)")
        .execute(&mut *tx)
        .await
        .map_err(|e| backend(e.to_string()))?;
    for table in month_close_tables::new_tables()
        .into_iter()
        .chain(payroll_tables::new_tables())
        .chain(aifina_schema_gen::asset_tables::tables())
    {
        let sql = DualDbDdlCompiler::compile_pg19(&table).map_err(|e| backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(e.to_string()))?;
    }
    super::lease::migrate(&mut tx).await?;
    let vault_installed: bool =
        sqlx::query_scalar("SELECT to_regclass('public.pii_vault_subject') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| backend(e.to_string()))?;
    if !vault_installed {
        sqlx::raw_sql(aifina_org::PG19_PII_VAULT_DDL)
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(e.to_string()))?;
    }
    for guards in [
        "ALTER TABLE fa_depreciation_entry ADD COLUMN IF NOT EXISTS recorded_at BIGINT;",
        month_close_tables::PG_GUARDS,
        payroll_tables::PG_GUARDS,
        crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(guards.to_owned()))
            .execute(&mut *tx)
            .await
            .map_err(|e| backend(e.to_string()))?;
    }
    tx.commit().await.map_err(|e| backend(e.to_string()))
}
