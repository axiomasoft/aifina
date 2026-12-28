//! One connection lock per short transition. The worker owns all gateway I/O.
use super::{
    payment_orders, statement,
    storage::{invalid, optional_row},
};
use aifina_core::{PaymentId, ProblemDetails, TenantCtx};
use aifina_tax::ports::{Param, TaxStorePort};
use aifina_treasury::{
    OAuthRefreshFencingCoordinator as Coordinator, RefreshDecision, RefreshLease, sync_worker::*,
};

pub(super) enum ClaimMode {
    Interactive,
    Inspect,
    Sweep,
}

/// Atomically reserve a provider slot and the job or credential generation.
pub(super) async fn claim(
    db: &mut impl statement::StatementStore,
    ctx: &TenantCtx,
    key: String,
    now: i64,
    mode: ClaimMode,
) -> Result<Progress, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let lookup = matches!(mode, ClaimMode::Inspect);
    let sweep = matches!(mode, ClaimMode::Sweep);
    let Some(owner) = optional_row(
        db,
        "SELECT connection_id FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2",
        vec![org.into(), key.as_str().into()],
    )
    .await?
    else {
        return Ok(Progress::Idle);
    };
    let id = owner
        .get("connection_id")
        .ok_or_else(|| invalid("connection"))?;
    db.lock_entity(org, id).await?;
    let rows = db.rows(
        "SELECT j.id,j.connection_id,j.job_kind,j.request_jcs,j.state,c.provider_code,c.proxyma_secret_ref,
          CAST(j.dispatch_fence AS TEXT) AS attempt, CAST(j.dispatch_until_ms AS TEXT) AS deadline,
          CAST(c.token_generation AS TEXT) AS generation,CAST(c.fencing_token_seq AS TEXT) AS fence,
          CAST(c.expires_at_ms AS TEXT) AS expires, CAST(c.refresh_pending AS TEXT) AS pending
         FROM bnk_sync_job j JOIN bnk_connection c ON c.org_id=j.org_id AND c.id=j.connection_id
         WHERE j.org_id=$1 AND j.request_key=$2 AND j.connection_id=$3 AND
          ((NOT $4 AND j.state='QUEUED' AND (NOT $6 OR j.job_kind<>'DRAFT' OR c.refresh_pending=1))
           OR ($4 AND j.state='DISPATCHING' AND j.job_kind='DRAFT' AND j.dispatch_until_ms > $5)
           OR ($6 AND j.state='DISPATCHING' AND j.dispatch_until_ms <= $5))
          AND (c.refresh_pending=0 OR (NOT $4 AND c.refresh_job_id=j.id AND c.refresh_lease_until_ms <= $5))",
        vec![org.into(),key.into(),id.as_str().into(),Param::Bool(lookup),now.into(),Param::Bool(sweep)]).await?;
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
    let attempt = s("attempt")?.parse::<i64>().map_err(invalid)?;
    let ready = |operation, lease, dispatch_fence| {
        Ok(Progress::Ready(Box::new(Reservation {
            job: job.to_owned(),
            connection: connection.to_owned(),
            provider: provider.into(),
            credential,
            dispatch_fence,
            lease,
            operation,
        })))
    };
    let stale = s("state")? == "DISPATCHING";
    let kind = s("job_kind")?;
    let raw = s("request_jcs")?;
    // Interactive replay is a read of the current attempt, never a new upload.
    if lookup {
        return ready(Operation::DraftStatus(raw.into()), lease, attempt);
    }
    let pending = s("pending")? == "1";
    if kind == "DRAFT" && !stale && !pending && attempt > 0 && s("deadline")? != "0" {
        // Only a new, proof-gated command can release an explicitly unused draft.
        return Ok(Progress::Idle);
    }
    if kind == "STATEMENT"
        && statement::intent::is_review_intent(raw)
        && !super::storage::review_dispatch_enabled()
    {
        // Stop issuing interactive review jobs without consuming provider GCRA quota.
        return Ok(Progress::Idle);
    }
    // GCRA with burst one. Both the slot and the lease commit before network I/O.
    let interval = match profile {
        crate::engines::bank::BankProfile::VtbCbrFapi => 500,
        crate::engines::bank::BankProfile::Tbank => 1000,
        _ => 200,
    };
    let next = now.checked_add(interval).ok_or_else(|| invalid("clock"))?;
    let quota = db
        .execute(
            "INSERT INTO bnk_provider_quota (org_id,id,provider_code,next_ms) VALUES ($1,$2,$3,$4)
         ON CONFLICT(org_id,provider_code) DO UPDATE SET next_ms=excluded.next_ms
         WHERE bnk_provider_quota.next_ms <= $5",
            vec![
                org.into(),
                PaymentId::generate().as_str().into(),
                provider.into(),
                next.into(),
                now.into(),
            ],
        )
        .await?;
    if quota == 0 {
        return deadline(db, org, provider).await;
    }
    let expires = s("expires")?.parse().map_err(invalid)?;
    if stale && kind != "STATEMENT" {
        let op = if kind == "QR" {
            Operation::QrStatus(serde_json::from_str(raw).map_err(invalid)?)
        } else {
            Operation::DraftStatus(raw.into())
        };
        let next = super::job_recovery::reserve(db, org, &job, attempt, now).await?;
        return ready(op, lease, next);
    }
    if pending
        || Coordinator::after_lease(lease, lease.expected_generation, expires, now, None)
            == RefreshDecision::Refresh
    {
        if stale && db.execute(
            "UPDATE bnk_sync_job SET state='QUEUED' WHERE org_id=$1 AND id=$2 AND state='DISPATCHING'
             AND dispatch_fence=$3 AND dispatch_until_ms <= $4 AND job_kind='STATEMENT'",
            vec![org.into(),job.as_str().into(),attempt.into(),now.into()]).await? != 1 {
            return Ok(Progress::Idle);
        }
        generation
            .checked_add(1)
            .ok_or_else(|| invalid("generation"))?;
        let successor = fence.checked_add(1).ok_or_else(|| invalid("fence"))?;
        let until = now.checked_add(15_000).ok_or_else(|| invalid("clock"))?;
        let n = db.execute(
            "UPDATE bnk_connection SET refresh_pending=1, refresh_job_id=$5, refresh_lease_until_ms=$6, fencing_token_seq=$7
             WHERE org_id=$1 AND id=$2 AND token_generation=$3 AND fencing_token_seq=$4
             AND refresh_pending=$8 AND (refresh_pending=0 OR (refresh_job_id=$5 AND refresh_lease_until_ms <= $9))
             AND EXISTS (SELECT 1 FROM bnk_sync_job WHERE org_id=$1 AND connection_id=$2 AND id=$5 AND state='QUEUED')",
            vec![org.into(),connection.as_str().into(),generation.into(),fence.into(),job.as_str().into(),
                 until.into(), successor.into(), i64::from(pending).into(), now.into()]).await?;
        if n == 0 {
            return Ok(Progress::Idle);
        }
        lease.fencing_token_seq = successor.try_into().map_err(invalid)?;
        return ready(
            if pending {
                Operation::RefreshStatus
            } else {
                Operation::Refresh
            },
            lease,
            attempt,
        );
    }
    let op = match kind {
        "DRAFT" => payment_orders::operation(db, ctx, &job, raw).await?,
        "QR" => Operation::Qr(serde_json::from_str(raw).map_err(invalid)?),
        _ if statement::intent::is_review_intent(raw) => {
            let intent = statement::intent::parse_review_intent(raw)?;
            Operation::Poll(StatementPoll {
                account20: intent.account20,
                period: intent.period,
            })
        }
        _ if raw.starts_with('{') => Operation::Poll(serde_json::from_str(raw).map_err(invalid)?),
        _ => Operation::Statement(serde_json::from_str(raw).map_err(invalid)?),
    };
    let next = super::job_recovery::reserve(db, org, &job, attempt, now).await?;
    ready(op, lease, next)
}

pub(super) fn numbers(w: &Reservation) -> Result<(i64, i64), ProblemDetails> {
    Ok((
        i64::try_from(w.lease.expected_generation).map_err(invalid)?,
        i64::try_from(w.lease.fencing_token_seq).map_err(invalid)?,
    ))
}

pub(super) fn is_refresh(w: &Reservation) -> bool {
    matches!(w.operation, Operation::Refresh | Operation::RefreshStatus)
}

// Re-read under the same entity lock as claim. This also protects QR and draft
// completions whose job may have been dispatched under an older generation.
pub(super) async fn current(
    db: &mut impl TaxStorePort,
    org: &str,
    w: &Reservation,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    db.lock_entity(org, w.connection.as_str()).await?;
    let refresh = is_refresh(w);
    let Some(row) = optional_row(db,
        "SELECT j.request_key,CAST(c.token_generation AS TEXT) AS generation,CAST(c.fencing_token_seq AS TEXT) AS fence
         FROM bnk_connection c JOIN bnk_sync_job j ON j.org_id=c.org_id AND j.connection_id=c.id
         WHERE c.org_id=$1 AND c.id=$2 AND j.id=$3 AND c.provider_code=$4 AND c.proxyma_secret_ref=$5
         AND j.dispatch_fence=$8 AND ((NOT $6 AND c.refresh_pending=0 AND j.state='DISPATCHING' AND j.dispatch_until_ms>$7) OR
              ($6 AND j.state='QUEUED' AND c.refresh_pending=1 AND c.refresh_job_id=j.id AND c.refresh_lease_until_ms>$7))",
        vec![org.into(),w.connection.as_str().into(),w.job.as_str().into(),w.provider.as_str().into(),
             w.credential.as_str().into(),Param::Bool(refresh),now.into(),w.dispatch_fence.into()]).await? else {
        return Ok(None);
    };
    let value = |name| {
        row.get(name)
            .ok_or_else(|| invalid("lease"))?
            .parse()
            .map_err(invalid)
    };
    let lease = RefreshLease {
        expected_generation: value("generation")?,
        fencing_token_seq: value("fence")?,
    };
    if Coordinator::on_response(w.lease, lease) != RefreshDecision::Accept {
        return Ok(None);
    }
    Ok(row.get("request_key").cloned())
}

pub(super) async fn unauthorized(
    db: &mut impl statement::StatementStore,
    ctx: &TenantCtx,
    w: &Reservation,
    key: String,
    now: i64,
) -> Result<Progress, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let (generation, fence) = numbers(w)?;
    let changed = db.execute(
        "UPDATE bnk_connection SET expires_at_ms=0 WHERE org_id=$1 AND id=$2 AND token_generation=$3
         AND fencing_token_seq=$4 AND refresh_pending=0",
        vec![org.into(),w.connection.as_str().into(),generation.into(),fence.into()]).await?;
    if changed == 0 {
        return Ok(Progress::Idle);
    }
    if db
        .execute(
            "UPDATE bnk_sync_job SET state='QUEUED', dispatch_until_ms=0
         WHERE org_id=$1 AND id=$2 AND connection_id=$3 AND state='DISPATCHING' AND dispatch_fence=$4",
            vec![
                org.into(),
                w.job.as_str().into(),
                w.connection.as_str().into(),
                w.dispatch_fence.into(),
            ],
        )
        .await?
        != 1
    {
        return Err(invalid("dispatch"));
    }
    // A busy provider slot commits only the invalidation and requeue.
    claim(db, ctx, key, now, ClaimMode::Interactive).await
}

pub(super) async fn finish(
    db: &mut impl TaxStorePort,
    org: &str,
    w: &Reservation,
    reply: Reply,
    now: i64,
) -> Result<u64, ProblemDetails> {
    let (generation, fence) = numbers(w)?;
    let outcome = match (&w.operation, reply) {
        (Operation::Refresh, Reply::Rotated(rotation)) => RefreshOutcome::Confirmed(rotation),
        (Operation::RefreshStatus, Reply::Status(status))
            if status.org_id.as_str() == org
                && status.provider == w.provider
                && status.connection_id == w.connection
                && status.job_id == w.job
                && status.generation == w.lease.expected_generation
                && status.fence == w.lease.fencing_token_seq =>
        {
            status.outcome
        }
        _ => return Ok(0),
    };
    let (next, credential, expiry) = match outcome {
        RefreshOutcome::Confirmed(new) if new.expires_at_ms > now => (
            generation
                .checked_add(1)
                .ok_or_else(|| invalid("generation"))?,
            new.new_secret_ref,
            new.expires_at_ms,
        ),
        RefreshOutcome::Unused { fenced_through }
            if fenced_through.checked_add(1) == Some(w.lease.fencing_token_seq) =>
        {
            (generation, w.credential.clone(), 0)
        }
        _ => return Ok(0),
    };
    db.execute(
        "UPDATE bnk_connection SET token_generation=$1,proxyma_secret_ref=$2,expires_at_ms=$3,
         refresh_pending=0,refresh_job_id=NULL,refresh_lease_until_ms=NULL
         WHERE org_id=$4 AND id=$5 AND token_generation=$6 AND fencing_token_seq=$7
         AND refresh_pending=1 AND refresh_job_id=$8 AND refresh_lease_until_ms>$9",
        vec![
            next.into(),
            credential.as_str().into(),
            expiry.into(),
            org.into(),
            w.connection.as_str().into(),
            generation.into(),
            fence.into(),
            w.job.as_str().into(),
            now.into(),
        ],
    )
    .await
}

async fn deadline(
    db: &mut impl TaxStorePort,
    org: &str,
    provider: &str,
) -> Result<Progress, ProblemDetails> {
    let row = optional_row(db,
        "SELECT CAST(next_ms AS TEXT) AS due FROM bnk_provider_quota WHERE org_id=$1 AND provider_code=$2",
        vec![org.into(), provider.into()]).await?.ok_or_else(||invalid("missing provider quota"))?;
    Ok(Progress::WaitUntil(
        row.get("due")
            .ok_or_else(|| invalid("deadline"))?
            .parse()
            .map_err(invalid)?,
    ))
}

// Called only after current() validated the job, connection and both fences.
pub(super) async fn refused(
    db: &mut impl TaxStorePort,
    org: &str,
    w: &Reservation,
    delay: Option<i64>,
    now: i64,
) -> Result<Progress, ProblemDetails> {
    // Invalid/missing Retry-After backs off from 1s to 60s. Never shorten a later slot.
    let exponent = w.dispatch_fence.saturating_sub(1).clamp(0, 6);
    let fallback = (1000_i64 << exponent).min(60_000);
    let delay = delay.filter(|ms| *ms >= 0).unwrap_or(fallback);
    let until = now.checked_add(delay).ok_or_else(|| invalid("clock"))?;
    db.execute("UPDATE bnk_provider_quota SET next_ms=$3 WHERE org_id=$1 AND provider_code=$2 AND next_ms<$3",
        vec![org.into(),w.provider.as_str().into(),until.into()]).await?;
    // A refused lookup says nothing about the original effect. Drafts and single-use
    // credentials must also go through the journal before any new submission.
    if matches!(
        w.operation,
        Operation::Qr(_) | Operation::Poll(_) | Operation::Statement(_)
    ) && db
        .execute(
            "UPDATE bnk_sync_job SET state='QUEUED', dispatch_until_ms=0
            WHERE org_id=$1 AND id=$2 AND state='DISPATCHING' AND dispatch_fence=$3",
            vec![org.into(), w.job.as_str().into(), w.dispatch_fence.into()],
        )
        .await?
        != 1
    {
        return Err(invalid("refused dispatch"));
    }
    deadline(db, org, &w.provider).await
}
