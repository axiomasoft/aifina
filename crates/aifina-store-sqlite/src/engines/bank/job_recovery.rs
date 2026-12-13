//! Keyset scan and attempt CAS inside the host's fenced writer transaction.
use super::storage::invalid;
use aifina_core::{PaymentId, ProblemDetails};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::sync_worker::{PAGE_SIZE, Progress, Reservation};

pub(super) async fn scan(
    db: &mut impl TaxStorePort,
    org: &str,
    after: Option<PaymentId>,
    now: i64,
) -> Result<Progress, ProblemDetails> {
    let rows = db.rows(
        "SELECT j.id,j.request_key FROM bnk_sync_job j JOIN bnk_connection c
         ON j.org_id=c.org_id AND j.connection_id=c.id
         WHERE j.org_id=$1 AND j.id>$2 AND (
           (j.state='QUEUED' AND ((c.refresh_pending=1 AND c.refresh_job_id=j.id AND c.refresh_lease_until_ms <= $3)
               OR (c.refresh_pending=0 AND j.job_kind<>'DRAFT')))
           OR (j.state='DISPATCHING' AND c.refresh_pending=0 AND j.dispatch_until_ms <= $3))
         ORDER BY j.id LIMIT $4",
        vec![org.into(),after.as_ref().map_or("", PaymentId::as_str).into(),now.into(),
             i64::try_from(PAGE_SIZE).map_err(invalid)?.into()]).await?;
    rows.into_iter()
        .map(|mut row| {
            let id = row
                .remove("id")
                .ok_or_else(|| invalid("job"))?
                .parse()
                .map_err(invalid)?;
            Ok((
                id,
                row.remove("request_key")
                    .ok_or_else(|| invalid("request"))?,
            ))
        })
        .collect::<Result<_, _>>()
        .map(Progress::Page)
}

pub(super) async fn reserve(
    db: &mut impl TaxStorePort,
    org: &str,
    job: &PaymentId,
    attempt: i64,
    now: i64,
) -> Result<i64, ProblemDetails> {
    let next = attempt.checked_add(1).ok_or_else(|| invalid("attempt"))?;
    let until = now.checked_add(15_000).ok_or_else(|| invalid("deadline"))?;
    if db
        .execute(
            "UPDATE bnk_sync_job SET state='DISPATCHING', dispatch_fence=$4, dispatch_until_ms=$5
         WHERE org_id=$1 AND id=$2 AND dispatch_fence=$3 AND
         (state='QUEUED' OR (state='DISPATCHING' AND dispatch_until_ms <= $6))",
            vec![
                org.into(),
                job.as_str().into(),
                attempt.into(),
                next.into(),
                until.into(),
                now.into(),
            ],
        )
        .await?
        != 1
    {
        return Err(invalid("attempt"));
    }
    Ok(next)
}

// Keep the original job identity. A new interactive command must have a factor
// issued strictly after this confirmation before any further upload.
pub(super) async fn unused(
    db: &mut impl TaxStorePort,
    org: &str,
    work: &Reservation,
    now: i64,
) -> Result<u64, ProblemDetails> {
    db.execute(
        "UPDATE bnk_sync_job SET state='QUEUED', dispatch_until_ms=$4
         WHERE org_id=$1 AND id=$2 AND dispatch_fence=$3 AND state='DISPATCHING' AND job_kind='DRAFT'",
        vec![org.into(),work.job.as_str().into(),work.dispatch_fence.into(),now.into()]
    ).await
}
