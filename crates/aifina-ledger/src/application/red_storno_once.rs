//! Single-shot full red storno admission, idempotent receipt, and post-drop recovery.
use crate::application::red_storno_service::{RedStornoService, ReverseCommand};
use crate::domain::coa::LegSide;
use crate::domain::journal::{JournalEntry, invalid, sealed::SealedGroup, storno::StornoMode};
use crate::ports::journal::JournalRepository;
use aifina_core::{ActorId, BusinessDate, DocumentId, JournalEntryId, OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Expected identity, ownership, and version of the original posted group being reversed.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StornoSourceExpectation {
    /// Expected organization owning the original group.
    pub org_id: OrgId,
    /// Original journal entry ID to reverse.
    pub entry_id: JournalEntryId,
    /// Expected posting group ID containing `entry_id`.
    pub posting_group_id: JournalEntryId,
    /// Expected source primary document ID when document-backed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_document_id: Option<DocumentId>,
    /// Expected optimistic version of the source document/group.
    pub expected_version: u64,
}

/// Verified stock position eligibility for coordinated warehouse compensation (F17c).
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StockPositionCheck {
    /// Stable line identifier within the receipt.
    pub line_key: String,
    /// Warehouse identifier.
    pub warehouse_id: String,
    /// Lot/batch identifier.
    pub lot_id: String,
    /// Quantity in micro-units (`10^6`).
    pub qty_micro: i64,
    /// Valuation in minor units (e.g. kopeks).
    pub amount_minor: i64,
    /// Whether the lot still has sufficient unconsumed balance for full compensation.
    pub lot_available: bool,
}

/// Prerequisite warehouse compensation check supplied by the stock register (F17c) or fixture.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StockCompensationCheck {
    /// Entry does not carry stock receipt movements.
    NotApplicable,
    /// Methodologist-approved compensation method and verified lot availability.
    Approved {
        /// Agreed compensation method identifier.
        compensation_method: String,
        /// Confirmed lot-availability check across all receipt lines.
        lot_check_passed: bool,
        /// Per-position verification facts.
        verified_positions: Vec<StockPositionCheck>,
    },
    /// Stock compensation is blocked (e.g. lot already consumed or unapproved method).
    Blocked {
        /// Human-readable reason for blocking the reversal.
        reason: String,
        /// Responsible role/owner to escalate the decision to.
        escalate_to: String,
    },
}

/// Current actor, period, version, ownership, and stock admission facts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StornoAdmissionContext {
    /// Acting user/service identity.
    pub actor_id: ActorId,
    /// Acting organization context.
    pub org_id: OrgId,
    /// Whether the actor holds `ledger.entry.reverse`.
    pub has_reverse_permission: bool,
    /// Whether the actor holds permission on the underlying primary document/basis.
    pub has_source_permission: bool,
    /// Whether the target posting period is open for reversal.
    pub period_open: bool,
    /// Optional open fallback period hint when the target period is closed.
    pub allowed_fallback_period: Option<String>,
    /// Live version of the source document/group at check time.
    pub current_source_version: u64,
    /// Actual organization owning the source group.
    pub source_org_id: OrgId,
    /// Warehouse compensation check (F17c).
    pub stock_compensation: StockCompensationCheck,
}

/// Guarded full-storno request keyed by a stable idempotency key.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FullStornoRequest {
    /// Client-supplied idempotency key for once-only full reversal.
    pub idempotency_key: String,
    /// Expected original entry, posting group, document, org, and version.
    pub source: StornoSourceExpectation,
    /// Posting date of the reversal group.
    pub occurred_on: BusinessDate,
    /// Mandatory audit reason.
    pub reason: String,
    /// Reversal mode (`RedNegative` for red storno).
    pub mode: StornoMode,
    /// Optional income-tax period override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_period_nu: Option<String>,
    /// Optional VAT period override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_period: Option<String>,
    /// Optional VAT register sheet override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_sheet_kind: Option<String>,
}

/// Durable receipt linking the original group and its single full reversal group.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FullStornoReceipt {
    /// Idempotency key that created or replayed this reversal.
    pub idempotency_key: String,
    /// Original entry ID.
    pub original_entry_id: JournalEntryId,
    /// Original posting group ID.
    pub original_posting_group_id: JournalEntryId,
    /// Original source document ID when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_document_id: Option<DocumentId>,
    /// Created reversal entry ID matching `original_entry_id`.
    pub storno_entry_id: JournalEntryId,
    /// Created reversal posting group ID.
    pub storno_posting_group_id: JournalEntryId,
    /// Stored audit reason.
    pub reason: String,
    /// Posting date of the reversal group.
    pub occurred_on: BusinessDate,
    /// Signed total debit base amount on the target book (e.g. `-34050`).
    pub total_debit_minor: i64,
    /// Signed total credit base amount on the target book (e.g. `-34050`).
    pub total_credit_minor: i64,
    /// `true` when returned from an already-committed reversal by idempotency key.
    pub replayed: bool,
}

/// Reconciled state of an already-committed full reversal.
#[derive(Clone, Debug)]
pub struct FullStornoCommittedRecovery {
    /// Durable reversal receipt (`replayed = true`).
    pub receipt: FullStornoReceipt,
    /// Original posted group.
    pub original_group: SealedGroup,
    /// Committed reversal group.
    pub storno_group: SealedGroup,
    /// Net debit turnover across original + reversal on the target book (must be `0`).
    pub net_debit_minor: i64,
    /// Net credit turnover across original + reversal on the target book (must be `0`).
    pub net_credit_minor: i64,
    /// Whether replacement (F17a) is currently admitted under the live admission context.
    pub replacement_allowed: bool,
    /// Reason blocking replacement when `replacement_allowed` is `false`.
    pub replacement_block_reason: Option<String>,
}

/// Result of recovering a full storno by idempotency key after a dropped response or restart.
#[derive(Clone, Debug)]
pub enum FullStornoRecoveryStatus {
    /// No committed full storno exists for the given key.
    NotFound,
    /// A single committed full storno was found and reconciled against its original group.
    Committed(Box<FullStornoCommittedRecovery>),
}

/// Repository extension for once-only full storno idempotency and duplicate detection.
#[allow(async_fn_in_trait)]
pub trait FullStornoRepository: JournalRepository {
    /// Look up an already-committed full storno by tenant and idempotency key.
    async fn find_full_storno_by_key(
        &mut self,
        org_id: &OrgId,
        idempotency_key: &str,
    ) -> Result<Option<(FullStornoReceipt, SealedGroup)>, ProblemDetails>;

    /// Look up whether the original entry already has a committed full storno under any key.
    async fn find_full_storno_for_original(
        &mut self,
        org_id: &OrgId,
        original_entry_id: &JournalEntryId,
    ) -> Result<Option<FullStornoReceipt>, ProblemDetails>;

    /// Persist the durable full-storno receipt inside the same transaction as `seal_group`.
    async fn record_full_storno_receipt(
        &mut self,
        receipt: &FullStornoReceipt,
    ) -> Result<(), ProblemDetails>;
}

pub(super) async fn execute_full_storno_once<R: FullStornoRepository>(
    repo: &mut R,
    req: FullStornoRequest,
    admission: &StornoAdmissionContext,
    now: i64,
) -> Result<FullStornoReceipt, ProblemDetails> {
    let key = req.idempotency_key.trim();
    if key.is_empty() {
        return Err(invalid("idempotency key is required"));
    }
    let reason = req.reason.trim();
    if reason.is_empty() {
        return Err(invalid("reversal reason is required"));
    }

    // 1. Idempotent lookup by key comes BEFORE period/version checks so a replay after
    //    commit (even if the period was subsequently closed) returns the accepted receipt.
    if let Some((mut existing, _group)) = repo
        .find_full_storno_by_key(&req.source.org_id, key)
        .await?
    {
        if existing.original_entry_id != req.source.entry_id
            || existing.original_posting_group_id != req.source.posting_group_id
            || existing.occurred_on != req.occurred_on
            || existing.reason != reason
        {
            return Err(ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "idempotency key already used for a different full storno request",
            )
            .with_status(409));
        }
        existing.replayed = true;
        return Ok(existing);
    }

    // 2. Verify ownership, permissions, period, version, and stock compensation (F17c).
    validate_admission(&req.source, admission)?;

    // 3. Reject competing full storno under a different key (second author race / duplicate).
    if let Some(existing) = repo
        .find_full_storno_for_original(&req.source.org_id, &req.source.entry_id)
        .await?
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.storno_overflow",
            format!(
                "I3_STORNO_OVERFLOW: original entry already reversed by {}",
                existing.storno_entry_id
            ),
        )
        .with_status(409));
    }

    // 4. Verify original group identity and document linkage before writing.
    let original = repo.original_group(&req.source.entry_id).await?;
    if original.id != req.source.posting_group_id {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.source_group_mismatch",
            "original entry does not belong to expected posting group",
        )
        .with_status(409));
    }
    if req.source.source_document_id.is_some()
        && original.posting.document_id != req.source.source_document_id
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.source_document_mismatch",
            "original posting group does not match expected source document",
        )
        .with_status(409));
    }

    // 5. Commit full reversal (partial is strictly None).
    let cmd = ReverseCommand {
        entry_id: req.source.entry_id.clone(),
        occurred_on: req.occurred_on,
        reason: reason.to_owned(),
        mode: Some(req.mode),
        partial: None,
        tax_period_nu: req.tax_period_nu,
        vat_period: req.vat_period,
        vat_sheet_kind: req.vat_sheet_kind,
    };
    let storno_group = RedStornoService::reverse(repo, cmd, now).await?;
    let target_idx = storno_group
        .identities
        .iter()
        .position(|i| {
            i.reversal
                .as_ref()
                .is_some_and(|r| r.entry_id == req.source.entry_id)
        })
        .ok_or_else(|| invalid("missing reversal target in committed storno group"))?;
    let storno_entry_id = storno_group.identities[target_idx].id.clone();
    let (total_debit_minor, total_credit_minor) =
        sum_entry_sides(&storno_group.posting.entries[target_idx])?;

    let receipt = FullStornoReceipt {
        idempotency_key: key.to_owned(),
        original_entry_id: req.source.entry_id,
        original_posting_group_id: original.id,
        source_document_id: original.posting.document_id,
        storno_entry_id,
        storno_posting_group_id: storno_group.id,
        reason: reason.to_owned(),
        occurred_on: req.occurred_on,
        total_debit_minor,
        total_credit_minor,
        replayed: false,
    };
    repo.record_full_storno_receipt(&receipt).await?;
    Ok(receipt)
}

pub(super) async fn recover_full_storno_by_key<R: FullStornoRepository>(
    repo: &mut R,
    org_id: &OrgId,
    idempotency_key: &str,
    admission: &StornoAdmissionContext,
) -> Result<FullStornoRecoveryStatus, ProblemDetails> {
    let key = idempotency_key.trim();
    if key.is_empty() {
        return Err(invalid("idempotency key is required"));
    }
    let Some((mut receipt, storno_group)) = repo.find_full_storno_by_key(org_id, key).await? else {
        return Ok(FullStornoRecoveryStatus::NotFound);
    };
    let original_group = repo.original_group(&receipt.original_entry_id).await?;
    let (net_debit_minor, net_credit_minor, all_books_zero) =
        reconcile_group_net(&original_group, &storno_group, &receipt.original_entry_id)?;

    let replacement_block_reason = if !all_books_zero {
        Some("intermediate debit/credit turnover is non-zero after reversal".to_owned())
    } else if admission.org_id != *org_id || admission.source_org_id != *org_id {
        Some("organization scope mismatch for replacement".to_owned())
    } else if !admission.has_reverse_permission || !admission.has_source_permission {
        Some("actor lacks active permission for replacement".to_owned())
    } else if !admission.period_open {
        Some(match &admission.allowed_fallback_period {
            Some(fallback) => format!(
                "period closed between storno and replacement; allowed fallback period: {fallback}"
            ),
            None => "period closed between storno and replacement; escalate decision".to_owned(),
        })
    } else if let Err(problem) = validate_stock_compensation(&admission.stock_compensation) {
        Some(if problem.detail.is_empty() {
            problem.title
        } else {
            problem.detail
        })
    } else {
        None
    };

    receipt.replayed = true;
    Ok(FullStornoRecoveryStatus::Committed(Box::new(
        FullStornoCommittedRecovery {
            receipt,
            original_group,
            storno_group,
            net_debit_minor,
            net_credit_minor,
            replacement_allowed: replacement_block_reason.is_none(),
            replacement_block_reason,
        },
    )))
}

fn validate_admission(
    source: &StornoSourceExpectation,
    admission: &StornoAdmissionContext,
) -> Result<(), ProblemDetails> {
    if admission.org_id != source.org_id || admission.source_org_id != source.org_id {
        return Err(ProblemDetails::from_code(
            "aifina.authz.tenant_mismatch",
            "original group belongs to a different organization",
        )
        .with_status(403));
    }
    if !admission.has_reverse_permission || !admission.has_source_permission {
        return Err(ProblemDetails::from_code(
            "aifina.authz.forbidden",
            "missing ledger.entry.reverse or source document permission",
        )
        .with_status(403));
    }
    if !admission.period_open {
        let detail = match &admission.allowed_fallback_period {
            Some(fallback) => {
                format!("ERR_PERIOD_CLOSED: period is closed; allowed fallback period: {fallback}")
            }
            None => "ERR_PERIOD_CLOSED: period is closed; escalate decision".to_owned(),
        };
        return Err(
            ProblemDetails::from_code("aifina.ledger.period_closed", detail).with_status(409),
        );
    }
    if admission.current_source_version != source.expected_version {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.stale_source_version",
            format!(
                "expected source version {}, found {}",
                source.expected_version, admission.current_source_version
            ),
        )
        .with_status(409));
    }
    validate_stock_compensation(&admission.stock_compensation)
}

fn validate_stock_compensation(check: &StockCompensationCheck) -> Result<(), ProblemDetails> {
    match check {
        StockCompensationCheck::NotApplicable => Ok(()),
        StockCompensationCheck::Blocked {
            reason,
            escalate_to,
        } => Err(ProblemDetails::from_code(
            "aifina.ledger.storno_stock_compensation_blocked",
            format!("{reason} (escalate to: {escalate_to})"),
        )
        .with_status(409)),
        StockCompensationCheck::Approved {
            compensation_method,
            lot_check_passed,
            verified_positions,
        } => {
            if compensation_method.trim().is_empty()
                || !*lot_check_passed
                || verified_positions.is_empty()
                || verified_positions
                    .iter()
                    .any(|p| !p.lot_available || p.qty_micro <= 0 || p.amount_minor <= 0)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.storno_stock_compensation_blocked",
                    "stock compensation method or lot verification failed",
                )
                .with_status(409));
            }
            Ok(())
        }
    }
}

fn sum_entry_sides(entry: &JournalEntry) -> Result<(i64, i64), ProblemDetails> {
    let mut debit = 0_i64;
    let mut credit = 0_i64;
    for line in &entry.lines {
        match line.leg.side {
            LegSide::Debit => {
                debit = debit
                    .checked_add(line.leg.base_amount.minor)
                    .ok_or_else(|| invalid("debit turnover overflow"))?;
            }
            LegSide::Credit => {
                credit = credit
                    .checked_add(line.leg.base_amount.minor)
                    .ok_or_else(|| invalid("credit turnover overflow"))?;
            }
        }
    }
    Ok((debit, credit))
}

fn reconcile_group_net(
    original: &SealedGroup,
    storno: &SealedGroup,
    target_original_entry_id: &JournalEntryId,
) -> Result<(i64, i64, bool), ProblemDetails> {
    if original.posting.entries.len() != storno.posting.entries.len() {
        return Err(invalid("storno book count does not match original group"));
    }
    let mut all_books_zero = true;
    let mut target_net = None;
    for ((orig_entry, orig_id), (rev_entry, rev_id)) in original
        .posting
        .entries
        .iter()
        .zip(&original.identities)
        .zip(storno.posting.entries.iter().zip(&storno.identities))
    {
        let (orig_dr, orig_cr) = sum_entry_sides(orig_entry)?;
        let (rev_dr, rev_cr) = sum_entry_sides(rev_entry)?;
        let net_dr = orig_dr
            .checked_add(rev_dr)
            .ok_or_else(|| invalid("net debit overflow"))?;
        let net_cr = orig_cr
            .checked_add(rev_cr)
            .ok_or_else(|| invalid("net credit overflow"))?;
        let linked = rev_id
            .reversal
            .as_ref()
            .is_some_and(|r| r.entry_id == orig_id.id);
        if !linked || net_dr != 0 || net_cr != 0 {
            all_books_zero = false;
        }
        if orig_id.id == *target_original_entry_id {
            target_net = Some((net_dr, net_cr));
        }
    }
    let (net_dr, net_cr) = target_net.ok_or_else(|| invalid("missing target entry in original"))?;
    Ok((net_dr, net_cr, all_books_zero))
}
