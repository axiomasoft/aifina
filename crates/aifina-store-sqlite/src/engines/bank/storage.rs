//! SQL shared by PostgreSQL TenantTx and SQLite LocalImmediateTx.
use aifina_core::{
    PaymentId, ProblemDetails, TenantCtx, canonicalize_jcs_string, canonicalize_jcs_value,
};
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
use aifina_treasury::{
    OAuthRefreshFencingCoordinator as Coordinator, RefreshDecision, RefreshLease, sync_worker::*,
};
use serde::Serialize;

use crate::engines::bank::{payment_orders, statement, webhook_verifier::Notice};

/// CQRS key for unsigned draft upload.
pub const DRAFT: &str = "bank.push_payment_order_draft";
/// Dynamic QR registration command.
pub const QR: &str = "bank.generate_sbp_qr";
/// Internal command admitted only from verified ingress.
pub const NOTICE: &str = "bank.statement_notification";
/// Read model with no vault handles.
pub const CONNECTIONS: &str = "bank.connections";

/// Capability checked before command replay and on mutation.
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        crate::engines::bank::forecast::GENERATE => {
            Some(crate::engines::bank::treasury_requests::CREATE)
        }
        DRAFT => Some("bank.draft.push_unsigned"),
        QR | payment_orders::CREATE => Some("bank.draft.create"),
        crate::engines::bank::acquiring::RECONCILE | statement::CATEGORIZE => {
            Some("bank.statement.post")
        }
        statement::IMPORT | statement::SYNC | NOTICE => Some("bank.statement.import_match"),
        _ => crate::engines::bank::treasury_requests::command_ability(key),
    }
}
/// Capability protecting the connection projection.
pub fn query_ability(key: &str) -> Option<&'static str> {
    if key == crate::engines::bank::treasury_requests::BINDING {
        return Some(crate::engines::bank::treasury_requests::APPROVE);
    }
    if matches!(
        key,
        crate::engines::bank::forecast::VIEW
            | crate::engines::bank::forecast::cockpit::VIEW
            | crate::engines::bank::treasury_requests::CALENDAR
            | crate::engines::bank::treasury_requests::LIMITS
    ) {
        return Some(crate::engines::bank::treasury_requests::READ);
    }
    if key == statement::model::PREVIEW {
        return Some("bank.statement.post");
    }
    matches!(
        key,
        CONNECTIONS
            | payment_orders::VIEW
            | statement::TRANSACTIONS
            | crate::engines::bank::acquiring::VIEW
    )
    .then_some("bank.statement.read")
}

/// Translate a durable decision after its state and receipt have committed.
pub fn check_receipt(key: &str, raw: &str) -> Result<(), ProblemDetails> {
    if key == crate::engines::bank::treasury_requests::APPROVE {
        let v: serde_json::Value = serde_json::from_str(raw).map_err(invalid)?;
        if v["status"] == "BEC_HOLD" {
            return Err(aifina_core::problem_from_code(
                "aifina.bank.bec_account_quarantined",
                "Beneficiary requires independent confirmation",
            ));
        }
    }
    aifina_tax::adapters::dispatch::check_receipt(key, raw)
}

pub(crate) fn invalid(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.bank.invalid_request",
        "invalid bank request or unavailable connection",
    )
    .with_status(422)
}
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
/// Organization-wide operations require full direction visibility.
pub fn full_scope(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "organization-wide bank scope required",
        )
        .with_status(403));
    }
    Ok(())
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
        statement::CATEGORIZE => return statement::categorize(db, ctx, raw, now).await,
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
/// Atomically reserve a provider slot and the job or credential generation.
async fn claim(
    db: &mut impl statement::StatementStore,
    ctx: &TenantCtx,
    key: String,
    now: i64,
) -> Result<Progress, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let lookup = super::proxyma::status_only();
    let args: Vec<Param> = vec![org.into(), key.into(), Param::Bool(lookup)];
    let rows=db.rows("SELECT j.id,j.connection_id,j.job_kind,j.request_jcs,c.provider_code,c.proxyma_secret_ref, CAST(c.token_generation AS TEXT) AS generation,CAST(c.fencing_token_seq AS TEXT) AS fence,CAST(c.expires_at_ms AS TEXT) AS expires FROM bnk_sync_job j JOIN bnk_connection c ON c.org_id=j.org_id AND c.id=j.connection_id WHERE j.org_id=$1 AND j.request_key=$2 AND ((NOT $3 AND j.state='QUEUED') OR ($3 AND j.state='DISPATCHING' AND j.job_kind='DRAFT')) AND c.refresh_pending=0",args).await?;
    let Some(r) = rows.first() else {
        return Ok(Progress::Idle);
    };
    let s = |k: &str| r.get(k).map(String::as_str).ok_or_else(|| invalid(k));
    let provider = s("provider_code")?;
    let profile = crate::engines::bank::router()
        .select(provider)
        .copied()
        .ok_or_else(|| invalid("provider"))?;
    let generation = s("generation")?.parse::<i64>().map_err(invalid)?;
    let fence = s("fence")?.parse::<i64>().map_err(invalid)?;
    let mut lease = RefreshLease {
        expected_generation: generation.try_into().map_err(invalid)?,
        fencing_token_seq: fence.try_into().map_err(invalid)?,
    };
    let connection = s("connection_id")?.parse::<PaymentId>().map_err(invalid)?;
    let job = s("id")?.parse::<PaymentId>().map_err(invalid)?;
    let credential = s("proxyma_secret_ref")?
        .to_owned()
        .try_into()
        .map_err(invalid)?;
    let ready = |operation, lease| {
        Ok(Progress::Ready(Box::new(Reservation {
            job: job.to_owned(),
            connection: connection.to_owned(),
            provider: provider.into(),
            credential,
            lease,
            operation,
        })))
    };
    if lookup {
        let operation = payment_orders::operation(db, ctx, &job, s("request_jcs")?).await?;
        return ready(operation, lease);
    }
    // GCRA with burst one. Both the slot and the lease commit before network I/O.
    let interval = match profile {
        crate::engines::bank::BankProfile::VtbCbrFapi => 500,
        crate::engines::bank::BankProfile::Tbank => 1000,
        _ => 200,
    };
    let next = now.checked_add(interval).ok_or_else(|| invalid("clock"))?;
    let quota=db.execute("INSERT INTO bnk_provider_quota (org_id,id,provider_code,next_ms) VALUES ($1,$2,$3,$4) ON CONFLICT(org_id,provider_code) DO UPDATE SET next_ms=excluded.next_ms WHERE bnk_provider_quota.next_ms <= $5",vec![org.into(),PaymentId::generate().as_str().into(),provider.into(),next.into(),now.into()]).await?;
    if quota == 0 {
        return Ok(Progress::WaitUntil(next));
    }
    let expires = s("expires")?.parse().map_err(invalid)?;
    let op = if Coordinator::after_lease(lease, lease.expected_generation, expires, now, None)
        == RefreshDecision::Refresh
    {
        let n=db.execute("UPDATE bnk_connection SET refresh_pending=1,fencing_token_seq=fencing_token_seq+1 WHERE org_id=$1 AND id=$2 AND token_generation=$3 AND fencing_token_seq=$4 AND refresh_pending=0",vec![org.into(),connection.as_str().into(),generation.into(),fence.into()]).await?;
        if n == 0 {
            return Ok(Progress::Idle);
        }
        lease.fencing_token_seq += 1;
        Operation::Refresh
    } else {
        let n=db.execute("UPDATE bnk_sync_job SET state='DISPATCHING' WHERE org_id=$1 AND id=$2 AND state='QUEUED' AND EXISTS (SELECT 1 FROM bnk_connection WHERE org_id=$1 AND id=$3 AND token_generation=$4 AND fencing_token_seq=$5 AND refresh_pending=0)",vec![org.into(),job.as_str().into(),connection.as_str().into(),generation.into(),fence.into()]).await?;
        if n == 0 {
            return Ok(Progress::Idle);
        }
        if s("job_kind")? == "DRAFT" {
            payment_orders::operation(db, ctx, &job, s("request_jcs")?).await?
        } else if s("job_kind")? == "QR" {
            Operation::Qr(serde_json::from_str(s("request_jcs")?).map_err(invalid)?)
        } else {
            let raw = s("request_jcs")?;
            if raw.starts_with('{') {
                Operation::Poll(serde_json::from_str(raw).map_err(invalid)?)
            } else {
                Operation::Statement(serde_json::from_str(raw).map_err(invalid)?)
            }
        }
    };
    ready(op, lease)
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
    let changed = match step {
        Transition::Claim(key) => return claim(db, ctx, key, now).await,
        Transition::Complete(w, Reply::Rotated(new))
            if matches!(w.operation, Operation::Refresh) && new.expires_at_ms > now =>
        {
            let (generation, fence) = numbers(&w)?;
            db.execute("UPDATE bnk_connection SET token_generation=token_generation+1,refresh_pending=0,proxyma_secret_ref=$1,expires_at_ms=$2 WHERE org_id=$3 AND id=$4 AND token_generation=$5 AND fencing_token_seq=$6 AND refresh_pending=1",
                vec![new.new_secret_ref.as_str().into(),new.expires_at_ms.into(),org.into(),w.connection.as_str().into(),generation.into(),fence.into()]).await?
        }
        Transition::Complete(w, Reply::Unauthorized)
            if !matches!(w.operation, Operation::Refresh) =>
        {
            let (generation, fence) = numbers(&w)?;
            db.execute("UPDATE bnk_connection SET expires_at_ms=0 WHERE org_id=$1 AND id=$2 AND token_generation=$3 AND fencing_token_seq=$4",vec![org.into(),w.connection.as_str().into(),generation.into(),fence.into()]).await?;
            db.execute("UPDATE bnk_sync_job SET state='QUEUED' WHERE org_id=$1 AND id=$2 AND state='DISPATCHING'",vec![org.into(),w.job.as_str().into()]).await?
        }
        Transition::Complete(w, Reply::Statement(batch)) => {
            match &w.operation {
                Operation::Statement(_) => (),
                Operation::Poll(poll)
                    if poll.account20 == batch.account20 && poll.period == batch.period => {}
                _ => return Err(invalid("unexpected statement scope")),
            }
            // Win the reservation before applying any rows; import failure rolls the CAS back.
            let (generation, fence) = numbers(&w)?;
            let changed=db.execute(
                "UPDATE bnk_sync_job SET state='DONE' WHERE org_id=$1 AND id=$2 AND connection_id=$3 AND state='DISPATCHING'
                 AND EXISTS (SELECT 1 FROM bnk_connection WHERE org_id=$1 AND id=$3 AND token_generation=$4 AND fencing_token_seq=$5)",
                vec![org.into(),w.job.as_str().into(),w.connection.as_str().into(),generation.into(),fence.into()],
            ).await?;
            if changed == 0 {
                return Ok(Progress::Idle);
            }
            let receipt = statement::import_poll(db, ctx, &w.connection, &batch).await?;
            db.execute(
                "UPDATE bnk_sync_job SET request_jcs=$1 WHERE org_id=$2 AND id=$3",
                vec![receipt.into(), org.into(), w.job.as_str().into()],
            )
            .await?
        }
        Transition::Complete(w, Reply::Draft(draft))
            if matches!(w.operation, Operation::Draft { .. }) =>
        {
            payment_orders::complete(db, org, &w, &draft).await?
        }
        Transition::Complete(w, Reply::Ticket(t)) => {
            let Operation::Qr(q) = w.operation else {
                return Err(invalid("job"));
            };
            let expiry = t
                .expires_at_epoch_seconds
                .checked_mul(1000)
                .ok_or_else(|| invalid("expiry"))?;
            if q.amount != t.exact_amount || expiry <= now {
                return Err(invalid("ticket"));
            }
            let n=db.execute("UPDATE bnk_sync_job SET state='DONE' WHERE org_id=$1 AND id=$2 AND state='DISPATCHING'",vec![org.into(),w.job.as_str().into()]).await?;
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
fn numbers(w: &Reservation) -> Result<(i64, i64), ProblemDetails> {
    Ok((
        i64::try_from(w.lease.expected_generation).map_err(invalid)?,
        i64::try_from(w.lease.fencing_token_seq).map_err(invalid)?,
    ))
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
        crate::engines::bank::forecast::VIEW => {
            crate::engines::bank::forecast::read(db, ctx, filters).await
        }
        crate::engines::bank::treasury_requests::BINDING
        | crate::engines::bank::treasury_requests::CALENDAR
        | crate::engines::bank::treasury_requests::LIMITS => {
            crate::engines::bank::treasury_requests::query(db, ctx, key, filters).await
        }
        crate::engines::bank::acquiring::VIEW => {
            crate::engines::bank::acquiring::view(db, ctx, filters).await
        }
        payment_orders::VIEW => payment_orders::view(db, ctx, filters).await,
        CONNECTIONS => connections(db, ctx).await,
        statement::TRANSACTIONS => statement::transactions(db, ctx).await,
        statement::model::PREVIEW => {
            scope(db, ctx).await?;
            statement::model::preview(db, ctx, filters).await
        }
        _ => Err(invalid(key)),
    }
}
