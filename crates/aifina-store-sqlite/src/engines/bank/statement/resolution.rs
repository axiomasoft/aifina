//! Human review never changes the bank facts or posts a payment.
use super::{StatementStore, encode, invalid, rows};
use aifina_core::{ActorKind, PaymentId, ProblemDetails, TenantCtx};
use aifina_treasury::adapters::sql::treasury_shield::check_debit;
use serde::Deserialize;
use serde_json::json;

pub(in crate::engines::bank) use aifina_treasury::adapters::bank::RESOLVE_INCIDENT as COMMAND;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Review {
    incident_id: PaymentId,
    statement_tx_id: PaymentId,
    // An exported order, never a caller-supplied corrected purpose or amount.
    evidence_ref: PaymentId,
    reason: String,
}

pub(in crate::engines::bank) async fn resolve<S: StatementStore>(
    db: &mut S,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    if ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Human review required",
        )
        .with_status(403));
    }
    let review: Review = serde_json::from_str(raw).map_err(invalid)?;
    if review.reason.trim().is_empty() || review.reason.len() > 1024 {
        return Err(invalid("review reason"));
    }
    let org = ctx.org_id.as_str();
    let tx = review.statement_tx_id.as_str();
    let incident = review.incident_id.as_str();
    let args = || vec![org.into(), incident.into(), tx.into()];
    let conflict = || {
        ProblemDetails::from_code(
            "aifina.bank.shield_incident_conflict",
            "No matching open incident",
        )
        .with_status(409)
    };
    let binding = db
        .rows(
            "SELECT t.account_id FROM treasury_shield_incident i
         JOIN bnk_statement_tx t ON t.org_id=i.org_id AND t.id=i.statement_tx_id
         WHERE i.org_id=$1 AND i.id=$2 AND i.statement_tx_id=$3 AND i.status='OPEN'",
            args(),
        )
        .await?
        .pop()
        .ok_or_else(conflict)?;
    // Merge and categorization take the account lock first. Read the actual
    // bank facts and recheck OPEN only once the writer owns all three locks.
    let account = &binding["account_id"];
    for key in [account.as_str(), tx, incident] {
        db.lock(org, key).await?;
    }
    let row = rows::load(
        db,
        ctx,
        "AND id=$2 AND account_id=$3 AND status='POSTED_SETTLED'
         AND NOT is_credit AND journal_entry_id IS NULL",
        vec![org.into(), tx.into(), account.as_str().into()],
    )
    .await?
    .pop()
    .ok_or_else(conflict)?;
    let original = db
        .rows(
            "SELECT i.reason FROM treasury_shield_incident i
         WHERE i.org_id=$1 AND i.id=$2 AND i.statement_tx_id=$3 AND i.status='OPEN'
         AND EXISTS(SELECT 1 FROM procurement_contract p
                    WHERE p.org_id=i.org_id AND p.tenant_id=$4 AND p.account_id=$5)",
            vec![
                org.into(),
                incident.into(),
                tx.into(),
                ctx.tenant_id.as_str().into(),
                account.as_str().into(),
            ],
        )
        .await?
        .pop()
        .ok_or_else(conflict)?;
    check_debit(
        db,
        ctx,
        S::BANK_LEDGER_ACCOUNT,
        account,
        tx,
        &row.entry,
        Some(&review.evidence_ref),
    )
    .await?;
    let changed = db
        .execute(
            "UPDATE treasury_shield_incident SET status='RESOLVED'
         WHERE org_id=$1 AND id=$2 AND statement_tx_id=$3 AND status='OPEN'",
            args(),
        )
        .await?;
    if changed != 1 {
        return Err(conflict());
    }
    encode(&json!({
        "aggregateId":incident, "incidentId":incident, "statementTxId":tx,
        "evidenceRef":review.evidence_ref, "reason":review.reason,
        "originalReason":original["reason"], "actorId":ctx.actor_id,
        "reviewedAtMs":now, "status":"RESOLVED"
    }))
}
