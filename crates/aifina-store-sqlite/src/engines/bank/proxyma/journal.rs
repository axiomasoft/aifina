//! Side-effect recovery uses only authenticated journal evidence, never a new submission.
use super::*;
use aifina_core::PaymentId;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Evidence {
    org_id: OrgId,
    provider: String,
    connection_id: PaymentId,
    job_id: PaymentId,
    fence: i64,
    outcome: Outcome,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
enum Outcome {
    Draft {
        receipt: BankDraftUploadReceipt,
    },
    Qr {
        ticket: QrRegistration,
    },
    Unused {
        #[serde(rename = "fencedThrough")]
        fenced_through: i64,
    },
    Unknown,
}

impl Connector<'_> {
    pub(super) async fn status(&self) -> Result<Reply, ProblemDetails> {
        self.draft_url()?;
        let w = self.work;
        let op = if matches!(w.operation, Operation::DraftStatus(_)) {
            "draft.status"
        } else {
            "qr.status"
        };
        let data = serde_json::json!({"orgId":self.ctx.org_id, "jobId":w.job,
            "requestKey":w.job,"fence":w.dispatch_fence});
        let response = self.call(op, &data).await?;
        if let Some(reply) = refusal::limited(&response, self.now) {
            return Ok(reply);
        }
        let ack: Evidence = decode(&response)?;
        if ack.org_id != self.ctx.org_id
            || ack.provider != w.provider
            || ack.connection_id != w.connection
            || ack.job_id != w.job
            || ack.fence != w.dispatch_fence
        {
            return Err(upstream());
        }
        match (&w.operation, ack.outcome) {
            (Operation::DraftStatus(_), Outcome::Draft { receipt }) => {
                validate_receipt(&receipt)?;
                Ok(Reply::Draft(receipt))
            }
            (Operation::DraftStatus(_), Outcome::Unused { fenced_through })
                if fenced_through.checked_add(1) == Some(w.dispatch_fence) =>
            {
                Ok(Reply::UnusedDraft)
            }
            (Operation::QrStatus(q), Outcome::Qr { ticket }) => ticket
                .into_ticket(q.amount, self.now / 1000)
                .map(Reply::Ticket)
                .map_err(|_| upstream()),
            _ => Err(upstream()),
        }
    }
}
