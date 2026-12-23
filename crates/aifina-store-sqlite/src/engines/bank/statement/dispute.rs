//! Human dispute records for ambiguous matches, amount conflicts, and concurrent edits.
//!
//! Stored separately from `bnk_statement_tx` (zero movement mutation, append-only revisions)
//! so bank facts remain immutable and concurrent sessions receive field-level conflict diffs.
use super::{StatementStore, rows};
use crate::engines::bank::storage::{encode, invalid, optional_row};
use aifina_core::{ActorId, ActorKind, OrgId, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::RawBankStatementEntry;
use aifina_tax::ports::TaxStorePort;
use serde::{Deserialize, Serialize};
use serde_json::json;

const RECORD_KIND: &str = "STATEMENT_DISPUTE";
const KEY_PREFIX: &str = "dispute:";

/// Classification of the disputed statement item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DisputeKind {
    /// Partial unreferenced row colliding with multiple identical entries (Z113).
    AmbiguousMatch,
    /// Stable reference replayed with a conflicting amount (Z114).
    AmountConflict,
    /// Concurrent editing conflict across sessions (Z118).
    FieldEditConflict,
}

/// Current resolution status of a dispute record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DisputeStatus {
    Open,
    LinkedExisting,
    ConfirmedSeparate,
}

/// Explicit operator decision recorded without mutating the bank fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DisputeDecision {
    LeavePending,
    LinkExisting {
        target_tx_id: PrefixedUlid,
        bank_evidence_ref: String,
    },
    ConfirmSeparate {
        evidence_ref: String,
    },
}

/// Append-only audit revision preserving author, basis, time, and prior proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DisputeRevision {
    pub(crate) revision: u32,
    pub(crate) author_id: ActorId,
    pub(crate) role_id: String,
    pub(crate) reason: String,
    pub(crate) decided_at_ms: i64,
    pub(crate) decision: DisputeDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) proposed_article: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) proposed_amount_minor: Option<i64>,
}

/// Durable dispute record kept outside `bnk_statement_tx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DisputeRecord {
    pub(crate) record_kind: String,
    pub(crate) dispute_id: PaymentId,
    pub(crate) org_id: OrgId,
    pub(crate) connection_id: PaymentId,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) source_version: u64,
    pub(crate) kind: DisputeKind,
    pub(crate) status: DisputeStatus,
    pub(crate) bank_fact: RawBankStatementEntry,
    pub(crate) current_revision: u32,
    pub(crate) revisions: Vec<DisputeRevision>,
}

/// Parameters for applying a manual revision to an existing dispute.
pub(crate) struct DisputeUpdate {
    pub(crate) dispute_id: PaymentId,
    pub(crate) expected_source_version: u64,
    pub(crate) expected_revision: u32,
    pub(crate) decision: DisputeDecision,
    pub(crate) reason: String,
    pub(crate) proposed_article: Option<String>,
    pub(crate) proposed_amount_minor: Option<i64>,
    pub(crate) now_ms: i64,
    pub(crate) period_closed: bool,
    pub(crate) accept_enabled: bool,
}

fn storage_key(id: &PaymentId) -> String {
    format!("{KEY_PREFIX}{id}")
}

/// Open a dispute record separately from `bnk_statement_tx` (zero movements added).
pub(crate) async fn open_dispute(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    account_id: &PrefixedUlid,
    source_version: u64,
    kind: DisputeKind,
    bank_fact: RawBankStatementEntry,
) -> Result<DisputeRecord, ProblemDetails> {
    if bank_fact.amount.minor < 0 {
        return Err(invalid("dispute amount"));
    }
    let dispute_id = PaymentId::generate();
    let record = DisputeRecord {
        record_kind: RECORD_KIND.to_owned(),
        dispute_id: dispute_id.clone(),
        org_id: ctx.org_id.clone(),
        connection_id: connection_id.clone(),
        account_id: account_id.clone(),
        source_version,
        kind,
        status: DisputeStatus::Open,
        bank_fact,
        current_revision: 0,
        revisions: Vec::new(),
    };
    let encoded = encode(&record)?;
    // Persisted with state='DONE' so background bank sync workers never claim a dispute record.
    db.execute(
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
         VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
        vec![
            ctx.org_id.as_str().into(),
            dispute_id.as_str().into(),
            connection_id.as_str().into(),
            storage_key(&dispute_id).into(),
            encoded.into(),
        ],
    )
    .await?;
    Ok(record)
}

/// Read a dispute record strictly within `ctx.org_id`, hiding all data when access is revoked.
pub(crate) async fn read_dispute(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    dispute_id: &PaymentId,
    has_read_access: bool,
) -> Result<Option<DisputeRecord>, ProblemDetails> {
    if !has_read_access {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "dispute read access revoked",
        )
        .with_status(403));
    }
    let Some(row) = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=$1 AND id=$2 AND request_key=$3 AND job_kind='STATEMENT'",
        vec![
            ctx.org_id.as_str().into(),
            dispute_id.as_str().into(),
            storage_key(dispute_id).into(),
        ],
    )
    .await?
    else {
        return Ok(None);
    };
    let raw = row.get("request_jcs").ok_or_else(|| invalid("dispute"))?;
    let record: DisputeRecord = serde_json::from_str(raw).map_err(invalid)?;
    if record.record_kind != RECORD_KIND || record.org_id != ctx.org_id {
        return Ok(None);
    }
    Ok(Some(record))
}

/// Append a validated human decision while preserving immutable bank facts and prior revisions.
pub(crate) async fn apply_decision(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    upd: DisputeUpdate,
) -> Result<DisputeRecord, ProblemDetails> {
    if !upd.accept_enabled {
        return Err(ProblemDetails::from_code(
            "aifina.bank.dispute_acceptance_disabled",
            "dispute acceptance disabled; history remains readable",
        )
        .with_status(409));
    }
    if ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "human decision required for disputed statement row",
        )
        .with_status(403));
    }
    if upd.period_closed {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.period_closed",
            "closed period cannot be rewritten by a dispute decision",
        )
        .with_status(409));
    }
    if upd.reason.trim().is_empty() || upd.reason.len() > 1024 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "decision reason must be 1..=1024 bytes",
        )
        .with_status(422));
    }
    let org = ctx.org_id.as_str();
    db.lock(org, upd.dispute_id.as_str()).await?;
    let mut record = read_dispute(db, ctx, &upd.dispute_id, true)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.bank.dispute_not_found", "dispute record not found")
                .with_status(404)
        })?;
    if let Some(proposed) = upd.proposed_amount_minor
        && proposed != record.bank_fact.amount.minor
    {
        return Err(ProblemDetails::from_code(
            "aifina.bank.fact_immutable",
            json!({
                "field": "amountMinor",
                "bankValue": record.bank_fact.amount.minor,
                "proposedValue": proposed,
            })
            .to_string(),
        )
        .with_status(409));
    }
    if upd.expected_source_version != record.source_version
        || upd.expected_revision != record.current_revision
    {
        let last = record.revisions.last();
        return Err(ProblemDetails::from_code(
            "aifina.bank.dispute_version_conflict",
            json!({
                "expectedSourceVersion": upd.expected_source_version,
                "currentSourceVersion": record.source_version,
                "expectedRevision": upd.expected_revision,
                "currentRevision": record.current_revision,
                "lastAuthorId": last.map(|r| &r.author_id),
                "lastProposedArticle": last.and_then(|r| r.proposed_article.as_deref()),
                "incomingProposedArticle": upd.proposed_article,
                "bankAmountMinor": record.bank_fact.amount.minor,
            })
            .to_string(),
        )
        .with_status(409));
    }
    let next_status = match &upd.decision {
        DisputeDecision::LeavePending => DisputeStatus::Open,
        DisputeDecision::LinkExisting {
            target_tx_id,
            bank_evidence_ref,
        } => {
            if bank_evidence_ref.trim().is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "bank evidence reference is required to link existing occurrence",
                )
                .with_status(422));
            }
            let target = rows::load(
                db,
                ctx,
                "AND id=$2 AND account_id=$3",
                vec![
                    org.into(),
                    target_tx_id.as_str().into(),
                    record.account_id.as_str().into(),
                ],
            )
            .await?
            .pop()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.bank.dispute_target_missing",
                    "target statement occurrence not found in account scope",
                )
                .with_status(404)
            })?;
            if target.entry.amount != record.bank_fact.amount
                || target.entry.is_credit != record.bank_fact.is_credit
            {
                return Err(ProblemDetails::from_code(
                    "aifina.bank.amount_conflict",
                    json!({
                        "targetAmountMinor": target.entry.amount.minor,
                        "disputeAmountMinor": record.bank_fact.amount.minor,
                    })
                    .to_string(),
                )
                .with_status(409));
            }
            DisputeStatus::LinkedExisting
        }
        DisputeDecision::ConfirmSeparate { evidence_ref } => {
            if evidence_ref.trim().is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "independent evidence reference is required for separate operation",
                )
                .with_status(422));
            }
            DisputeStatus::ConfirmedSeparate
        }
    };
    let next_rev = record
        .current_revision
        .checked_add(1)
        .ok_or_else(|| invalid("revision overflow"))?;
    record.revisions.push(DisputeRevision {
        revision: next_rev,
        author_id: ctx.actor_id.clone(),
        role_id: ctx.active_role_id.clone(),
        reason: upd.reason,
        decided_at_ms: upd.now_ms,
        decision: upd.decision,
        proposed_article: upd.proposed_article,
        proposed_amount_minor: upd.proposed_amount_minor,
    });
    record.current_revision = next_rev;
    record.status = next_status;
    let encoded = encode(&record)?;
    let changed = db
        .execute(
            "UPDATE bnk_sync_job SET request_jcs=$1 WHERE org_id=$2 AND id=$3 AND request_key=$4",
            vec![
                encoded.into(),
                org.into(),
                upd.dispute_id.as_str().into(),
                storage_key(&upd.dispute_id).into(),
            ],
        )
        .await?;
    if changed != 1 {
        return Err(invalid("dispute update"));
    }
    Ok(record)
}

/// CQRS key for opening a dispute record outside `bnk_statement_tx`.
pub(crate) const OPEN_COMMAND: &str = "bank.statement.dispute.open";
/// CQRS key for recording an append-only human decision on a dispute.
pub(crate) const DECIDE_COMMAND: &str = "bank.statement.dispute.decide";
/// CQRS key for reading a dispute record within the caller's organization.
pub(crate) const READ_QUERY: &str = "bank.statement.dispute";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenRequest {
    connection_id: PaymentId,
    account_id: PrefixedUlid,
    source_version: u64,
    kind: DisputeKind,
    bank_fact: RawBankStatementEntry,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecideRequest {
    dispute_id: PaymentId,
    expected_source_version: u64,
    expected_revision: u32,
    decision: DisputeDecision,
    reason: String,
    #[serde(default)]
    proposed_article: Option<String>,
    #[serde(default)]
    proposed_amount_minor: Option<i64>,
    #[serde(default)]
    period_closed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadRequest {
    dispute_id: PaymentId,
}

/// Dispatch `bank.statement.dispute.open` from the shared bank storage router.
pub(crate) async fn open_command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: OpenRequest = serde_json::from_str(raw).map_err(invalid)?;
    let rec = open_dispute(
        db,
        ctx,
        &req.connection_id,
        &req.account_id,
        req.source_version,
        req.kind,
        req.bank_fact,
    )
    .await?;
    encode(&rec)
}

/// Dispatch `bank.statement.dispute.decide` from the shared bank storage router.
pub(crate) async fn decide_command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    let req: DecideRequest = serde_json::from_str(raw).map_err(invalid)?;
    let rec = apply_decision(
        db,
        ctx,
        DisputeUpdate {
            dispute_id: req.dispute_id,
            expected_source_version: req.expected_source_version,
            expected_revision: req.expected_revision,
            decision: req.decision,
            reason: req.reason,
            proposed_article: req.proposed_article,
            proposed_amount_minor: req.proposed_amount_minor,
            now_ms,
            period_closed: req.period_closed,
            accept_enabled: true,
        },
    )
    .await?;
    encode(&rec)
}

/// Dispatch `bank.statement.dispute` from the shared bank storage router.
pub(crate) async fn read_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: ReadRequest = serde_json::from_str(raw).map_err(invalid)?;
    match read_dispute(db, ctx, &req.dispute_id, true).await? {
        Some(rec) => encode(&rec),
        None => Ok("null".into()),
    }
}

#[cfg(test)]
#[path = "dispute_tests.rs"]
mod tests;
