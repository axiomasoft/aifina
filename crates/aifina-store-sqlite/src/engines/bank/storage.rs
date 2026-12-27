//! SQL shared by PostgreSQL TenantTx and SQLite LocalImmediateTx.
use super::refresh_recovery as recovery;
use aifina_core::{
    PaymentId, ProblemDetails, TenantCtx, canonicalize_jcs_string, canonicalize_jcs_value,
};
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use aifina_treasury::sync_worker::*;
use serde::Serialize;

use crate::engines::bank::{payment_orders, statement, webhook_verifier::Notice};

pub use aifina_treasury::adapters::bank::{
    CONNECTIONS, DRAFT, NOTICE, QR, command_ability, full_scope, query_ability,
};

tokio::task_local! {
    /// Optional task-scoped policy controlling v2 interactive import writes on the live router.
    pub(crate) static ACTIVE_IMPORT_POLICY: aifina_treasury::statement_import::ImportContractPolicy;
    /// Optional task-scoped gate halting interactive worker dispatch during rollback.
    pub(crate) static REVIEW_DISPATCH_ENABLED: bool;
    /// Optional task-scoped gate disabling full-mode merges for rollback verification.
    pub(crate) static FULL_MODE_ENABLED: bool;
    /// Optional task-scoped allow-list of bank file formats permitted for staging.
    pub(crate) static ALLOWED_FILE_FORMATS: Vec<aifina_ports::tabular::BankFileFormat>;
    /// Optional task-scoped gate halting dispute acceptance while preserving history reads.
    pub(crate) static DISPUTE_ACCEPT_ENABLED: bool;
}

pub(crate) fn active_import_policy() -> aifina_treasury::statement_import::ImportContractPolicy {
    ACTIVE_IMPORT_POLICY
        .try_with(Clone::clone)
        .unwrap_or_else(|_| aifina_treasury::statement_import::ImportContractPolicy::v2_enabled())
}

pub(crate) fn review_dispatch_enabled() -> bool {
    REVIEW_DISPATCH_ENABLED.try_with(|v| *v).unwrap_or(true)
}

pub(crate) fn full_mode_enabled() -> bool {
    FULL_MODE_ENABLED.try_with(|v| *v).unwrap_or(true)
}

pub(crate) fn file_format_allowed(format: aifina_ports::tabular::BankFileFormat) -> bool {
    ALLOWED_FILE_FORMATS
        .try_with(|list| list.contains(&format))
        .unwrap_or(true)
}

pub(crate) fn dispute_accept_enabled() -> bool {
    DISPUTE_ACCEPT_ENABLED.try_with(|v| *v).unwrap_or(true)
}

/// Translate a durable decision after its state and receipt have committed.
pub fn check_receipt(key: &str, raw: &str) -> Result<(), ProblemDetails> {
    if !matches!(
        key,
        super::treasury_requests::APPROVE | crate::engines::ocr::CONFIRM_FIELD
    ) {
        return aifina_tax::adapters::dispatch::check_receipt(key, raw);
    }
    check_receipt_value(key, &serde_json::from_str(raw).map_err(invalid)?)
}

/// Classify a receipt borrowed from the transaction envelope without encoding it again.
pub fn check_receipt_value(key: &str, value: &serde_json::Value) -> Result<(), ProblemDetails> {
    if key == super::treasury_requests::APPROVE && value["status"] == "BEC_HOLD" {
        return Err(aifina_core::problem_from_code(
            "aifina.bank.bec_account_quarantined",
            "Beneficiary requires independent confirmation",
        ));
    }
    if key == crate::engines::ocr::CONFIRM_FIELD {
        crate::engines::ocr::verified_fields::check_receipt_value(value)?;
    }
    aifina_tax::adapters::dispatch::check_receipt_outcome(
        key,
        value.get("outcome").and_then(|v| v.as_str()),
    )
}

#[test]
fn decoded_receipts_preserve_refusals_and_raw_decode_errors() {
    for (key, raw) in [
        (
            super::treasury_requests::APPROVE,
            r#"{"status":"BEC_HOLD"}"#,
        ),
        ("tax.install_pack", r#"{"outcome":"GoldenRefused"}"#),
        ("tax.compile_return", r#"{"outcome":"CriticalRefused"}"#),
    ] {
        let value = serde_json::from_str(raw).unwrap();
        let refusal = check_receipt_value(key, &value);
        assert!(refusal.is_err());
        assert_eq!(refusal, check_receipt(key, raw));
        assert!(check_receipt_value(key, &serde_json::Value::Null).is_ok());
    }
    assert_eq!(
        check_receipt(super::treasury_requests::APPROVE, "{")
            .unwrap_err()
            .code,
        "aifina.bank.invalid_request"
    );
    assert_eq!(
        check_receipt("tax.install_pack", "{").unwrap_err().code,
        "aifina.tax.invalid_context"
    );
}

pub(crate) use aifina_treasury::adapters::sql::statement_rows::invalid;
pub(crate) fn encode(v: &impl Serialize) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(v).map_err(invalid)
}
pub(crate) fn encode_value(value: &serde_json::Value) -> Result<String, ProblemDetails> {
    canonicalize_jcs_value(value).map_err(invalid)
}

// Bound the statement size on both stores. Only positional markers enter the SQL.
pub(crate) const ID_CHUNK: usize = 256;
pub(crate) type Row = std::collections::BTreeMap<String, String>;
/// Fetch an optional projection selected by a unique key or an explicit SQL limit.
pub(crate) async fn optional_row(
    db: &mut impl TaxStorePort,
    sql: &str,
    args: Vec<Param>,
) -> Result<Option<Row>, ProblemDetails> {
    Ok(db.rows(sql, args).await?.pop())
}
pub(crate) fn bind_ids<'a>(args: &mut Vec<Param>, ids: impl Iterator<Item = &'a str>) -> String {
    use std::fmt::Write;
    let mut markers = String::new();
    for id in ids {
        if !markers.is_empty() {
            markers.push(',');
        }
        args.push(id.into());
        // fmt::Write for String always succeeds.
        let _ = write!(markers, "${}", args.len());
    }
    markers
}
pub(crate) async fn scope(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<(), ProblemDetails> {
    full_scope(ctx)?;
    verify_org(db, ctx).await
}
/// Only expose connection metadata for this organization.
pub async fn connections(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<String, ProblemDetails> {
    scope(db, ctx).await?;
    encode(
        &db.rows(
            "SELECT id,provider_code AS provider FROM bnk_connection WHERE org_id=$1 ORDER BY id",
            vec![ctx.org_id.as_str().into()],
        )
        .await?,
    )
}
/// Validate the account or verified notification and insert a durable unit of work.
pub async fn enqueue(
    db: &mut impl statement::StatementStore,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    idem: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    if matches!(
        key,
        crate::engines::bank::treasury_requests::DEFERRAL_REQUEST
            | crate::engines::bank::treasury_requests::DEFERRAL_DECIDE
    ) {
        verify_org(db, ctx).await?;
        return crate::engines::bank::treasury_requests::command(db, ctx, key, raw, now).await;
    }
    scope(db, ctx).await?;
    let org = ctx.org_id.as_str();
    if crate::engines::bank::treasury_requests::command_ability(key).is_some() {
        return crate::engines::bank::treasury_requests::command(db, ctx, key, raw, now).await;
    }
    let (kind, source, mut args, body) = match key {
        crate::engines::bank::forecast::GENERATE => {
            return crate::engines::bank::forecast::generate(db, ctx, raw).await;
        }
        crate::engines::bank::acquiring::RECONCILE => {
            return crate::engines::bank::acquiring::reconcile(db, ctx, raw, now).await;
        }
        payment_orders::CREATE => return payment_orders::create(db, ctx, raw).await,
        DRAFT => return payment_orders::enqueue(db, ctx, raw, idem, now).await,
        statement::IMPORT => return statement::import_file(db, ctx, raw).await,
        aifina_treasury::statement_import::STAGE_FILE_COMMAND => {
            return statement::stage::stage_file_preview(
                db,
                ctx,
                raw,
                &active_import_policy(),
                None,
            )
            .await;
        }
        aifina_treasury::statement_import::CANCEL_COMMAND => {
            return statement::stage::cancel_command(db, ctx, raw).await;
        }
        aifina_treasury::statement_import::REQUEST_SYNC_COMMAND => {
            return statement::intent::enqueue_review_sync(
                db,
                ctx,
                raw,
                idem,
                &active_import_policy(),
            )
            .await;
        }
        statement::resolution::COMMAND => {
            return statement::resolution::resolve(db, ctx, raw, now).await;
        }
        statement::dispute::OPEN_COMMAND => {
            return statement::dispute::open_command(db, ctx, raw).await;
        }
        statement::dispute::DECIDE_COMMAND => {
            return statement::dispute::decide_command(db, ctx, raw, now).await;
        }
        statement::selection_review::CREATE_REVIEW_COMMAND => {
            return statement::selection_review::create_command(db, ctx, raw).await;
        }
        statement::selection_accept::ACCEPT_REVIEW_COMMAND => {
            return statement::selection_accept::accept_command(db, ctx, raw).await;
        }
        statement::posting_queue::POSTING_QUEUE_COMMAND => {
            return statement::posting_queue::enqueue_command(db, ctx, raw).await;
        }
        statement::posting_batch::POSTING_BATCH_COMMAND => {
            return statement::posting_batch::post_command(db, ctx, raw).await;
        }
        aifina_treasury::statement_import::ACCEPT_COMMAND => {
            return statement::accept::accept_command(db, ctx, raw).await;
        }
        statement::CATEGORIZE => return statement::categorize(db, ctx, raw, now).await,
        statement::article::REVISE_COMMAND => {
            return statement::article::revise_command(db, ctx, raw, now).await;
        }
        statement::SYNC => {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Sync {
                connection_id: PaymentId,
                account20: String,
                period: aifina_core::DateRange,
            }
            let sync: Sync = serde_json::from_str(raw).map_err(invalid)?;
            let period = aifina_core::DateRange::new(sync.period.start(), sync.period.end())
                .map_err(invalid)?;
            let poll = StatementPoll {
                account20: sync.account20,
                period,
            };
            (
                "STATEMENT",
                "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND connection_id=$2 AND account_20=$3",
                vec![
                    org.into(),
                    sync.connection_id.as_str().into(),
                    poll.account20.as_str().into(),
                ],
                encode(&poll)?,
            )
        }
        QR => {
            let qr: QrRequest = serde_json::from_str(raw).map_err(invalid)?;
            if qr.amount.minor <= 0 || qr.ttl_seconds == 0 || qr.payment_purpose.trim().is_empty() {
                return Err(invalid("QR"));
            }
            (
                "QR",
                "SELECT connection_id FROM bnk_account WHERE org_id=$1 AND id=$2 AND currency_code=$3",
                vec![
                    org.into(),
                    qr.account_id.as_str().into(),
                    qr.amount.currency.as_str().into(),
                ],
                encode(&qr)?,
            )
        }
        NOTICE => {
            let mut fields: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(raw).map_err(invalid)?;
            fields.insert("orgId".into(), serde_json::json!(ctx.org_id));
            let n: Notice = serde_json::from_value(fields.into()).map_err(invalid)?;
            n.check(ctx, idem)?;
            (
                "STATEMENT",
                "SELECT id AS connection_id FROM bnk_connection WHERE org_id=$1 AND id=$2 AND provider_code=$3",
                vec![
                    org.into(),
                    n.connection_id.as_str().into(),
                    n.provider.as_str().into(),
                ],
                encode(&n.event_id)?,
            )
        }
        _ => return Err(invalid(key)),
    };
    let id = PaymentId::generate();
    args.extend([id.as_str().into(), idem.into(), kind.into(), body.into()]);
    let insert = format!(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
        SELECT $1,$4,connection_id,$5,$6,$7,'QUEUED' FROM ({source}) AS authorized LIMIT 1"
    );
    if db.execute(&insert, args).await? == 0 {
        return Err(invalid("account"));
    }
    encode_value(&serde_json::json!({"aggregateId":id,"status":"QUEUED"}))
}
/// Perform a worker transition under the caller's short writer-fenced transaction.
pub async fn transition(
    db: &mut impl statement::StatementStore,
    ctx: &TenantCtx,
    step: Transition,
    now: i64,
) -> Result<Progress, ProblemDetails> {
    scope(db, ctx).await?;
    let org = ctx.org_id.as_str();
    use recovery::ClaimMode;
    let (w, reply) = match step {
        Transition::Scan(after) => return super::job_recovery::scan(db, org, after, now).await,
        Transition::Recover(key) => {
            return recovery::claim(db, ctx, key, now, ClaimMode::Sweep).await;
        }
        Transition::InspectDraft(key) => {
            return recovery::claim(db, ctx, key, now, ClaimMode::Inspect).await;
        }
        Transition::Claim(key) => {
            return recovery::claim(db, ctx, key, now, ClaimMode::Interactive).await;
        }
        Transition::Admit(w) => {
            return Ok(if recovery::current(db, org, &w, now).await?.is_some() {
                Progress::Ready(w)
            } else {
                Progress::Idle
            });
        }
        Transition::Complete(w, reply) => (w, reply),
    };
    let Some(key) = recovery::current(db, org, &w, now).await? else {
        return Ok(Progress::Idle);
    };
    let changed = match reply {
        Reply::RateLimited { retry_after_ms } => {
            return recovery::refused(db, org, &w, retry_after_ms, now).await;
        }
        reply if recovery::is_refresh(&w) => recovery::finish(db, org, &w, reply, now).await?,
        Reply::UnusedDraft if matches!(w.operation, Operation::DraftStatus(_)) => {
            super::job_recovery::unused(db, org, &w, now).await?
        }
        Reply::Unauthorized
            if matches!(
                w.operation,
                Operation::DraftStatus(_) | Operation::QrStatus(_)
            ) =>
        {
            return Ok(Progress::Idle);
        }
        Reply::Unauthorized => return recovery::unauthorized(db, ctx, &w, key, now).await,
        Reply::Statement(batch) => {
            match &w.operation {
                Operation::Statement(_) => (),
                Operation::Poll(poll)
                    if poll.account20 == batch.account20 && poll.period == batch.period => {}
                _ => return Err(invalid("unexpected statement scope")),
            }
            // Read the persisted request before updating state so review-only pulls
            // hold their classified payload instead of auto-applying movements.
            let stored_jcs = optional_row(
                db,
                "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND id=$2 AND connection_id=$3 AND state='DISPATCHING' AND job_kind='STATEMENT' AND dispatch_fence=$4",
                vec![
                    org.into(),
                    w.job.as_str().into(),
                    w.connection.as_str().into(),
                    w.dispatch_fence.into(),
                ],
            )
            .await?
            .and_then(|mut r| r.remove("request_jcs"));
            let review_intent = stored_jcs
                .as_deref()
                .filter(|raw| statement::intent::is_review_intent(raw))
                .map(statement::intent::parse_review_intent)
                .transpose()?;
            // Win the reservation before applying any rows; import or staging failure rolls the CAS back.
            let (generation, fence) = recovery::numbers(&w)?;
            let changed=db.execute(
                "UPDATE bnk_sync_job SET state='DONE' WHERE org_id=$1 AND id=$2 AND connection_id=$3 AND state='DISPATCHING' AND job_kind='STATEMENT' AND dispatch_fence=$6
                 AND EXISTS (SELECT 1 FROM bnk_connection WHERE org_id=$1 AND id=$3 AND token_generation=$4 AND fencing_token_seq=$5)",
                vec![org.into(),w.job.as_str().into(),w.connection.as_str().into(),generation.into(),fence.into(),w.dispatch_fence.into()],
            ).await?;
            if changed == 0 {
                return Ok(Progress::Idle);
            }
            let persisted = if let Some(intent) = review_intent {
                statement::intent::stage_worker_reply(
                    db,
                    ctx,
                    &w.connection,
                    &w.job,
                    &key,
                    &intent,
                    &batch,
                )
                .await?
            } else {
                statement::import_poll(db, ctx, &w.connection, &batch).await?
            };
            db.execute(
                "UPDATE bnk_sync_job SET request_jcs=$1 WHERE org_id=$2 AND id=$3",
                vec![persisted.into(), org.into(), w.job.as_str().into()],
            )
            .await?
        }
        Reply::Draft(draft)
            if matches!(
                w.operation,
                Operation::Draft { .. } | Operation::DraftStatus(_)
            ) =>
        {
            payment_orders::complete(db, org, &w, &draft).await?
        }
        Reply::Ticket(t) => {
            let (Operation::Qr(q) | Operation::QrStatus(q)) = w.operation else {
                return Err(invalid("job"));
            };
            let expiry = t
                .expires_at_epoch_seconds
                .checked_mul(1000)
                .ok_or_else(|| invalid("expiry"))?;
            if q.amount != t.exact_amount || expiry <= now {
                return Err(invalid("ticket"));
            }
            let n=db.execute("UPDATE bnk_sync_job SET state='DONE' WHERE org_id=$1 AND id=$2 AND state='DISPATCHING' AND job_kind='QR' AND dispatch_fence=$3",vec![org.into(),w.job.as_str().into(),w.dispatch_fence.into()]).await?;
            if n == 1 {
                db.execute("INSERT INTO bnk_sbp_qr (org_id,id,account_id,qrc_id,payload_url,amount_minor,currency_code,expires_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",vec![org.into(),w.job.as_str().into(),q.account_id.as_str().into(),t.qr_id.into(),t.payload_url.into(),q.amount.minor.into(),q.amount.currency.as_str().into(),expiry.into()]).await?;
            }
            n
        }
        _ => return Err(invalid("unconfirmed exchange")),
    };
    Ok(if changed == 1 {
        Progress::Applied
    } else {
        Progress::Idle
    })
}
/// Route a bank projection using the caller's current store snapshot.
pub async fn query(
    db: &mut impl statement::StatementStore,
    ctx: &TenantCtx,
    key: &str,
    filters: &str,
) -> Result<String, ProblemDetails> {
    match key {
        crate::engines::bank::forecast::cockpit::VIEW => {
            crate::engines::bank::forecast::cockpit::read(db, ctx, filters).await
        }
        aifina_treasury::adapters::sql::forecast::cockpit::DAY_COMPOSITION_VIEW => {
            aifina_treasury::adapters::sql::forecast::read_day_composition(db, ctx, filters).await
        }
        crate::engines::bank::forecast::VIEW => {
            crate::engines::bank::forecast::read(db, ctx, filters).await
        }
        crate::engines::bank::treasury_requests::APPROVAL_QUEUE => {
            let has_counter = db.has_table("trs_budget_counter").await?;
            let has_audit = db.has_table("sys_audit_record").await?;
            crate::engines::bank::treasury_requests::approval_queue(
                db,
                ctx,
                filters,
                has_counter,
                has_audit,
            )
            .await
        }
        crate::engines::bank::treasury_requests::BINDING
        | crate::engines::bank::treasury_requests::CALENDAR
        | crate::engines::bank::treasury_requests::DEFERRAL_LOOKUP
        | crate::engines::bank::treasury_requests::HISTORY
        | crate::engines::bank::treasury_requests::LIMITS
        | crate::engines::bank::treasury_requests::PLAN_FACT => {
            crate::engines::bank::treasury_requests::query(db, ctx, key, filters).await
        }
        crate::engines::bank::acquiring::VIEW => {
            crate::engines::bank::acquiring::view(db, ctx, filters).await
        }
        payment_orders::VIEW => payment_orders::view(db, ctx, filters).await,
        CONNECTIONS => connections(db, ctx).await,
        statement::TRANSACTIONS => statement::transactions(db, ctx).await,
        aifina_treasury::statement_import::LOOKUP_BY_INTENT_QUERY => {
            scope(db, ctx).await?;
            let found = statement::intent::lookup_by_intent(db, ctx, filters).await?;
            if found == "null" {
                statement::stage::lookup_staged_file(db, ctx, filters).await
            } else {
                Ok(found)
            }
        }
        statement::dispute::READ_QUERY => {
            scope(db, ctx).await?;
            statement::dispute::read_query(db, ctx, filters).await
        }
        statement::accept::READ_RECEIPT_QUERY => {
            scope(db, ctx).await?;
            statement::accept::read_receipt_query(db, ctx, filters).await
        }
        aifina_treasury::statement_import::READ_ATTEMPT_QUERY => {
            scope(db, ctx).await?;
            statement::history::read_attempt_query(db, ctx, filters).await
        }
        aifina_treasury::statement_import::UNPROCESSED_REPORT_QUERY => {
            scope(db, ctx).await?;
            statement::history::unprocessed_report_query(db, ctx, filters).await
        }
        statement::lineage::MOVEMENT_HISTORY_QUERY => {
            scope(db, ctx).await?;
            statement::lineage::movement_history_query(db, ctx, filters).await
        }
        statement::selection_review::COMPARE_REVIEW_QUERY => {
            scope(db, ctx).await?;
            statement::selection_review::compare_query(db, ctx, filters).await
        }
        statement::selection_accept::READ_ACCEPT_QUERY => {
            scope(db, ctx).await?;
            statement::selection_accept::status_query(db, ctx, filters).await
        }
        statement::posting_queue::READ_POSTING_QUEUE_QUERY => {
            scope(db, ctx).await?;
            statement::posting_queue::status_query(db, ctx, filters).await
        }
        statement::posting_batch::READ_POSTING_BATCH_QUERY => {
            scope(db, ctx).await?;
            statement::posting_batch::status_query(db, ctx, filters).await
        }
        statement::model::PREVIEW => {
            scope(db, ctx).await?;
            statement::model::preview(db, ctx, filters).await
        }
        _ => Err(invalid(key)),
    }
}
