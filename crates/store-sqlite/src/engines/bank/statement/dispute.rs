//! Human dispute records for ambiguous matches, amount conflicts, and concurrent edits.
//!
//! Stored separately from `bnk_statement_tx` (zero movement mutation, append-only revisions)
//! so bank facts remain immutable, bound to verified server-stored staged source lines,
//! protected by real persona ability checks and `fin_period_lock`, and serialized with
//! canonical decimal-string [`WireMoney`] amounts.
use super::{StatementStore, intent, rows, stage};
use crate::engines::bank::storage::{dispute_accept_enabled, encode, invalid, optional_row};
use aifina_authz::{PersonaId, ability_catalog::lookup_ability};
use aifina_core::{
    ActorId, ActorKind, OrgId, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney,
};
use aifina_ports::RawBankStatementEntry;
use serde::{Deserialize, Serialize};
use serde_json::json;
use aifina_tax::ports::TaxStorePort;

const RECORD_KIND: &str = "STATEMENT_DISPUTE";
const KEY_PREFIX: &str = "dispute:";

/// CQRS keys registered in [`aifina_treasury::adapters::bank`].
pub(crate) use aifina_treasury::adapters::bank::statement::{
    DISPUTE_DECIDE as DECIDE_COMMAND, DISPUTE_OPEN as OPEN_COMMAND, DISPUTE_READ as READ_QUERY,
};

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
#[serde(
    tag = "kind",
    rename_all = "SCREAMING_SNAKE_CASE",
    rename_all_fields = "camelCase"
)]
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
    pub(crate) proposed_amount: Option<WireMoney>,
}

/// Durable dispute record kept outside `bnk_statement_tx` and bound to a staged source line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DisputeRecord {
    pub(crate) record_kind: String,
    pub(crate) dispute_id: PaymentId,
    pub(crate) org_id: OrgId,
    pub(crate) connection_id: PaymentId,
    pub(crate) account_id: PrefixedUlid,
    pub(crate) account20: String,
    pub(crate) source_intent_key: String,
    pub(crate) source_attempt_id: PaymentId,
    pub(crate) source_line_index: u32,
    pub(crate) source_version: u64,
    pub(crate) kind: DisputeKind,
    pub(crate) status: DisputeStatus,
    pub(crate) bank_fact: RawBankStatementEntry,
    pub(crate) current_revision: u32,
    pub(crate) revisions: Vec<DisputeRevision>,
}

/// Server-resolved source line metadata proving a dispute links to a real staged item.
pub(crate) struct VerifiedSourceLine {
    pub(crate) connection_id: PaymentId,
    pub(crate) account20: String,
    pub(crate) attempt_id: PaymentId,
    pub(crate) source_version: u64,
    pub(crate) bank_fact: RawBankStatementEntry,
}

/// Parameters for applying a manual revision to an existing dispute.
pub(crate) struct DisputeUpdate {
    pub(crate) dispute_id: PaymentId,
    pub(crate) expected_source_version: u64,
    pub(crate) expected_revision: u32,
    pub(crate) decision: DisputeDecision,
    pub(crate) reason: String,
    pub(crate) proposed_article: Option<String>,
    pub(crate) proposed_amount: Option<WireMoney>,
    pub(crate) now_ms: i64,
}

fn storage_key(id: &PaymentId) -> String {
    format!("{KEY_PREFIX}{id}")
}

fn denied(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", detail.into()).with_status(403)
}

pub(super) fn require_ability(
    ctx: &TenantCtx,
    ability: &str,
    require_human: bool,
) -> Result<(), ProblemDetails> {
    if require_human && ctx.actor_kind != ActorKind::Human {
        return Err(denied("human decision required for disputed statement row"));
    }
    let Some(persona) = PersonaId::parse(&ctx.active_role_id) else {
        return Err(denied(format!(
            "active role '{}' lacks {ability}",
            ctx.active_role_id
        )));
    };
    let spec = persona.spec();
    let allowed =
        lookup_ability(ability).is_some_and(|a| spec.ability_mask.contains_bit(a.bit_index));
    if !allowed {
        return Err(denied(format!(
            "active role '{}' lacks {ability}",
            ctx.active_role_id
        )));
    }
    Ok(())
}

pub(super) async fn check_period_open(
    db: &mut impl TaxStorePort,
    org: &str,
    booking_date: aifina_core::BusinessDate,
) -> Result<(), ProblemDetails> {
    let period_id = format!(
        "{:04}-{:02}",
        booking_date.inner().year(),
        booking_date.inner().month()
    );
    let row = optional_row(
        db,
        "SELECT lock_status FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND period_id=$2",
        vec![org.into(), period_id.as_str().into()],
    )
    .await?;
    if let Some(status) = row.and_then(|r| r.get("lock_status").cloned())
        && status != "OPEN"
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.period_closed",
            format!("RSBU period {period_id} is {status}; closed period cannot be rewritten"),
        )
        .with_status(409));
    }
    Ok(())
}

/// Resolve and verify the authoritative bank fact from a staged file or worker reply.
/// Clients cannot forge `bank_fact`, `account_id`, `connection_id`, or `source_version`.
pub(crate) async fn load_verified_source_line(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    source_intent_key: &str,
    account_id: &PrefixedUlid,
    line_index: u32,
    expected_source_version: u64,
) -> Result<VerifiedSourceLine, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let acct = optional_row(
        db,
        "SELECT connection_id, account_20 FROM bnk_account WHERE org_id=$1 AND id=$2",
        vec![org.into(), account_id.as_str().into()],
    )
    .await?
    .ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.bank.source_account_mismatch",
            "account does not belong to caller organization",
        )
        .with_status(403)
    })?;
    let acct_conn: PaymentId = acct
        .get("connection_id")
        .ok_or_else(|| invalid("connection_id"))?
        .parse()
        .map_err(invalid)?;
    let acct20 = acct
        .get("account_20")
        .ok_or_else(|| invalid("account_20"))?
        .clone();
    let idx = usize::try_from(line_index).map_err(invalid)?;

    // 1. Check staged file preview records (`stage:{intent_key}`).
    if let Some(staged) = stage::load_staged_file(db, ctx, source_intent_key).await? {
        if staged.connection_id != acct_conn {
            return Err(ProblemDetails::from_code(
                "aifina.bank.source_account_mismatch",
                "account connection does not match staged file connection",
            )
            .with_status(409));
        }
        if staged.source_version != expected_source_version {
            return Err(ProblemDetails::from_code(
                "aifina.bank.source_version_mismatch",
                json!({
                    "expectedSourceVersion": expected_source_version,
                    "currentSourceVersion": staged.source_version,
                })
                .to_string(),
            )
            .with_status(409));
        }
        let batch = staged
            .raw_batches
            .iter()
            .find(|b| b.account20 == acct20)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.bank.source_line_not_found",
                    "account not present in staged source",
                )
                .with_status(404)
            })?;
        let fact = batch.entries.get(idx).cloned().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.bank.source_line_not_found",
                "source line index out of range",
            )
            .with_status(404)
        })?;
        return Ok(VerifiedSourceLine {
            connection_id: staged.connection_id,
            account20: acct20,
            attempt_id: staged.attempt_id,
            source_version: staged.source_version,
            bank_fact: fact,
        });
    }

    // 2. Check staged review-mode worker replies (`request_key = source_intent_key`).
    let Some(row) = optional_row(
        db,
        "SELECT id, connection_id, request_jcs FROM bnk_sync_job WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![org.into(), source_intent_key.into()],
    )
    .await?
    else {
        return Err(ProblemDetails::from_code(
            "aifina.bank.source_not_found",
            "staged source attempt not found in organization scope",
        )
        .with_status(404));
    };
    let raw = row
        .get("request_jcs")
        .ok_or_else(|| invalid("request_jcs"))?;
    let Some(reply) = intent::parse_staged_reply(raw) else {
        return Err(ProblemDetails::from_code(
            "aifina.bank.source_not_found",
            "referenced job has no staged bank batch",
        )
        .with_status(404));
    };
    let row_conn: PaymentId = row
        .get("connection_id")
        .ok_or_else(|| invalid("connection_id"))?
        .parse()
        .map_err(invalid)?;
    if row_conn != acct_conn {
        return Err(ProblemDetails::from_code(
            "aifina.bank.source_account_mismatch",
            "account connection does not match staged worker reply",
        )
        .with_status(409));
    }
    let src_ver = reply.batch_version.unwrap_or(intent::INITIAL_BATCH_VERSION);
    if src_ver != expected_source_version {
        return Err(ProblemDetails::from_code(
            "aifina.bank.source_version_mismatch",
            json!({
                "expectedSourceVersion": expected_source_version,
                "currentSourceVersion": src_ver,
            })
            .to_string(),
        )
        .with_status(409));
    }
    let batch = reply.raw_batch.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.bank.source_line_not_found",
            "staged worker reply lacks original batch entries",
        )
        .with_status(404)
    })?;
    if batch.account20 != acct20 {
        return Err(ProblemDetails::from_code(
            "aifina.bank.source_account_mismatch",
            "account20 does not match staged worker batch",
        )
        .with_status(409));
    }
    let fact = batch.entries.get(idx).cloned().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.bank.source_line_not_found",
            "source line index out of range",
        )
        .with_status(404)
    })?;
    Ok(VerifiedSourceLine {
        connection_id: row_conn,
        account20: acct20,
        attempt_id: reply.attempt.attempt_id,
        source_version: src_ver,
        bank_fact: fact,
    })
}

/// Open a dispute record bound to a verified server-stored staged source line.
pub(crate) async fn open_dispute(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    source_intent_key: &str,
    account_id: &PrefixedUlid,
    line_index: u32,
    expected_source_version: u64,
    kind: DisputeKind,
) -> Result<DisputeRecord, ProblemDetails> {
    require_ability(ctx, "bank.statement.import_match", true)?;
    let verified = load_verified_source_line(
        db,
        ctx,
        source_intent_key,
        account_id,
        line_index,
        expected_source_version,
    )
    .await?;
    if verified.bank_fact.amount.minor < 0 {
        return Err(invalid("dispute amount"));
    }
    let dispute_id = PaymentId::generate();
    let record = DisputeRecord {
        record_kind: RECORD_KIND.to_owned(),
        dispute_id: dispute_id.clone(),
        org_id: ctx.org_id.clone(),
        connection_id: verified.connection_id.clone(),
        account_id: account_id.clone(),
        account20: verified.account20,
        source_intent_key: source_intent_key.to_owned(),
        source_attempt_id: verified.attempt_id,
        source_line_index: line_index,
        source_version: verified.source_version,
        kind,
        status: DisputeStatus::Open,
        bank_fact: verified.bank_fact,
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
            verified.connection_id.as_str().into(),
            storage_key(&dispute_id).into(),
            encoded.into(),
        ],
    )
    .await?;
    Ok(record)
}

/// Read a dispute record strictly within `ctx.org_id` and caller RBAC ability.
pub(crate) async fn read_dispute(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    dispute_id: &PaymentId,
) -> Result<Option<DisputeRecord>, ProblemDetails> {
    require_ability(ctx, "bank.statement.read", false)?;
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

/// Append a validated human decision while preserving immutable bank facts,
/// checking server-side `fin_period_lock`, and surfacing field-level diffs on conflicts.
pub(crate) async fn apply_decision(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    upd: DisputeUpdate,
) -> Result<DisputeRecord, ProblemDetails> {
    if !dispute_accept_enabled() {
        return Err(ProblemDetails::from_code(
            "aifina.bank.dispute_acceptance_disabled",
            "dispute acceptance disabled; history remains readable",
        )
        .with_status(409));
    }
    require_ability(ctx, "bank.statement.post", true)?;
    if upd.reason.trim().is_empty() || upd.reason.len() > 1024 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "decision reason must be 1..=1024 bytes",
        )
        .with_status(422));
    }
    let org = ctx.org_id.as_str();
    db.lock(org, upd.dispute_id.as_str()).await?;
    let mut record = read_dispute(db, ctx, &upd.dispute_id)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.bank.dispute_not_found", "dispute record not found")
                .with_status(404)
        })?;
    check_period_open(db, org, record.bank_fact.booking_date).await?;

    let bank_wire = WireMoney::from(record.bank_fact.amount);
    let amount_changed = upd.proposed_amount.is_some_and(|p| p != bank_wire);

    // DSP-04: Surface the full field-level comparison when competing revisions collide,
    // even when the stale request also attempted to change the bank amount.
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
                "lastRoleId": last.map(|r| r.role_id.as_str()),
                "lastProposedArticle": last.and_then(|r| r.proposed_article.as_deref()),
                "incomingProposedArticle": upd.proposed_article,
                "bankAmount": bank_wire,
                "proposedAmount": upd.proposed_amount,
                "amountChanged": amount_changed,
                "factImmutable": true,
            })
            .to_string(),
        )
        .with_status(409));
    }
    if amount_changed {
        return Err(ProblemDetails::from_code(
            "aifina.bank.fact_immutable",
            json!({
                "field": "amount",
                "bankValue": bank_wire,
                "proposedValue": upd.proposed_amount,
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
                        "targetAmount": WireMoney::from(target.entry.amount),
                        "disputeAmount": bank_wire,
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
        proposed_amount: upd.proposed_amount,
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenRequest {
    source_intent_key: String,
    account_id: PrefixedUlid,
    line_index: u32,
    expected_source_version: u64,
    kind: DisputeKind,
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
    proposed_amount: Option<WireMoney>,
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
        &req.source_intent_key,
        &req.account_id,
        req.line_index,
        req.expected_source_version,
        req.kind,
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
            proposed_amount: req.proposed_amount,
            now_ms,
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
    match read_dispute(db, ctx, &req.dispute_id).await? {
        Some(rec) => encode(&rec),
        None => Ok("null".into()),
    }
}

#[cfg(test)]
#[path = "dispute_tests.rs"]
mod tests;
