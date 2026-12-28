//! Confirmed atomic batch posting for queued bank statement drafts (B55b: Z146, Z147).
//!
//! Dispatched via `CommandBus` (`bank.statements.posting_batch.post`, requiring `doc.primary.post`)
//! and `SemanticQuery` (`bank.statements.posting_batch.status`, requiring `bank.statement.read`).
//! Binds the exact list of `(txId, draftId, expectedRevision, accountCode)` via canonical RFC 8785
//! JCS digest, wraps each document's journal group, seal verification, draft status, and batch row
//! outcome inside a `SAVEPOINT`, enforces live database authority and `policy_epoch` checks before
//! every row (stopping cleanly on revocation or closed periods without partial effects), and
//! reconciles already-committed rows on resume. Never creates bank payment orders.
use super::{
    StatementStore, draft,
    posting_queue::{self, QueueItemStatus},
    selection_review::{CurrencyBucketTotals, bucket_totals, conflict, forbidden},
};
use crate::engines::bank::storage::{encode, invalid, optional_row};
use aifina_authz::{PersonaId, ability_catalog::lookup_ability};
use aifina_docs::storage::{
    posting_batch::{
        BatchRowOutcome, ConfirmedDocEntry, ConfirmedPostingBatch, compute_batch_digest,
        is_period_lock_error, require_document_post_ability,
    },
    require_sealed_group,
};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PaymentId, PrefixedUlid, ProblemDetails,
    QtyMicro, TenantCtx, jcs_sha256_hex,
};
use aifina_ledger::domain::{
    coa::{BookScope, LegInput, LegSide},
    journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use aifina_tax::ports::TaxStorePort;

const BATCH_PREFIX: &str = "post_batch:";
const BATCH_RECORD_KIND: &str = "STATEMENT_POSTING_BATCH";
/// Command key for posting an explicitly confirmed list of queued statement drafts.
pub use aifina_treasury::adapters::bank::statement::POSTING_BATCH_POST as POSTING_BATCH_COMMAND;
/// Query key for reading confirmed batch posting status and per-row history.
pub use aifina_treasury::adapters::bank::statement::POSTING_BATCH_STATUS as READ_POSTING_BATCH_QUERY;
/// Contract version emitted by confirmed batch posting records.
pub const POSTING_BATCH_VERSION: u32 = 1;

/// One exact document revision confirmed by the accountant for posting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmedQueueItem {
    /// Source bank statement transaction identifier.
    pub tx_id: PrefixedUlid,
    /// Linked accounting draft identifier.
    pub draft_id: DocumentId,
    /// Exact draft revision confirmed before posting.
    pub expected_revision: i64,
    /// Target offset ledger account code.
    pub account_code: String,
    /// Per-document idempotency attempt key.
    pub attempt_key: String,
}

/// Request to execute or resume a confirmed batch posting run.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostConfirmedBatchRequest {
    /// Batch-level idempotency intent key.
    pub intent_key: String,
    /// Source B55a posting queue intent key.
    pub queue_intent_key: String,
    /// Optional prior batch intent key referenced by a corrective confirmation.
    #[serde(default)]
    pub prior_batch_intent_key: Option<String>,
    /// Exact confirmed documents and revisions.
    pub confirmed_items: Vec<ConfirmedQueueItem>,
    /// Canonical JCS SHA-256 digest over `(version, org_id, queue_intent_key, items)`.
    pub confirmed_digest: String,
    /// Rollback switch; `Some(false)` halts execution while keeping history readable.
    #[serde(default)]
    pub posting_enabled: Option<bool>,
    /// Deterministic timestamp in Unix milliseconds.
    pub posted_at_ms: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadBatchStatusRequest {
    intent_key: String,
}

/// Durable per-row state inside a confirmed posting batch record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostingBatchRow {
    /// Source bank statement transaction identifier.
    pub tx_id: PrefixedUlid,
    /// Linked accounting draft identifier.
    pub draft_id: DocumentId,
    /// Confirmed draft revision.
    pub expected_revision: i64,
    /// Target offset ledger account code.
    pub account_code: String,
    /// Per-document idempotency attempt key.
    pub attempt_key: String,
    /// Economic posting date (`YYYY-MM-DD`).
    pub posting_date: String,
    /// Amount in minor units as a decimal string.
    pub amount_minor: String,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Direction (`true` inflow / credit, `false` outflow / debit).
    pub is_credit: bool,
    /// Durable outcome for this row.
    pub outcome: BatchRowOutcome,
}

/// Durable confirmed batch posting record stored in `bnk_sync_job`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostingBatchRecord {
    /// Record discriminator stored inside `bnk_sync_job.request_jcs`.
    pub record_kind: String,
    /// Contract version.
    pub version: u32,
    /// Owning organization identifier.
    pub org_id: String,
    /// Bank connection owning the source statement rows.
    pub connection_id: PaymentId,
    /// Batch intent key.
    pub intent_key: String,
    /// Source B55a posting queue intent key.
    pub queue_intent_key: String,
    /// Optional prior batch intent key referenced by a corrective confirmation.
    pub prior_batch_intent_key: Option<String>,
    /// Request digest checked on replay.
    pub request_digest: String,
    /// Confirmed canonical digest.
    pub confirmed_digest: String,
    /// Submitting actor identifier.
    pub actor_id: String,
    /// Active role identifier when recorded.
    pub role_id: String,
    /// Minimum policy epoch required to read or resume this batch.
    pub policy_epoch: u64,
    /// Monotonic version bumped on every durably persisted row transition.
    pub last_confirmed_version: u64,
    /// Deterministic timestamp in Unix milliseconds.
    pub posted_at_ms: i64,
    /// Error code recorded when halted mid-batch.
    pub stopped_reason: Option<String>,
    /// Per-row outcomes.
    pub rows: Vec<PostingBatchRow>,
    /// Count of committed sealed journal groups.
    pub posted_group_count: usize,
    /// Count of refused rows (closed period, drift, or failure).
    pub refused_count: usize,
    /// Count of open or revoked-pending rows.
    pub open_count: usize,
    /// Posted totals grouped by currency.
    pub posted_by_currency: BTreeMap<String, CurrencyBucketTotals>,
    /// Number of bank payment orders created by this batch (always `0`).
    pub payment_orders_created: usize,
    /// `true` when returned from an idempotent replay.
    pub replayed: bool,
}

fn batch_key(intent_key: &str) -> String {
    format!("{BATCH_PREFIX}{intent_key}")
}

fn revoked(detail: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_revoked", detail.to_string()).with_status(403)
}

fn check_posting_enabled(enabled: Option<bool>) -> Result<(), ProblemDetails> {
    if enabled == Some(false) {
        return Err(ProblemDetails::from_code(
            "aifina.bank.posting_batch_disabled",
            "Confirmed posting batch handler is stopped; posted groups and history remain readable",
        )
        .with_status(409));
    }
    Ok(())
}

fn require_read_ability(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    let Some(persona) = PersonaId::parse(&ctx.active_role_id) else {
        return Err(forbidden("Active role cannot read posting batch history"));
    };
    let spec = persona.spec();
    let allowed = lookup_ability("bank.statement.read")
        .is_some_and(|a| spec.ability_mask.contains_bit(a.bit_index));
    if !allowed {
        return Err(forbidden("Active role lacks bank.statement.read"));
    }
    Ok(())
}

async fn load_org_fence(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<String, ProblemDetails> {
    let row = optional_row(
        db,
        "SELECT write_fence_state, CAST(placement_epoch AS TEXT) AS placement_epoch
         FROM core_organization
         WHERE id=$1 AND (tenant_account_id=$2 OR tenant_account_id IS NULL)",
        vec![ctx.org_id.as_str().into(), ctx.tenant_id.as_str().into()],
    )
    .await?
    .ok_or_else(|| revoked("Organization inaccessible or revoked"))?;
    let state = row
        .get("write_fence_state")
        .ok_or_else(|| revoked("Organization write_fence_state missing"))?;
    if state != "ACTIVE" {
        return Err(revoked(format!("Organization write fence is {state}")));
    }
    row.get("placement_epoch")
        .cloned()
        .ok_or_else(|| revoked("Organization placement_epoch missing"))
}

async fn verify_org_accessible(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<(), ProblemDetails> {
    let row = optional_row(
        db,
        "SELECT id FROM core_organization
         WHERE id=$1 AND (tenant_account_id=$2 OR tenant_account_id IS NULL)",
        vec![ctx.org_id.as_str().into(), ctx.tenant_id.as_str().into()],
    )
    .await?;
    if row.is_none() {
        return Err(forbidden("Organization is outside caller tenant scope"));
    }
    Ok(())
}

async fn verify_live_row_authority(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    tx_id: &PrefixedUlid,
    initial_placement_epoch: &str,
    intent_key: &str,
) -> Result<(), ProblemDetails> {
    require_document_post_ability(ctx, true)?;
    let current_epoch = load_org_fence(db, ctx).await?;
    if current_epoch != initial_placement_epoch {
        return Err(revoked("Organization placement epoch changed mid-batch"));
    }
    let tx_ok = optional_row(
        db,
        "SELECT t.id
         FROM bnk_statement_tx t
         JOIN bnk_account a ON a.org_id=t.org_id AND a.id=t.account_id
         JOIN bnk_connection c ON c.org_id=a.org_id AND c.id=a.connection_id
         WHERE t.org_id=$1 AND t.id=$2 AND a.connection_id=$3",
        vec![
            ctx.org_id.as_str().into(),
            tx_id.as_str().into(),
            connection_id.as_str().into(),
        ],
    )
    .await?;
    if tx_ok.is_none() {
        return Err(revoked(
            "Statement account or bank connection access revoked mid-batch",
        ));
    }
    if let Some(latest) = load_batch_raw(db, ctx.org_id.as_str(), intent_key).await?
        && ctx.policy_epoch < latest.policy_epoch
    {
        return Err(revoked(
            "Posting batch was resumed under a newer policy epoch",
        ));
    }
    Ok(())
}

/// Compute the canonical digest bound to a confirmed batch posting request.
pub fn compute_queue_batch_digest(
    org_id: &str,
    queue_intent_key: &str,
    items: &[ConfirmedQueueItem],
) -> Result<String, ProblemDetails> {
    let mut canonical: Vec<(&str, &str, i64, &str, &str)> = items
        .iter()
        .map(|i| {
            (
                i.tx_id.as_str(),
                i.draft_id.as_str(),
                i.expected_revision,
                i.account_code.trim(),
                i.attempt_key.trim(),
            )
        })
        .collect();
    canonical.sort();
    jcs_sha256_hex(&(
        POSTING_BATCH_VERSION,
        org_id,
        queue_intent_key.trim(),
        canonical,
    ))
    .map_err(invalid)
}

async fn load_batch_raw(
    db: &mut impl TaxStorePort,
    org_id: &str,
    intent_key: &str,
) -> Result<Option<PostingBatchRecord>, ProblemDetails> {
    let row = optional_row(
        db,
        "SELECT request_jcs FROM bnk_sync_job
         WHERE org_id=$1 AND request_key=$2 AND job_kind='STATEMENT'",
        vec![org_id.into(), batch_key(intent_key).into()],
    )
    .await?;
    let Some(raw) = row.and_then(|mut r| r.remove("request_jcs")) else {
        return Ok(None);
    };
    let rec: PostingBatchRecord = serde_json::from_str(&raw).map_err(invalid)?;
    if rec.record_kind != BATCH_RECORD_KIND {
        return Err(invalid("unexpected posting batch record kind"));
    }
    Ok(Some(rec))
}

async fn persist_batch(
    db: &mut impl TaxStorePort,
    rec: &PostingBatchRecord,
    insert: bool,
) -> Result<(), ProblemDetails> {
    let raw = encode(rec)?;
    if insert {
        db.execute(
            "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state)
             VALUES ($1,$2,$3,$4,'STATEMENT',$5,'DONE')",
            vec![
                rec.org_id.as_str().into(),
                PaymentId::generate().as_str().into(),
                rec.connection_id.as_str().into(),
                batch_key(&rec.intent_key).into(),
                raw.into(),
            ],
        )
        .await?;
    } else {
        db.execute(
            "UPDATE bnk_sync_job SET request_jcs=$1
             WHERE org_id=$2 AND request_key=$3 AND job_kind='STATEMENT'",
            vec![
                raw.into(),
                rec.org_id.as_str().into(),
                batch_key(&rec.intent_key).into(),
            ],
        )
        .await?;
    }
    Ok(())
}

fn recompute_summary(rec: &mut PostingBatchRecord) -> Result<(), ProblemDetails> {
    let mut posted_groups = 0usize;
    let mut refused = 0usize;
    let mut open = 0usize;
    let mut posted_totals = Vec::new();
    for row in &rec.rows {
        let minor: i64 = row.amount_minor.parse().map_err(invalid)?;
        match row.outcome {
            BatchRowOutcome::Posted { .. } => {
                posted_groups += 1;
                posted_totals.push((row.currency.as_str(), row.is_credit, minor));
            }
            BatchRowOutcome::PeriodClosed { .. }
            | BatchRowOutcome::VersionDrift { .. }
            | BatchRowOutcome::Failed { .. } => {
                refused += 1;
            }
            BatchRowOutcome::Open { .. } | BatchRowOutcome::StoppedRevoked { .. } => {
                open += 1;
            }
        }
    }
    rec.posted_group_count = posted_groups;
    rec.refused_count = refused;
    rec.open_count = open;
    rec.posted_by_currency = bucket_totals(posted_totals.into_iter())?;
    Ok(())
}

async fn resolve_account_version(
    db: &mut impl TaxStorePort,
    org_id: &str,
    code: &str,
    currency: &str,
    day: BusinessDate,
) -> Result<PrefixedUlid, ProblemDetails> {
    let day_str = day.to_string();
    let row = optional_row(
        db,
        "SELECT v.id FROM fin_account a
         JOIN fin_account_version v ON v.org_id=a.org_id AND v.account_id=a.id
         WHERE a.org_id=$1 AND a.code=$2 AND a.currency=$3
           AND a.book_scope IN ('RSBU','SHARED')
           AND v.valid_from<=$4 AND (v.valid_to IS NULL OR v.valid_to>$4)
           AND v.superseded_by_id IS NULL AND v.is_postable
           AND a.opened_on<=$4 AND (a.closed_on IS NULL OR a.closed_on>$4)
         ORDER BY v.recorded_at DESC, v.id DESC LIMIT 1",
        vec![org_id.into(), code.into(), currency.into(), day_str.into()],
    )
    .await?;
    let id = row.and_then(|mut r| r.remove("id")).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.ledger.account_not_found",
            format!("Postable account version not found for code {code}"),
        )
        .with_status(422)
    })?;
    PrefixedUlid::parse(&id).map_err(invalid)
}

async fn resolve_bank_ledger_code(
    db: &mut impl TaxStorePort,
    org_id: &str,
    bank_account_id: &str,
) -> Result<String, ProblemDetails> {
    let row = optional_row(
        db,
        "SELECT CAST(settings AS TEXT) AS settings FROM core_organization WHERE id=$1",
        vec![org_id.into()],
    )
    .await?
    .ok_or_else(|| invalid("organization settings missing"))?;
    let settings = row
        .get("settings")
        .ok_or_else(|| invalid("organization settings missing"))?;
    let parsed: serde_json::Value = serde_json::from_str(settings).map_err(invalid)?;
    let gl_id = parsed
        .pointer(&format!("/bankLedgerAccounts/{bank_account_id}"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| invalid("missing bankLedgerAccounts mapping"))?;
    let code_row = optional_row(
        db,
        "SELECT code FROM fin_account WHERE org_id=$1 AND id=$2",
        vec![org_id.into(), gl_id.into()],
    )
    .await?
    .ok_or_else(|| invalid("mapped bank ledger account missing"))?;
    code_row
        .get("code")
        .cloned()
        .ok_or_else(|| invalid("mapped bank ledger account code missing"))
}

async fn verify_sealed_group(
    db: &mut impl TaxStorePort,
    org_id: &str,
    posting_group_id: &str,
    journal_entry_id: &str,
) -> Result<usize, ProblemDetails> {
    let count_row = optional_row(
        db,
        "SELECT CAST(COUNT(*) AS TEXT) AS cnt
         FROM fin_journal_entry e
         JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
         WHERE e.org_id=$1 AND e.posting_group_id=$2",
        vec![org_id.into(), posting_group_id.into()],
    )
    .await?;
    let count: usize = count_row
        .and_then(|r| r.get("cnt").cloned())
        .unwrap_or_else(|| "0".to_owned())
        .parse()
        .map_err(invalid)?;
    let entry_row = optional_row(
        db,
        "SELECT CASE WHEN EXISTS(
            SELECT 1 FROM fin_entry_seal WHERE org_id=$1 AND entry_id=$2
         ) THEN '1' ELSE '0' END AS entry_ok",
        vec![org_id.into(), journal_entry_id.into()],
    )
    .await?;
    let entry_ok = entry_row
        .and_then(|r| r.get("entry_ok").cloned())
        .is_some_and(|v| v == "1");
    if !entry_ok {
        return Err(conflict(
            "aifina.ledger.missing_posting_group",
            "Committed journal entry seal is missing during reconciliation",
        ));
    }
    require_sealed_group(count)?;
    Ok(count)
}

async fn check_rsbu_period_open(
    db: &mut impl TaxStorePort,
    org_id: &str,
    period: &str,
) -> Result<(), ProblemDetails> {
    let row = optional_row(
        db,
        "SELECT lock_status FROM fin_period_lock
         WHERE org_id=$1 AND book_code='RSBU' AND period_id=$2",
        vec![org_id.into(), period.into()],
    )
    .await?;
    if let Some(status) = row.and_then(|mut r| r.remove("lock_status"))
        && status != "OPEN"
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.period_locked",
            format!("RSBU period {period} is {status}"),
        )
        .with_status(409));
    }
    Ok(())
}

fn build_posting_group(
    doc_id: &DocumentId,
    date: BusinessDate,
    currency: CurrencyCode,
    amount_minor: i64,
    is_credit: bool,
    bank_ver: PrefixedUlid,
    target_ver: PrefixedUlid,
) -> Result<PostingGroup, ProblemDetails> {
    let amount = Money::new(amount_minor, currency).map_err(invalid)?;
    let zero = Money::zero(currency);
    let (debit_ver, credit_ver) = if is_credit {
        (bank_ver, target_ver)
    } else {
        (target_ver, bank_ver)
    };
    let make_entry = |book_code: BookScope| JournalEntry {
        book_code,
        occurred_on: Some(date),
        lines: vec![
            JournalLine {
                leg: LegInput {
                    account_version_id: debit_ver.clone(),
                    side: LegSide::Debit,
                    amount,
                    base_amount: amount,
                    hot_slots: Default::default(),
                    extra_dims: Default::default(),
                },
                nu_amount: zero,
                qty_micro: QtyMicro(0),
                dimension_set_id: None,
                pbu18_origin: None,
                tax_diff_code: None,
                tax_calculation_id: None,
            },
            JournalLine {
                leg: LegInput {
                    account_version_id: credit_ver.clone(),
                    side: LegSide::Credit,
                    amount,
                    base_amount: amount,
                    hot_slots: Default::default(),
                    extra_dims: Default::default(),
                },
                nu_amount: zero,
                qty_micro: QtyMicro(0),
                dimension_set_id: None,
                pbu18_origin: None,
                tax_diff_code: None,
                tax_calculation_id: None,
            },
        ],
        pairs: vec![JournalPair {
            debit_line_no: 1,
            credit_line_no: 2,
            base_amount: amount,
            nu_amount: zero,
        }],
    };
    Ok(PostingGroup {
        document_id: Some(doc_id.clone()),
        economic_date: date,
        doc_signed_on: date,
        occurred_on: date,
        edo_received_on: None,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: currency,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries: vec![make_entry(BookScope::Rsbu), make_entry(BookScope::Mgmt)],
    })
}

async fn post_single_row(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    row: &PostingBatchRow,
    posted_at_ms: i64,
) -> Result<BatchRowOutcome, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let date = BusinessDate::parse(&row.posting_date).map_err(invalid)?;
    let period = row.posting_date[..7].to_owned();
    let currency = CurrencyCode::parse(&row.currency).map_err(invalid)?;
    let minor: i64 = row.amount_minor.parse().map_err(invalid)?;

    let live = draft::read_draft_link(db, org, row.tx_id.as_str())
        .await?
        .ok_or_else(|| {
            conflict(
                "aifina.bank.document_link_conflict",
                "Queued draft is missing",
            )
        })?;
    if live.draft_id != row.draft_id {
        return Err(conflict(
            "aifina.bank.document_link_conflict",
            "Draft identifier no longer matches confirmed statement row",
        ));
    }
    if live.status != "DRAFT" || live.journal_entry_id.is_some() {
        return Err(conflict(
            "aifina.bank.draft_already_posted",
            "Draft is already posted outside this batch attempt",
        ));
    }
    if live.revision != row.expected_revision {
        return Ok(BatchRowOutcome::VersionDrift {
            expected_revision: row.expected_revision,
            actual_revision: Some(live.revision),
        });
    }
    if let Err(err) = check_rsbu_period_open(db, org, &period).await {
        return Ok(BatchRowOutcome::PeriodClosed {
            period,
            code: err.code,
            detail: err.detail,
        });
    }
    let bank_acc_id = live
        .proposed_fields
        .get("bankAccountId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| invalid("draft missing bankAccountId"))?;
    let bank_code = resolve_bank_ledger_code(db, org, bank_acc_id).await?;
    let bank_ver = resolve_account_version(db, org, &bank_code, &row.currency, date).await?;
    let target_ver =
        resolve_account_version(db, org, &row.account_code, &row.currency, date).await?;
    let group = build_posting_group(
        &row.draft_id,
        date,
        currency,
        minor,
        row.is_credit,
        bank_ver,
        target_ver,
    )?;
    let sealed = match db
        .commit_posting_group_tx(ctx, group, &row.attempt_key, posted_at_ms)
        .await
    {
        Ok(s) => s,
        Err(err) if is_period_lock_error(&err) => {
            return Ok(BatchRowOutcome::PeriodClosed {
                period,
                code: err.code,
                detail: err.detail,
            });
        }
        Err(err) => return Err(err),
    };
    let primary_entry = sealed
        .identities
        .first()
        .ok_or_else(|| invalid("sealed group has no entry identities"))?
        .id
        .to_string();
    let sealed_count = verify_sealed_group(db, org, sealed.id.as_str(), &primary_entry).await?;
    let changed = db
        .execute(
            "UPDATE doc_draft_entry SET status='POSTED', journal_entry_id=$1, revision=revision+1
             WHERE org_id=$2 AND id=$3 AND status='DRAFT' AND revision=$4",
            vec![
                primary_entry.as_str().into(),
                org.into(),
                row.draft_id.as_str().into(),
                row.expected_revision.into(),
            ],
        )
        .await?;
    if changed != 1 {
        return Err(conflict(
            "aifina.ledger.draft_revision_conflict",
            "Draft revision changed while posting",
        ));
    }
    db.execute(
        "UPDATE bnk_statement_tx SET journal_entry_id=$1
         WHERE org_id=$2 AND id=$3 AND journal_entry_id IS NULL",
        vec![
            primary_entry.as_str().into(),
            org.into(),
            row.tx_id.as_str().into(),
        ],
    )
    .await?;
    Ok(BatchRowOutcome::Posted {
        posting_group_id: sealed.id.to_string(),
        journal_entry_id: primary_entry,
        sealed_entry_count: sealed_count,
        posted_revision: row.expected_revision + 1,
    })
}

async fn rollback_row_savepoint(db: &mut impl TaxStorePort) {
    let _ = db
        .execute("ROLLBACK TO SAVEPOINT sp_posting_batch_row", vec![])
        .await;
    let _ = db
        .execute("RELEASE SAVEPOINT sp_posting_batch_row", vec![])
        .await;
}

/// Execute or resume a confirmed batch posting run inside an active writer transaction.
///
/// Each document is committed atomically inside its own `SAVEPOINT` (journal group, seal
/// verification, `doc_draft_entry`, `bnk_statement_tx.journal_entry_id`, and durable batch
/// history). Before every row, live database authority, org write fence, placement epoch, and
/// `policy_epoch` are re-verified; on revocation or mid-batch disconnect, already-posted rows
/// stay committed and retrying with the same `intent_key` reconciles them before continuing.
pub(crate) async fn post_confirmed_batch_with_guard<F>(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    req: &PostConfirmedBatchRequest,
    mut check_row_authority: F,
) -> Result<PostingBatchRecord, ProblemDetails>
where
    F: FnMut(usize, &PrefixedUlid, &DocumentId) -> Result<(), ProblemDetails>,
{
    require_document_post_ability(ctx, true)?;
    check_posting_enabled(req.posting_enabled)?;
    let initial_placement_epoch = load_org_fence(db, ctx).await?;

    let org = ctx.org_id.as_str();
    let doc_entries: Vec<ConfirmedDocEntry> = req
        .confirmed_items
        .iter()
        .map(|i| ConfirmedDocEntry {
            doc_id: i.draft_id.clone(),
            expected_revision: i.expected_revision,
            source_key: Some(i.tx_id.as_str().to_owned()),
            attempt_key: i.attempt_key.clone(),
        })
        .collect();
    let doc_batch = ConfirmedPostingBatch {
        intent_key: req.intent_key.clone(),
        expected_digest: compute_batch_digest(org, &doc_entries)?,
        entries: doc_entries,
    };
    doc_batch.validate(ctx, true)?;

    let expected_digest =
        compute_queue_batch_digest(org, &req.queue_intent_key, &req.confirmed_items)?;
    if req.confirmed_digest != expected_digest {
        return Err(conflict(
            "aifina.idempotency.payload_mismatch",
            "Confirmed batch digest does not match queue intent, documents, or revisions",
        ));
    }

    let queue = posting_queue::read_posting_queue_status(db, ctx, &req.queue_intent_key).await?;
    let queue_by_tx: BTreeMap<&str, _> = queue
        .items
        .iter()
        .filter(|i| i.status == QueueItemStatus::Linked)
        .map(|i| (i.tx_id.as_str(), i))
        .collect();

    let intent = req.intent_key.trim();
    let existing = load_batch_raw(db, org, intent).await?;
    let mut epoch_bumped = false;
    let (mut record, mut inserted) = match existing {
        Some(mut rec) => {
            if rec.org_id != org || ctx.policy_epoch < rec.policy_epoch {
                return Err(revoked(
                    "Posting batch record is outside caller scope or superseded by a newer policy epoch",
                ));
            }
            if rec.request_digest != expected_digest {
                return Err(conflict(
                    "aifina.idempotency.payload_mismatch",
                    "intentKey reused with different confirmed document list or revisions",
                ));
            }
            for row in &rec.rows {
                if let BatchRowOutcome::Posted {
                    ref posting_group_id,
                    ref journal_entry_id,
                    ..
                } = row.outcome
                {
                    verify_sealed_group(db, org, posting_group_id, journal_entry_id).await?;
                }
            }
            if rec.open_count == 0 && rec.stopped_reason.is_none() {
                rec.replayed = true;
                return Ok(rec);
            }
            if ctx.policy_epoch > rec.policy_epoch {
                rec.policy_epoch = ctx.policy_epoch;
                rec.actor_id = ctx.actor_id.as_str().to_owned();
                rec.role_id = ctx.active_role_id.clone();
                epoch_bumped = true;
            }
            rec.replayed = false;
            rec.stopped_reason = None;
            (rec, true)
        }
        None => {
            let mut rows = Vec::with_capacity(req.confirmed_items.len());
            let mut seen_txs = BTreeSet::new();
            for item in &req.confirmed_items {
                if !seen_txs.insert(item.tx_id.as_str()) {
                    return Err(conflict(
                        "aifina.validation.duplicate_source_key",
                        "Duplicate statement row in confirmed batch",
                    ));
                }
                let q_item = queue_by_tx.get(item.tx_id.as_str()).ok_or_else(|| {
                    conflict(
                        "aifina.bank.document_link_conflict",
                        "Statement row is not linked in the referenced posting queue",
                    )
                })?;
                if q_item.draft_id.as_ref() != Some(&item.draft_id) {
                    return Err(conflict(
                        "aifina.bank.document_link_conflict",
                        "Requested draftId disagrees with queued statement link",
                    ));
                }
                let live = draft::read_draft_link(db, org, item.tx_id.as_str())
                    .await?
                    .ok_or_else(|| {
                        conflict(
                            "aifina.bank.document_link_conflict",
                            "Linked draft no longer exists",
                        )
                    })?;
                if live.draft_id != item.draft_id {
                    return Err(conflict(
                        "aifina.bank.document_link_conflict",
                        "Live draftId disagrees with queued statement link",
                    ));
                }
                let booking_date = live
                    .proposed_fields
                    .pointer("/sourceEntry/bookingDate")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| invalid("draft missing sourceEntry.bookingDate"))?
                    .to_owned();
                rows.push(PostingBatchRow {
                    tx_id: item.tx_id.clone(),
                    draft_id: item.draft_id.clone(),
                    expected_revision: item.expected_revision,
                    account_code: item.account_code.clone(),
                    attempt_key: item.attempt_key.clone(),
                    posting_date: booking_date,
                    amount_minor: q_item.amount_minor.clone(),
                    currency: q_item.currency.clone(),
                    is_credit: q_item.is_credit,
                    outcome: BatchRowOutcome::Open { reason: None },
                });
            }
            let mut rec = PostingBatchRecord {
                record_kind: BATCH_RECORD_KIND.to_owned(),
                version: POSTING_BATCH_VERSION,
                org_id: org.to_owned(),
                connection_id: queue.connection_id,
                intent_key: intent.to_owned(),
                queue_intent_key: req.queue_intent_key.clone(),
                prior_batch_intent_key: req.prior_batch_intent_key.clone(),
                request_digest: expected_digest.clone(),
                confirmed_digest: expected_digest,
                actor_id: ctx.actor_id.as_str().to_owned(),
                role_id: ctx.active_role_id.clone(),
                policy_epoch: ctx.policy_epoch,
                last_confirmed_version: 0,
                posted_at_ms: req.posted_at_ms,
                stopped_reason: None,
                rows,
                posted_group_count: 0,
                refused_count: 0,
                open_count: 0,
                posted_by_currency: BTreeMap::new(),
                payment_orders_created: 0,
                replayed: false,
            };
            recompute_summary(&mut rec)?;
            persist_batch(db, &rec, true).await?;
            (rec, true)
        }
    };

    let connection_id = record.connection_id.clone();
    let mut attempted = 0usize;
    let total_rows = record.rows.len();
    for idx in 0..total_rows {
        if !matches!(
            record.rows[idx].outcome,
            BatchRowOutcome::Open { .. } | BatchRowOutcome::StoppedRevoked { .. }
        ) {
            continue;
        }
        let tx_id = record.rows[idx].tx_id.clone();
        let draft_id = record.rows[idx].draft_id.clone();
        let live_auth = verify_live_row_authority(
            db,
            ctx,
            &connection_id,
            &tx_id,
            &initial_placement_epoch,
            intent,
        )
        .await;
        if let Err(err) = live_auth.and_then(|()| check_row_authority(attempted, &tx_id, &draft_id))
        {
            let reason = err.code.clone();
            record.rows[idx].outcome = BatchRowOutcome::StoppedRevoked {
                code: reason.clone(),
            };
            for rem in &mut record.rows[idx + 1..] {
                if matches!(rem.outcome, BatchRowOutcome::Open { .. }) {
                    rem.outcome = BatchRowOutcome::Open {
                        reason: Some(reason.clone()),
                    };
                }
            }
            record.stopped_reason = Some(reason);
            record.last_confirmed_version += 1;
            recompute_summary(&mut record)?;
            persist_batch(db, &record, !inserted).await?;
            return Ok(record);
        }
        attempted += 1;

        db.execute("SAVEPOINT sp_posting_batch_row", vec![]).await?;
        let row_result = post_single_row(db, ctx, &record.rows[idx], req.posted_at_ms).await;
        match row_result {
            Ok(outcome) => {
                record.rows[idx].outcome = outcome;
                record.last_confirmed_version += 1;
                recompute_summary(&mut record)?;
                if let Err(e) = persist_batch(db, &record, !inserted).await {
                    rollback_row_savepoint(db).await;
                    return Err(e);
                }
                db.execute("RELEASE SAVEPOINT sp_posting_batch_row", vec![])
                    .await?;
                inserted = true;
                epoch_bumped = false;
            }
            Err(err) => {
                rollback_row_savepoint(db).await;
                return Err(err);
            }
        }
    }

    if !inserted || epoch_bumped {
        record.last_confirmed_version += 1;
        recompute_summary(&mut record)?;
        persist_batch(db, &record, !inserted).await?;
    }
    Ok(record)
}

/// Execute confirmed batch posting using live database authority checks before every row.
pub(crate) async fn post_confirmed_batch_live(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    req: &PostConfirmedBatchRequest,
) -> Result<PostingBatchRecord, ProblemDetails> {
    post_confirmed_batch_with_guard(db, ctx, req, |_, _, _| Ok(())).await
}

/// Read durable posting batch status and per-row history within caller scope.
pub(crate) async fn read_posting_batch_status(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    intent_key: &str,
) -> Result<PostingBatchRecord, ProblemDetails> {
    verify_org_accessible(db, ctx).await?;
    require_read_ability(ctx)?;
    let intent = intent_key.trim();
    if intent.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "intentKey is required",
        )
        .with_status(400));
    }
    let rec = load_batch_raw(db, ctx.org_id.as_str(), intent)
        .await?
        .ok_or_else(|| forbidden("Posting batch record not found in caller organization"))?;
    if rec.org_id != ctx.org_id.as_str() || ctx.policy_epoch < rec.policy_epoch {
        return Err(revoked(
            "Posting batch record is outside caller scope or superseded by a newer policy epoch",
        ));
    }
    Ok(rec)
}

/// Dispatch `bank.statements.posting_batch.post` from raw JSON.
pub(crate) async fn post_command(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let req: PostConfirmedBatchRequest = serde_json::from_str(raw).map_err(invalid)?;
    let record = post_confirmed_batch_live(db, ctx, &req).await?;
    encode(&record)
}

/// Dispatch `bank.statements.posting_batch.status` from raw JSON.
pub(crate) async fn status_query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    let req: ReadBatchStatusRequest = serde_json::from_str(filters).map_err(invalid)?;
    let record = read_posting_batch_status(db, ctx, &req.intent_key).await?;
    encode(&record)
}

#[cfg(test)]
#[path = "posting_batch_tests.rs"]
mod tests;
