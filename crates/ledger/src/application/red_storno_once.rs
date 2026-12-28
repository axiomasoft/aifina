//! Single-shot full red storno admission, idempotent receipt, and post-drop recovery.
use crate::application::red_storno_service::{RedStornoService, ReverseCommand};
use crate::domain::coa::LegSide;
use crate::domain::journal::{
    JournalEntry, invalid,
    sealed::SealedGroup,
    storno::{StornoMode, StornoScope},
};
use crate::ports::journal::JournalRepository;
use aifina_core::{
    ActorId, BusinessDate, DocumentId, JournalEntryId, Money, OrgId, ProblemDetails, QtyMicro,
    jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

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
    /// Quantity in micro-units (`10^6`, serialized as decimal string on wire).
    pub qty_micro: QtyMicro,
    /// Valuation in minor units with explicit ISO 4217 currency.
    pub amount: Money,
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
    /// Reversal mode (must be `RedNegative` for single-shot full red storno).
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
    /// Canonical RFC 8785 JCS SHA-256 digest of the normalized `FullStornoRequest`.
    pub request_hash: String,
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
    /// Signed total debit base amount on the target book (e.g. `-34050` RUB).
    pub total_debit: Money,
    /// Signed total credit base amount on the target book (e.g. `-34050` RUB).
    pub total_credit: Money,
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
    pub net_debit: Money,
    /// Net credit turnover across original + reversal on the target book (must be `0`).
    pub net_credit: Money,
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
#[expect(
    async_fn_in_trait,
    reason = "domain repository port matches JournalRepository async_fn_in_trait style"
)]
pub trait FullStornoRepository: JournalRepository {
    /// Look up an already-committed full storno by tenant and idempotency key.
    async fn find_full_storno_by_key(
        &mut self,
        org_id: &OrgId,
        idempotency_key: &str,
    ) -> Result<Option<(FullStornoReceipt, SealedGroup)>, ProblemDetails>;

    /// Look up whether the original posting group already has a committed full storno under any key.
    async fn find_full_storno_for_original_group(
        &mut self,
        org_id: &OrgId,
        original_posting_group_id: &JournalEntryId,
    ) -> Result<Option<FullStornoReceipt>, ProblemDetails>;

    /// Persist the durable full-storno receipt inside the same transaction as `seal_group`.
    async fn record_full_storno_receipt(
        &mut self,
        receipt: &FullStornoReceipt,
    ) -> Result<(), ProblemDetails>;
}

/// Compute the canonical RFC 8785 JCS SHA-256 digest for a normalized `FullStornoRequest`.
pub fn full_storno_request_hash(req: &FullStornoRequest) -> Result<String, ProblemDetails> {
    let mut normalized = req.clone();
    normalized.idempotency_key = normalized.idempotency_key.trim().to_owned();
    normalized.reason = normalized.reason.trim().to_owned();
    jcs_sha256_hex(&normalized).map_err(invalid)
}

/// Sum debit and credit base amounts of a single book entry without mixing currencies.
pub fn sum_entry_sides(entry: &JournalEntry) -> Result<(Money, Money), ProblemDetails> {
    let currency = entry
        .lines
        .first()
        .map(|l| l.leg.base_amount.currency)
        .ok_or_else(|| invalid("journal entry has no lines"))?;
    let mut debit = 0_i64;
    let mut credit = 0_i64;
    for line in &entry.lines {
        if line.leg.base_amount.currency != currency {
            return Err(invalid("mixed base currencies within single journal entry"));
        }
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
    Ok((
        Money::new(debit, currency).map_err(invalid)?,
        Money::new(credit, currency).map_err(invalid)?,
    ))
}

pub(super) async fn execute_full_storno_once<R: FullStornoRepository>(
    repo: &mut R,
    mut req: FullStornoRequest,
    admission: &StornoAdmissionContext,
    now: i64,
) -> Result<FullStornoReceipt, ProblemDetails> {
    let key = req.idempotency_key.trim().to_owned();
    if key.is_empty() {
        return Err(invalid("idempotency key is required"));
    }
    let reason = req.reason.trim().to_owned();
    if reason.is_empty() {
        return Err(invalid("reversal reason is required"));
    }
    if req.mode != StornoMode::RedNegative {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.invalid_storno_mode",
            "single-shot full storno requires red_negative mode; counter_entry is not interchangeable",
        )
        .with_status(422));
    }

    // 1. Tenant isolation and base authorization MUST precede any repository lookup.
    validate_tenant_and_permissions(&req.source.org_id, admission)?;

    req.idempotency_key = key.clone();
    req.reason = reason.clone();
    let request_hash = full_storno_request_hash(&req)?;

    // 2. Idempotent lookup by key comes BEFORE period/version checks so an authorized replay
    //    after commit (even if the period was subsequently closed) returns the accepted receipt.
    if let Some((mut existing, group)) = repo
        .find_full_storno_by_key(&req.source.org_id, &key)
        .await?
    {
        if existing.request_hash != request_hash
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
        if existing.original_entry_id != req.source.entry_id {
            let target_idx = group
                .identities
                .iter()
                .position(|i| {
                    i.reversal
                        .as_ref()
                        .is_some_and(|r| r.entry_id == req.source.entry_id)
                })
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.idempotency.payload_mismatch",
                        "idempotency key already used for a different original entry",
                    )
                    .with_status(409)
                })?;
            let (total_debit, total_credit) = sum_entry_sides(&group.posting.entries[target_idx])?;
            existing.original_entry_id = req.source.entry_id;
            existing.storno_entry_id = group.identities[target_idx].id.clone();
            existing.total_debit = total_debit;
            existing.total_credit = total_credit;
        }
        existing.replayed = true;
        return Ok(existing);
    }

    // 3. Verify period, source version, and stock compensation (F17c) before writing.
    validate_write_admission(&req.source, admission)?;

    // 4. Reject competing full storno for ANY book of the same original posting group.
    if let Some(existing) = repo
        .find_full_storno_for_original_group(&req.source.org_id, &req.source.posting_group_id)
        .await?
    {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.storno_overflow",
            format!(
                "I3_STORNO_OVERFLOW: original posting group already reversed by {}",
                existing.storno_entry_id
            ),
        )
        .with_status(409));
    }

    // 5. Verify original group identity and document linkage before writing.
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

    // 6. Commit full red reversal (partial is strictly None, mode is strictly RedNegative).
    let cmd = ReverseCommand {
        entry_id: req.source.entry_id.clone(),
        occurred_on: req.occurred_on,
        reason: reason.clone(),
        mode: Some(StornoMode::RedNegative),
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
    let (total_debit, total_credit) = sum_entry_sides(&storno_group.posting.entries[target_idx])?;

    let receipt = FullStornoReceipt {
        idempotency_key: key,
        request_hash,
        original_entry_id: req.source.entry_id,
        original_posting_group_id: original.id,
        source_document_id: original.posting.document_id,
        storno_entry_id,
        storno_posting_group_id: storno_group.id,
        reason,
        occurred_on: req.occurred_on,
        total_debit,
        total_credit,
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

    // Tenant isolation and base authorization MUST precede any repository lookup.
    validate_tenant_and_permissions(org_id, admission)?;

    let Some((mut receipt, storno_group)) = repo.find_full_storno_by_key(org_id, key).await? else {
        return Ok(FullStornoRecoveryStatus::NotFound);
    };
    let original_group = repo.original_group(&receipt.original_entry_id).await?;
    let (net_debit, net_credit, all_books_zero) =
        reconcile_group_net(&original_group, &storno_group, &receipt.original_entry_id)?;

    let replacement_block_reason = if !all_books_zero {
        Some("intermediate debit/credit/quantity reconciliation is non-zero after reversal".into())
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
            net_debit,
            net_credit,
            replacement_allowed: replacement_block_reason.is_none(),
            replacement_block_reason,
        },
    )))
}

fn validate_tenant_and_permissions(
    expected_org_id: &OrgId,
    admission: &StornoAdmissionContext,
) -> Result<(), ProblemDetails> {
    if admission.org_id != *expected_org_id || admission.source_org_id != *expected_org_id {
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
    Ok(())
}

fn validate_write_admission(
    source: &StornoSourceExpectation,
    admission: &StornoAdmissionContext,
) -> Result<(), ProblemDetails> {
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
                    .any(|p| !p.lot_available || p.qty_micro.raw() <= 0 || p.amount.minor <= 0)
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

fn reconcile_entry_lines(
    orig_entry: &JournalEntry,
    rev_entry: &JournalEntry,
    line_numbers: &[u16],
) -> bool {
    if orig_entry.book_code != rev_entry.book_code
        || orig_entry.lines.len() != rev_entry.lines.len()
        || line_numbers.len() != orig_entry.lines.len()
    {
        return false;
    }
    let mut seen = BTreeSet::new();
    for (rev_line, &line_no) in rev_entry.lines.iter().zip(line_numbers) {
        if !seen.insert(line_no) {
            return false;
        }
        let Some(orig_line) = usize::from(line_no)
            .checked_sub(1)
            .and_then(|idx| orig_entry.lines.get(idx))
        else {
            return false;
        };
        if orig_line.leg.side != rev_line.leg.side
            || orig_line.leg.amount.currency != rev_line.leg.amount.currency
            || orig_line.leg.base_amount.currency != rev_line.leg.base_amount.currency
            || orig_line.nu_amount.currency != rev_line.nu_amount.currency
        {
            return false;
        }
        let measures_zero = orig_line
            .leg
            .amount
            .minor
            .checked_add(rev_line.leg.amount.minor)
            == Some(0)
            && orig_line
                .leg
                .base_amount
                .minor
                .checked_add(rev_line.leg.base_amount.minor)
                == Some(0)
            && orig_line
                .nu_amount
                .minor
                .checked_add(rev_line.nu_amount.minor)
                == Some(0)
            && orig_line
                .qty_micro
                .raw()
                .checked_add(rev_line.qty_micro.raw())
                == Some(0);
        if !measures_zero {
            return false;
        }
    }
    seen.len() == orig_entry.lines.len()
}

fn reconcile_group_net(
    original: &SealedGroup,
    storno: &SealedGroup,
    target_original_entry_id: &JournalEntryId,
) -> Result<(Money, Money, bool), ProblemDetails> {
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
        let net_dr = orig_dr.checked_add(rev_dr).map_err(invalid)?;
        let net_cr = orig_cr.checked_add(rev_cr).map_err(invalid)?;
        let lines_cancelled = rev_id.reversal.as_ref().is_some_and(|r| {
            r.entry_id == orig_id.id
                && r.mode == StornoMode::RedNegative
                && r.scope == StornoScope::Full
                && reconcile_entry_lines(orig_entry, rev_entry, &r.line_numbers)
        });
        if !lines_cancelled || net_dr.minor != 0 || net_cr.minor != 0 {
            all_books_zero = false;
        }
        if orig_id.id == *target_original_entry_id {
            target_net = Some((net_dr, net_cr));
        }
    }
    let (net_dr, net_cr) = target_net.ok_or_else(|| invalid("missing target entry in original"))?;
    Ok((net_dr, net_cr, all_books_zero))
}
