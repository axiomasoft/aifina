//! 10-class sync conflict resolution matrix for cloud/desktop reconciliation.
//!
//! Pure Rust policy matrix covering:
//! 1. Different fields on the same document
//! 2. Same line item modified concurrently
//! 3. Closed period
//! 4. FIFO shortage
//! 5. Late receipt / arrival
//! 6. Fiscal fields mismatch
//! 7. Duplicate document number
//! 8. Sealed document
//! 9. Archive reference mismatch
//! 10. Revoked permissions
//!
//! Every outcome preserves the original record (`preserve_original == true`).
//! Reversal/storno is always modeled as a separate explicit command rather than
//! mutating the original record in place.

use aifina_core::{Money, QtyMicro};

/// All 10 sync conflict classes handled during cloud/desktop reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyncConflictClass {
    /// Non-overlapping fields changed on the same document.
    DifferentDocumentFields,
    /// Same line item modified concurrently by two writers.
    SameLineItemConcurrentEdit,
    /// Incoming change targets a closed accounting period.
    ClosedPeriod,
    /// Outbound stock movement hits a FIFO shortage.
    FifoShortage,
    /// Receipt/arrival recorded after subsequent consumption.
    LateReceiptArrival,
    /// Fiscal identifiers, VAT, or receipt fields diverge.
    FiscalFieldsMismatch,
    /// Incoming document reuses an existing document number.
    DuplicateDocumentNumber,
    /// Document is cryptographically or legally sealed.
    SealedDocument,
    /// Linked archive hash or reference does not match local/cloud state.
    ArchiveReferenceMismatch,
    /// Actor's permission to mutate this entity was revoked before sync.
    RevokedPermissions,
}

/// Disposition decided by the conflict resolution matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictDisposition {
    /// Non-overlapping fields can be safely merged automatically.
    AutoMerge,
    /// Hold incoming change for explicit human review and field/line choice.
    ManualReview,
    /// Reject direct overwrite and require a separate reversal/storno command.
    RequireSeparateStorno,
    /// Hold operation until stock shortage or receipt sequence is resolved.
    BlockPendingResolution,
    /// Preserve original record and apply a separate adjustment in an open period.
    PreserveAndAdjust,
    /// Reject duplicate document number pending renumber or deduplication.
    RejectDuplicate,
    /// Quarantine record until archive reference integrity is verified.
    QuarantineForVerification,
    /// Reject incoming mutation because actor permissions were revoked.
    RejectUnauthorized,
}

/// User-visible action available when resolving a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictAction {
    /// Accept merged non-overlapping fields.
    AcceptAutoMerge,
    /// Choose local or remote version per line item.
    PickLineVersion,
    /// Issue a separate explicit reversal/storno command.
    IssueStornoCommand,
    /// Post a separate adjustment document in the current open period.
    CreateAdjustmentDocument,
    /// Re-run FIFO/stock reconciliation after replenishment.
    ReconcileStock,
    /// Reassign a unique document number.
    RenumberDocument,
    /// Re-verify archive hash and attachment reference.
    VerifyArchiveReference,
    /// Re-authenticate or escalate to an authorized administrator.
    EscalateToAdmin,
}

/// Separate explicit command emitted when a conflict requires reversal/storno.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplicitStornoCommand {
    /// Original immutable document identifier being reversed.
    pub original_document_id: String,
    /// Reason explaining why direct mutation was disallowed.
    pub reason: String,
}

/// Input context describing a single detected sync conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConflictContext {
    /// Classified conflict kind.
    pub class: SyncConflictClass,
    /// Identifier of the original persisted record.
    pub original_document_id: String,
    /// Short human-readable description of the discrepancy.
    pub discrepancy_summary: String,
}

/// Resolution produced by [`resolve_sync_conflict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConflictResolution {
    /// Conflict class that was evaluated.
    pub class: SyncConflictClass,
    /// Chosen disposition.
    pub disposition: ConflictDisposition,
    /// Invariant: original record is always preserved intact.
    pub preserve_original: bool,
    /// True when direct overwrite of the original record is forbidden.
    pub requires_separate_command: bool,
    /// Optional explicit storno command (never mutates original in place).
    pub storno_command: Option<ExplicitStornoCommand>,
    /// Actions offered to the user in the conflict resolution UI.
    pub available_actions: Vec<ConflictAction>,
    /// Discrepancy summary propagated for display and audit.
    pub discrepancy_summary: String,
}

/// Evaluates the 10-class sync conflict resolution matrix.
///
/// Guarantees that `preserve_original` is always `true` and that reversal/storno
/// is represented as a separate [`ExplicitStornoCommand`].
#[must_use]
pub fn resolve_sync_conflict(ctx: &SyncConflictContext) -> SyncConflictResolution {
    let storno = |reason: &str| {
        Some(ExplicitStornoCommand {
            original_document_id: ctx.original_document_id.clone(),
            reason: reason.to_owned(),
        })
    };

    let (disposition, requires_separate_command, storno_command, available_actions) =
        match ctx.class {
            SyncConflictClass::DifferentDocumentFields => (
                ConflictDisposition::AutoMerge,
                false,
                None,
                vec![ConflictAction::AcceptAutoMerge],
            ),
            SyncConflictClass::SameLineItemConcurrentEdit => (
                ConflictDisposition::ManualReview,
                false,
                None,
                vec![ConflictAction::PickLineVersion],
            ),
            SyncConflictClass::ClosedPeriod => (
                ConflictDisposition::RequireSeparateStorno,
                true,
                storno("closed period forbids direct overwrite; issue separate storno"),
                vec![
                    ConflictAction::IssueStornoCommand,
                    ConflictAction::CreateAdjustmentDocument,
                ],
            ),
            SyncConflictClass::FifoShortage => (
                ConflictDisposition::BlockPendingResolution,
                true,
                None,
                vec![
                    ConflictAction::ReconcileStock,
                    ConflictAction::CreateAdjustmentDocument,
                ],
            ),
            SyncConflictClass::LateReceiptArrival => (
                ConflictDisposition::PreserveAndAdjust,
                true,
                None,
                vec![
                    ConflictAction::CreateAdjustmentDocument,
                    ConflictAction::ReconcileStock,
                ],
            ),
            SyncConflictClass::FiscalFieldsMismatch => (
                ConflictDisposition::ManualReview,
                true,
                storno("fiscal fields mismatch requires explicit corrective storno"),
                vec![
                    ConflictAction::IssueStornoCommand,
                    ConflictAction::EscalateToAdmin,
                ],
            ),
            SyncConflictClass::DuplicateDocumentNumber => (
                ConflictDisposition::RejectDuplicate,
                true,
                None,
                vec![ConflictAction::RenumberDocument],
            ),
            SyncConflictClass::SealedDocument => (
                ConflictDisposition::RequireSeparateStorno,
                true,
                storno("sealed document is immutable; issue separate storno"),
                vec![ConflictAction::IssueStornoCommand],
            ),
            SyncConflictClass::ArchiveReferenceMismatch => (
                ConflictDisposition::QuarantineForVerification,
                true,
                None,
                vec![
                    ConflictAction::VerifyArchiveReference,
                    ConflictAction::EscalateToAdmin,
                ],
            ),
            SyncConflictClass::RevokedPermissions => (
                ConflictDisposition::RejectUnauthorized,
                true,
                None,
                vec![ConflictAction::EscalateToAdmin],
            ),
        };

    SyncConflictResolution {
        class: ctx.class,
        disposition,
        preserve_original: true,
        requires_separate_command,
        storno_command,
        available_actions,
        discrepancy_summary: ctx.discrepancy_summary.clone(),
    }
}

/// Posting confirmation and active accounting-period boundary checked when resolving
/// a [`SyncConflictClass::ClosedPeriod`] sync conflict (`K22`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedPeriodCheck {
    /// Period of the incoming operation (`YYYY-MM` or `YYYY-MM-DD`).
    pub document_period: String,
    /// Latest closed accounting period boundary (`YYYY-MM` or `YYYY-MM-DD`).
    pub closed_until_period: String,
    /// `true` iff the operation is already posted/confirmed in the ledger;
    /// `false` for unconfirmed/provisional local operations.
    pub is_posted: bool,
}

fn normalize_period_month(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let month = if bytes.len() == 7 {
        trimmed
    } else if bytes.len() == 10
        && bytes[7] == b'-'
        && bytes[8].is_ascii_digit()
        && bytes[9].is_ascii_digit()
    {
        &trimmed[..7]
    } else {
        return None;
    };
    let mb = month.as_bytes();
    let valid_year = mb[..4].iter().all(u8::is_ascii_digit);
    let valid_sep = mb[4] == b'-';
    let valid_month = mb[5..7].iter().all(u8::is_ascii_digit)
        && matches!((mb[5] - b'0') * 10 + (mb[6] - b'0'), 1..=12);
    (valid_year && valid_sep && valid_month).then_some(month)
}

/// Evaluates whether `document_period` falls inside or on `closed_until_period`.
///
/// Fails closed (`None`) when either period string is malformed or missing.
#[must_use]
pub fn is_period_closed(document_period: &str, closed_until_period: &str) -> Option<bool> {
    let doc_month = normalize_period_month(document_period)?;
    let closed_month = normalize_period_month(closed_until_period)?;
    Some(doc_month <= closed_month)
}

/// Resolves a sync conflict with explicit posting-state and live period-boundary checks.
///
/// Guarantees:
/// - No automatic accounting movement is ever emitted on a closed operation.
/// - For [`SyncConflictClass::ClosedPeriod`] on an **unconfirmed** operation
///   (`is_posted == false`), NO storno command is created — it is held in
///   [`ConflictDisposition::BlockPendingResolution`] with open-period adjustment only.
/// - For [`SyncConflictClass::ClosedPeriod`] on a **posted** operation
///   (`is_posted == true`), the original stays intact and only a separate explicit
///   correction/storno is offered.
/// - Missing or malformed period strings fail closed without issuing storno.
/// - If `document_period > closed_until_period`, returns [`ConflictDisposition::ManualReview`]
///   without automatic posting or storno so callers re-verify against the live boundary.
#[must_use]
pub fn resolve_closed_period_conflict(
    ctx: &SyncConflictContext,
    check: &ClosedPeriodCheck,
) -> SyncConflictResolution {
    if ctx.class != SyncConflictClass::ClosedPeriod {
        return resolve_sync_conflict(ctx);
    }

    match is_period_closed(&check.document_period, &check.closed_until_period) {
        None => SyncConflictResolution {
            class: ctx.class,
            disposition: ConflictDisposition::BlockPendingResolution,
            preserve_original: true,
            requires_separate_command: true,
            storno_command: None,
            available_actions: vec![ConflictAction::CreateAdjustmentDocument],
            discrepancy_summary: format!(
                "{} (invalid or missing period boundary; held without storno)",
                ctx.discrepancy_summary
            ),
        },
        Some(false) => SyncConflictResolution {
            class: ctx.class,
            disposition: ConflictDisposition::ManualReview,
            preserve_original: true,
            requires_separate_command: true,
            storno_command: None,
            available_actions: vec![ConflictAction::CreateAdjustmentDocument],
            discrepancy_summary: format!(
                "{} (period {} is after closed boundary {}; re-verify before posting)",
                ctx.discrepancy_summary, check.document_period, check.closed_until_period
            ),
        },
        Some(true) if !check.is_posted => SyncConflictResolution {
            class: ctx.class,
            disposition: ConflictDisposition::BlockPendingResolution,
            preserve_original: true,
            requires_separate_command: true,
            storno_command: None,
            available_actions: vec![ConflictAction::CreateAdjustmentDocument],
            discrepancy_summary: format!(
                "{} (unconfirmed operation in closed period {}; held without storno)",
                ctx.discrepancy_summary, check.closed_until_period
            ),
        },
        Some(true) => SyncConflictResolution {
            class: ctx.class,
            disposition: ConflictDisposition::RequireSeparateStorno,
            preserve_original: true,
            requires_separate_command: true,
            storno_command: Some(ExplicitStornoCommand {
                original_document_id: ctx.original_document_id.clone(),
                reason: format!(
                    "posted operation in closed period {} requires separate explicit correction/storno",
                    check.closed_until_period
                ),
            }),
            available_actions: vec![
                ConflictAction::IssueStornoCommand,
                ConflictAction::CreateAdjustmentDocument,
            ],
            discrepancy_summary: ctx.discrepancy_summary.clone(),
        },
    }
}

/// Separate late-receipt basis proposed after a prior confirmed consumption (`K23`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LateReceiptBasis {
    /// Separate document identifier of the late receipt/arrival.
    pub receipt_document_id: String,
    /// Positive quantity delivered by the late receipt (`10^6` micro-units).
    pub received_qty: QtyMicro,
    /// Proposed adjusted valuation (must share currency with prior valuation).
    pub adjusted_valuation: Money,
    /// Audit reason linking the revaluation to the late receipt.
    pub revaluation_reason: String,
}

/// Lot balance, history, and optional late-receipt basis checked before applying
/// a competing outbound command (`K23`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotConsumptionCheck {
    /// Lot identifier being consumed.
    pub lot_id: String,
    /// Currently available confirmed balance (`10^6` micro-units).
    pub available_qty: QtyMicro,
    /// Quantity requested by the competing second command (`10^6` micro-units).
    pub requested_qty: QtyMicro,
    /// Confirmed valuation recorded before the competing command or late receipt.
    pub prior_valuation: Money,
    /// `true` iff an earlier confirmed consumption already touched this lot.
    pub has_confirmed_consumption: bool,
    /// Optional late receipt basis registered after consumption.
    pub late_receipt: Option<LateReceiptBasis>,
}

/// Explicit separate revaluation basis preserving the prior valuation (`K23`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevaluationBasis {
    /// Original preserved document identifier.
    pub original_document_id: String,
    /// Lot identifier affected by the late receipt.
    pub lot_id: String,
    /// Document identifier of the late receipt serving as the basis.
    pub receipt_document_id: String,
    /// Preserved valuation prior to revaluation.
    pub prior_valuation: Money,
    /// Proposed valuation derived from the late receipt.
    pub proposed_valuation: Money,
    /// Signed difference `proposed.minor - prior.minor` in ISO 4217 minor units.
    pub valuation_delta_minor: i128,
    /// Audit explanation for the revaluation basis.
    pub reason: String,
}

/// Result of [`resolve_lot_conflict`], keeping [`SyncConflictResolution`] unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotConflictOutcome {
    /// Standard matrix resolution (always preserves original).
    pub resolution: SyncConflictResolution,
    /// Prior confirmed valuation retained for audit and comparison.
    pub prior_valuation: Money,
    /// Separate revaluation basis when a valid late receipt is present.
    pub revaluation_basis: Option<RevaluationBasis>,
}

fn build_revaluation_basis(
    ctx: &SyncConflictContext,
    check: &LotConsumptionCheck,
) -> Result<Option<RevaluationBasis>, &'static str> {
    let Some(receipt) = check.late_receipt.as_ref() else {
        return Ok(None);
    };
    if receipt.receipt_document_id.trim().is_empty()
        || receipt.revaluation_reason.trim().is_empty()
        || receipt.received_qty.raw() <= 0
    {
        return Err("invalid late receipt basis");
    }
    if receipt.adjusted_valuation.currency != check.prior_valuation.currency {
        return Err("late receipt currency mismatch");
    }
    let delta =
        i128::from(receipt.adjusted_valuation.minor) - i128::from(check.prior_valuation.minor);
    Ok(Some(RevaluationBasis {
        original_document_id: ctx.original_document_id.clone(),
        lot_id: check.lot_id.clone(),
        receipt_document_id: receipt.receipt_document_id.clone(),
        prior_valuation: check.prior_valuation,
        proposed_valuation: receipt.adjusted_valuation,
        valuation_delta_minor: delta,
        reason: receipt.revaluation_reason.clone(),
    }))
}

/// Resolves [`SyncConflictClass::FifoShortage`] and [`SyncConflictClass::LateReceiptArrival`]
/// by checking lot balance and consumption history before applying a second command (`K23`).
///
/// Guarantees:
/// - The competing second issue is never posted automatically.
/// - `prior_valuation` is always preserved intact.
/// - A valid late receipt is attached as a separate [`RevaluationBasis`] instead of mutating
///   the original valuation in place.
/// - Missing/invalid lot state, qty, receipt basis, or currency mismatch fails closed in
///   [`ConflictDisposition::BlockPendingResolution`].
#[must_use]
pub fn resolve_lot_conflict(
    ctx: &SyncConflictContext,
    check: &LotConsumptionCheck,
) -> LotConflictOutcome {
    let hold = |disposition, actions, summary: String, revaluation_basis| LotConflictOutcome {
        resolution: SyncConflictResolution {
            class: ctx.class,
            disposition,
            preserve_original: true,
            requires_separate_command: true,
            storno_command: None,
            available_actions: actions,
            discrepancy_summary: summary,
        },
        prior_valuation: check.prior_valuation,
        revaluation_basis,
    };

    if !matches!(
        ctx.class,
        SyncConflictClass::FifoShortage | SyncConflictClass::LateReceiptArrival
    ) {
        return LotConflictOutcome {
            resolution: resolve_sync_conflict(ctx),
            prior_valuation: check.prior_valuation,
            revaluation_basis: None,
        };
    }

    if check.lot_id.trim().is_empty()
        || check.available_qty.raw() < 0
        || check.requested_qty.raw() <= 0
    {
        return hold(
            ConflictDisposition::BlockPendingResolution,
            vec![ConflictAction::ReconcileStock],
            format!(
                "{} (invalid lot balance or requested quantity; competing issue held)",
                ctx.discrepancy_summary
            ),
            None,
        );
    }

    let (revaluation_basis, receipt_err) = match build_revaluation_basis(ctx, check) {
        Ok(basis) => (basis, None),
        Err(msg) => (None, Some(msg)),
    };

    match ctx.class {
        SyncConflictClass::FifoShortage => {
            if let Some(err) = receipt_err {
                return hold(
                    ConflictDisposition::BlockPendingResolution,
                    vec![
                        ConflictAction::ReconcileStock,
                        ConflictAction::CreateAdjustmentDocument,
                    ],
                    format!("{} ({err}; competing issue held)", ctx.discrepancy_summary),
                    None,
                );
            }
            if check.requested_qty.raw() > check.available_qty.raw() {
                let suffix = if revaluation_basis.is_some() {
                    "insufficient lot balance; competing issue held with separate revaluation basis"
                } else {
                    "insufficient lot balance; competing issue held pending reconciliation"
                };
                hold(
                    ConflictDisposition::BlockPendingResolution,
                    vec![
                        ConflictAction::ReconcileStock,
                        ConflictAction::CreateAdjustmentDocument,
                    ],
                    format!("{} ({suffix})", ctx.discrepancy_summary),
                    revaluation_basis,
                )
            } else {
                hold(
                    ConflictDisposition::ManualReview,
                    vec![ConflictAction::ReconcileStock],
                    format!(
                        "{} (lot balance covers request; re-verify history before applying second command)",
                        ctx.discrepancy_summary
                    ),
                    revaluation_basis,
                )
            }
        }
        SyncConflictClass::LateReceiptArrival => {
            if let Some(err) = receipt_err {
                return hold(
                    ConflictDisposition::BlockPendingResolution,
                    vec![ConflictAction::ReconcileStock],
                    format!(
                        "{} ({err}; held without revaluation)",
                        ctx.discrepancy_summary
                    ),
                    None,
                );
            }
            if !check.has_confirmed_consumption || revaluation_basis.is_none() {
                return hold(
                    ConflictDisposition::BlockPendingResolution,
                    vec![ConflictAction::ReconcileStock],
                    format!(
                        "{} (missing confirmed consumption history or late receipt basis)",
                        ctx.discrepancy_summary
                    ),
                    None,
                );
            }
            hold(
                ConflictDisposition::PreserveAndAdjust,
                vec![
                    ConflictAction::CreateAdjustmentDocument,
                    ConflictAction::ReconcileStock,
                ],
                format!(
                    "{} (prior valuation preserved; late receipt recorded as separate revaluation basis)",
                    ctx.discrepancy_summary
                ),
                revaluation_basis,
            )
        }
        _ => unreachable!("handled above"),
    }
}

/// Single counterparty field comparison used when resolving
/// [`SyncConflictClass::FiscalFieldsMismatch`] (`K24`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalFieldDiff {
    /// Canonical field name (e.g. tax id, bank account, tax regime, or contact note).
    pub field_name: String,
    /// Common ancestor value before offline divergence.
    pub base_value: String,
    /// Value submitted by the local device.
    pub local_value: String,
    /// Current value persisted on the server.
    pub server_value: String,
    /// `true` for accounting/fiscal fields that require re-verification and recalculation.
    pub affects_accounting: bool,
}

/// Input payload for checking concurrent counterparty edits (`K24`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalReconciliationCheck {
    /// Counterparty identifier whose card must not be overwritten in place.
    pub counterparty_id: String,
    /// Field-level differences detected between local and server edits.
    pub field_diffs: Vec<FiscalFieldDiff>,
}

/// Outcome of [`resolve_fiscal_fields_conflict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalReconciliationOutcome {
    /// Standard matrix resolution (`preserve_original` is always `true`).
    pub resolution: SyncConflictResolution,
    /// Accounting-relevant field names that diverged between local and server.
    pub changed_fiscal_fields: Vec<String>,
    /// `true` when dependent documents must be recalculated after explicit resolution.
    pub requires_recalculation: bool,
}

/// Re-verifies accounting-relevant counterparty fields without overwriting the
/// disputed card in place (`K24`).
#[must_use]
pub fn resolve_fiscal_fields_conflict(
    ctx: &SyncConflictContext,
    check: &FiscalReconciliationCheck,
) -> FiscalReconciliationOutcome {
    if ctx.class != SyncConflictClass::FiscalFieldsMismatch {
        return FiscalReconciliationOutcome {
            resolution: resolve_sync_conflict(ctx),
            changed_fiscal_fields: Vec::new(),
            requires_recalculation: false,
        };
    }

    if check.counterparty_id.trim().is_empty() || check.field_diffs.is_empty() {
        return FiscalReconciliationOutcome {
            resolution: SyncConflictResolution {
                class: ctx.class,
                disposition: ConflictDisposition::ManualReview,
                preserve_original: true,
                requires_separate_command: true,
                storno_command: None,
                available_actions: vec![ConflictAction::EscalateToAdmin],
                discrepancy_summary: format!(
                    "{} (missing counterparty id or field diff; held without overwrite)",
                    ctx.discrepancy_summary
                ),
            },
            changed_fiscal_fields: Vec::new(),
            requires_recalculation: true,
        };
    }

    let mut changed_fiscal_fields: Vec<String> = check
        .field_diffs
        .iter()
        .filter(|d| d.affects_accounting && d.local_value != d.server_value)
        .map(|d| d.field_name.clone())
        .collect();
    changed_fiscal_fields.sort();
    changed_fiscal_fields.dedup();

    if !changed_fiscal_fields.is_empty() {
        let mut resolution = resolve_sync_conflict(ctx);
        resolution.discrepancy_summary = format!(
            "{} (accounting fields diverged: {}; card preserved pending review)",
            ctx.discrepancy_summary,
            changed_fiscal_fields.join(", ")
        );
        return FiscalReconciliationOutcome {
            resolution,
            changed_fiscal_fields,
            requires_recalculation: true,
        };
    }

    FiscalReconciliationOutcome {
        resolution: SyncConflictResolution {
            class: ctx.class,
            disposition: ConflictDisposition::ManualReview,
            preserve_original: true,
            requires_separate_command: true,
            storno_command: None,
            available_actions: vec![ConflictAction::AcceptAutoMerge],
            discrepancy_summary: format!(
                "{} (no accounting-relevant field divergence; confirm before updating card)",
                ctx.discrepancy_summary
            ),
        },
        changed_fiscal_fields,
        requires_recalculation: false,
    }
}

/// Input payload for checking duplicate-by-basis before allocating a free document number (`K24`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateNumberCheck {
    /// Document numbering series.
    pub series: String,
    /// Number claimed by the incoming local document.
    pub requested_number: String,
    /// Canonical basis digest identifying the incoming document's payload.
    pub basis_digest: String,
    /// Existing document already holding `(series, requested_number)`, if any.
    pub existing_document_id: Option<String>,
    /// Canonical basis digest of the existing document, if available.
    pub existing_basis_digest: Option<String>,
    /// Candidate free number in the same series (never issued for a matched duplicate).
    pub suggested_free_number: Option<String>,
}

/// Explicit decision produced by [`resolve_duplicate_number_conflict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuplicateNumberDecision {
    /// Same basis already exists; link to it instead of issuing a new number or movement.
    LinkExistingDuplicate {
        /// Identifier of the already persisted matching document.
        existing_document_id: String,
    },
    /// Different basis collided on the occupied number; require explicit renumber.
    AssignFreeNumber {
        /// Distinct free number proposed in the same series.
        free_number: String,
    },
    /// Cannot safely link or renumber automatically; hold for manual review.
    HoldForManualReview,
}

/// Outcome of [`resolve_duplicate_number_conflict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateNumberOutcome {
    /// Standard matrix resolution (`RejectDuplicate`, `preserve_original == true`).
    pub resolution: SyncConflictResolution,
    /// Basis-aware duplicate or renumber decision.
    pub decision: DuplicateNumberDecision,
    /// Always `true`: no duplicate accounting movement may be emitted automatically.
    pub duplicate_movement_blocked: bool,
}

/// Checks for a duplicate document by basis before offering a free number (`K24`).
///
/// Guarantees:
/// - A matching basis always links to the existing document without consuming a new number.
/// - A missing existing basis digest fails closed into [`DuplicateNumberDecision::HoldForManualReview`].
/// - No automatic duplicate accounting movement is ever emitted.
#[must_use]
pub fn resolve_duplicate_number_conflict(
    ctx: &SyncConflictContext,
    check: &DuplicateNumberCheck,
) -> DuplicateNumberOutcome {
    if ctx.class != SyncConflictClass::DuplicateDocumentNumber {
        return DuplicateNumberOutcome {
            resolution: resolve_sync_conflict(ctx),
            decision: DuplicateNumberDecision::HoldForManualReview,
            duplicate_movement_blocked: true,
        };
    }

    let make = |decision, detail: &str| {
        let mut resolution = resolve_sync_conflict(ctx);
        resolution.discrepancy_summary = format!("{} ({detail})", ctx.discrepancy_summary);
        DuplicateNumberOutcome {
            resolution,
            decision,
            duplicate_movement_blocked: true,
        }
    };

    if check.series.trim().is_empty()
        || check.requested_number.trim().is_empty()
        || check.basis_digest.trim().is_empty()
    {
        return make(
            DuplicateNumberDecision::HoldForManualReview,
            "missing series, requested number, or basis digest; held without renumbering",
        );
    }

    let Some(existing_id) = check
        .existing_document_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return make(
            DuplicateNumberDecision::HoldForManualReview,
            "no existing document holder provided; verify series registry manually",
        );
    };

    let Some(existing_digest) = check
        .existing_basis_digest
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return make(
            DuplicateNumberDecision::HoldForManualReview,
            "existing document basis digest missing; cannot verify duplicate before renumber",
        );
    };

    if existing_digest == check.basis_digest.trim() {
        return make(
            DuplicateNumberDecision::LinkExistingDuplicate {
                existing_document_id: existing_id.to_owned(),
            },
            "basis matches existing document; link duplicate without new number or movement",
        );
    }

    if let Some(free) = check
        .suggested_free_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != check.requested_number.trim())
    {
        return make(
            DuplicateNumberDecision::AssignFreeNumber {
                free_number: free.to_owned(),
            },
            "distinct basis collided on occupied number; confirm free number explicitly",
        );
    }

    make(
        DuplicateNumberDecision::HoldForManualReview,
        "distinct basis collided on occupied number and no valid free number is available",
    )
}

/// Distinguishes the two archive conflict cases handled in reconciliation (`K25`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveConflictKind {
    /// Referenced master-data entity (e.g. warehouse) was archived; explicit active
    /// replacement is allowed with mandatory re-verification before posting.
    ArchivedReference {
        /// Entity kind (for example `"warehouse"`).
        entity_kind: String,
        /// Archived entity identifier currently referenced by the document.
        archived_id: String,
        /// Optional candidate replacement identifier selected by the user.
        replacement_id: Option<String>,
        /// `true` iff the candidate replacement is currently active (not archived).
        replacement_is_active: bool,
    },
    /// Linked archive source reference or digest changed; dependent actions must be
    /// suspended and the altered source must never be substituted as the new original.
    SourceReferenceMismatch {
        /// Archive source identifier.
        source_id: String,
        /// Expected digest recorded on the original document.
        expected_hash: String,
        /// Observed digest of the incoming/changed archive source.
        actual_hash: String,
    },
}

/// Explicit decision produced by [`resolve_archive_conflict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveResolutionDecision {
    /// Explicit active replacement accepted for review; posting still requires re-verification.
    AllowExplicitReplacement {
        /// Active replacement entity identifier distinct from the archived entity.
        replacement_id: String,
    },
    /// Archived entity has no valid active replacement yet; keep draft without posting.
    HoldPendingRestoreOrReplacement,
    /// Archive source mismatch or invalid verification metadata; suspend dependent actions.
    SuspendDependentAction,
}

/// Outcome of [`resolve_archive_conflict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveConflictOutcome {
    /// Standard matrix resolution (`preserve_original` is always `true`).
    pub resolution: SyncConflictResolution,
    /// Specific handling decision distinguishing archived reference vs source mismatch.
    pub decision: ArchiveResolutionDecision,
    /// Always `false`: an altered archive source is never substituted as the new original.
    pub allow_source_substitution: bool,
    /// Always `true` until explicit re-verification completes.
    pub dependent_action_blocked: bool,
    /// Always `true`: posting/dependent actions require explicit re-verification.
    pub requires_reverification: bool,
}

/// Resolves both archive conflict cases (`K25`) while keeping `resolve_sync_conflict` unchanged.
///
/// Guarantees:
/// - Archived reference (e.g. warehouse) may be replaced only with a distinct, active entity
///   and still requires re-verification before posting.
/// - Changed archive source never substitutes as the new original and suspends dependent actions
///   in [`ConflictDisposition::QuarantineForVerification`].
#[must_use]
pub fn resolve_archive_conflict(
    ctx: &SyncConflictContext,
    kind: &ArchiveConflictKind,
) -> ArchiveConflictOutcome {
    if ctx.class != SyncConflictClass::ArchiveReferenceMismatch {
        return ArchiveConflictOutcome {
            resolution: resolve_sync_conflict(ctx),
            decision: ArchiveResolutionDecision::SuspendDependentAction,
            allow_source_substitution: false,
            dependent_action_blocked: true,
            requires_reverification: true,
        };
    }

    match kind {
        ArchiveConflictKind::ArchivedReference {
            entity_kind,
            archived_id,
            replacement_id,
            replacement_is_active,
        } => {
            let valid_target = !entity_kind.trim().is_empty() && !archived_id.trim().is_empty();
            let valid_replacement = if valid_target && *replacement_is_active {
                replacement_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != archived_id.trim())
            } else {
                None
            };

            if let Some(rep) = valid_replacement {
                ArchiveConflictOutcome {
                    resolution: SyncConflictResolution {
                        class: ctx.class,
                        disposition: ConflictDisposition::ManualReview,
                        preserve_original: true,
                        requires_separate_command: true,
                        storno_command: None,
                        available_actions: vec![
                            ConflictAction::VerifyArchiveReference,
                            ConflictAction::EscalateToAdmin,
                        ],
                        discrepancy_summary: format!(
                            "{} (archived {} {}; explicit active replacement {} requires re-verification)",
                            ctx.discrepancy_summary,
                            entity_kind.trim(),
                            archived_id.trim(),
                            rep
                        ),
                    },
                    decision: ArchiveResolutionDecision::AllowExplicitReplacement {
                        replacement_id: rep.to_owned(),
                    },
                    allow_source_substitution: false,
                    dependent_action_blocked: true,
                    requires_reverification: true,
                }
            } else {
                let mut resolution = resolve_sync_conflict(ctx);
                resolution.discrepancy_summary = format!(
                    "{} (archived reference lacks valid active distinct replacement; held without posting)",
                    ctx.discrepancy_summary
                );
                ArchiveConflictOutcome {
                    resolution,
                    decision: ArchiveResolutionDecision::HoldPendingRestoreOrReplacement,
                    allow_source_substitution: false,
                    dependent_action_blocked: true,
                    requires_reverification: true,
                }
            }
        }
        ArchiveConflictKind::SourceReferenceMismatch {
            source_id,
            expected_hash,
            actual_hash,
        } => {
            let mut resolution = resolve_sync_conflict(ctx);
            let detail = if source_id.trim().is_empty()
                || expected_hash.trim().is_empty()
                || actual_hash.trim().is_empty()
            {
                "missing archive source id or digest; dependent action suspended"
            } else if expected_hash.trim() != actual_hash.trim() {
                "archive source digest mismatch; altered source rejected as new original"
            } else {
                "archive source digest matches expected; reopen explicitly after verification"
            };
            resolution.discrepancy_summary = format!("{} ({detail})", ctx.discrepancy_summary);
            ArchiveConflictOutcome {
                resolution,
                decision: ArchiveResolutionDecision::SuspendDependentAction,
                allow_source_substitution: false,
                dependent_action_blocked: true,
                requires_reverification: true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(class: SyncConflictClass, summary: &str) -> SyncConflictContext {
        SyncConflictContext {
            class,
            original_document_id: "doc_01J00000000000000000000501".to_owned(),
            discrepancy_summary: summary.to_owned(),
        }
    }

    #[test]
    fn all_ten_conflict_classes_preserve_original_and_return_expected_disposition() {
        let cases = [
            (
                SyncConflictClass::DifferentDocumentFields,
                ConflictDisposition::AutoMerge,
                false,
                false,
            ),
            (
                SyncConflictClass::SameLineItemConcurrentEdit,
                ConflictDisposition::ManualReview,
                false,
                false,
            ),
            (
                SyncConflictClass::ClosedPeriod,
                ConflictDisposition::RequireSeparateStorno,
                true,
                true,
            ),
            (
                SyncConflictClass::FifoShortage,
                ConflictDisposition::BlockPendingResolution,
                true,
                false,
            ),
            (
                SyncConflictClass::LateReceiptArrival,
                ConflictDisposition::PreserveAndAdjust,
                true,
                false,
            ),
            (
                SyncConflictClass::FiscalFieldsMismatch,
                ConflictDisposition::ManualReview,
                true,
                true,
            ),
            (
                SyncConflictClass::DuplicateDocumentNumber,
                ConflictDisposition::RejectDuplicate,
                true,
                false,
            ),
            (
                SyncConflictClass::SealedDocument,
                ConflictDisposition::RequireSeparateStorno,
                true,
                true,
            ),
            (
                SyncConflictClass::ArchiveReferenceMismatch,
                ConflictDisposition::QuarantineForVerification,
                true,
                false,
            ),
            (
                SyncConflictClass::RevokedPermissions,
                ConflictDisposition::RejectUnauthorized,
                true,
                false,
            ),
        ];

        assert_eq!(cases.len(), 10);
        for (class, expected_disposition, expected_separate, expects_storno) in cases {
            let res = resolve_sync_conflict(&ctx(class, "test discrepancy"));
            assert_eq!(res.class, class);
            assert_eq!(res.disposition, expected_disposition);
            assert!(res.preserve_original, "{class:?} must preserve original");
            assert_eq!(res.requires_separate_command, expected_separate);
            assert_eq!(res.storno_command.is_some(), expects_storno);
            assert!(!res.available_actions.is_empty());
            if let Some(storno) = res.storno_command {
                assert_eq!(
                    storno.original_document_id,
                    "doc_01J00000000000000000000501"
                );
                assert!(!storno.reason.is_empty());
            }
        }
    }

    #[test]
    fn closed_period_distinguishes_unconfirmed_vs_posted_and_validates_boundary() {
        let base_ctx = ctx(
            SyncConflictClass::ClosedPeriod,
            "K22 closed period conflict",
        );

        // Unconfirmed operation in a closed period (exact boundary YYYY-MM-DD vs YYYY-MM):
        // MUST NOT emit storno command and MUST hold original without automatic movement.
        let unconfirmed = resolve_closed_period_conflict(
            &base_ctx,
            &ClosedPeriodCheck {
                document_period: "2026-03-31".to_owned(),
                closed_until_period: "2026-03".to_owned(),
                is_posted: false,
            },
        );
        assert_eq!(
            unconfirmed.disposition,
            ConflictDisposition::BlockPendingResolution
        );
        assert!(unconfirmed.preserve_original);
        assert!(unconfirmed.requires_separate_command);
        assert!(
            unconfirmed.storno_command.is_none(),
            "unconfirmed operation must never generate a storno command"
        );
        assert_eq!(
            unconfirmed.available_actions,
            vec![ConflictAction::CreateAdjustmentDocument]
        );
        assert!(
            !unconfirmed
                .available_actions
                .contains(&ConflictAction::IssueStornoCommand)
        );

        // Posted operation on device 1 before device 2 syncs in closed period:
        // Original is preserved; only separate explicit correction/storno is offered.
        let posted_check = ClosedPeriodCheck {
            document_period: "2026-02-15".to_owned(),
            closed_until_period: "2026-03".to_owned(),
            is_posted: true,
        };
        let posted = resolve_closed_period_conflict(&base_ctx, &posted_check);
        assert_eq!(
            posted.disposition,
            ConflictDisposition::RequireSeparateStorno
        );
        assert!(posted.preserve_original);
        assert!(posted.requires_separate_command);
        let storno = posted
            .storno_command
            .as_ref()
            .expect("posted closed-period op offers explicit separate storno");
        assert_eq!(storno.original_document_id, base_ctx.original_document_id);
        assert!(
            posted
                .available_actions
                .contains(&ConflictAction::IssueStornoCommand)
        );
        // Repeated evaluation is deterministic and idempotent.
        assert_eq!(
            resolve_closed_period_conflict(&base_ctx, &posted_check),
            posted
        );
        // Compatible pre-change adapter still agrees on posted ClosedPeriod input.
        let legacy = resolve_sync_conflict(&base_ctx);
        assert_eq!(legacy.disposition, posted.disposition);
        assert!(legacy.storno_command.is_some());

        // Document in an open period after closed boundary requires manual re-verification,
        // never automatic posting or storno.
        let open_period = resolve_closed_period_conflict(
            &base_ctx,
            &ClosedPeriodCheck {
                document_period: "2026-04-01".to_owned(),
                closed_until_period: "2026-03".to_owned(),
                is_posted: false,
            },
        );
        assert_eq!(open_period.disposition, ConflictDisposition::ManualReview);
        assert!(open_period.requires_separate_command);
        assert!(open_period.storno_command.is_none());

        // Malformed/empty period boundary fails closed without storno.
        let malformed = resolve_closed_period_conflict(
            &base_ctx,
            &ClosedPeriodCheck {
                document_period: "2026-13".to_owned(),
                closed_until_period: "2026-03".to_owned(),
                is_posted: true,
            },
        );
        assert_eq!(
            malformed.disposition,
            ConflictDisposition::BlockPendingResolution
        );
        assert!(malformed.storno_command.is_none());
        assert_eq!(is_period_closed("2026-03", "2026-03"), Some(true));
        assert_eq!(is_period_closed("2026-04", "2026-03"), Some(false));
        assert_eq!(is_period_closed("", "2026-03"), None);

        // SealedDocument from first device also preserves original and offers separate storno only.
        let sealed = resolve_closed_period_conflict(
            &ctx(SyncConflictClass::SealedDocument, "posted on device 1"),
            &posted_check,
        );
        assert_eq!(
            sealed.disposition,
            ConflictDisposition::RequireSeparateStorno
        );
        assert!(sealed.preserve_original);
        assert!(sealed.storno_command.is_some());
    }

    #[test]
    fn lot_conflict_holds_second_issue_and_attaches_separate_revaluation_basis() {
        use aifina_core::CurrencyCode;

        let prior = Money::new(34_050, CurrencyCode::RUB).expect("valid prior money");
        let adjusted = Money::new(33_550, CurrencyCode::RUB).expect("valid adjusted money");
        let shortage_ctx = ctx(
            SyncConflictClass::FifoShortage,
            "K23 competing last-lot issue",
        );

        // Device 1 consumed the last unit; device 2 requests 1 unit against available 0.
        let shortage_check = LotConsumptionCheck {
            lot_id: "lot_01J00000000000000000000001".to_owned(),
            available_qty: QtyMicro(0),
            requested_qty: QtyMicro(QtyMicro::SCALE),
            prior_valuation: prior,
            has_confirmed_consumption: true,
            late_receipt: None,
        };
        let held = resolve_lot_conflict(&shortage_ctx, &shortage_check);
        assert_eq!(
            held.resolution.disposition,
            ConflictDisposition::BlockPendingResolution
        );
        assert!(held.resolution.preserve_original);
        assert!(held.resolution.requires_separate_command);
        assert!(held.resolution.storno_command.is_none());
        assert_eq!(held.prior_valuation, prior);
        assert!(held.revaluation_basis.is_none());
        assert!(
            held.resolution
                .available_actions
                .contains(&ConflictAction::ReconcileStock)
        );
        // Repeat evaluation is deterministic and idempotent.
        assert_eq!(resolve_lot_conflict(&shortage_ctx, &shortage_check), held);
        // Compatible pre-change adapter agrees on disposition.
        assert_eq!(
            resolve_sync_conflict(&shortage_ctx).disposition,
            held.resolution.disposition
        );

        // Late receipt arrives after confirmed consumption: separate revaluation basis,
        // prior valuation remains intact (340.50 -> 335.50, delta -500 minor).
        let receipt = LateReceiptBasis {
            receipt_document_id: "doc_01J00000000000000000000502".to_owned(),
            received_qty: QtyMicro(QtyMicro::SCALE),
            adjusted_valuation: adjusted,
            revaluation_reason: "late supplier receipt after sealed issue".to_owned(),
        };
        let late_ctx = ctx(
            SyncConflictClass::LateReceiptArrival,
            "K23 late receipt arrival",
        );
        let late_check = LotConsumptionCheck {
            late_receipt: Some(receipt.clone()),
            ..shortage_check.clone()
        };
        let revalued = resolve_lot_conflict(&late_ctx, &late_check);
        assert_eq!(
            revalued.resolution.disposition,
            ConflictDisposition::PreserveAndAdjust
        );
        assert!(revalued.resolution.preserve_original);
        assert!(revalued.resolution.requires_separate_command);
        assert!(revalued.resolution.storno_command.is_none());
        assert_eq!(revalued.prior_valuation, prior);
        let basis = revalued
            .revaluation_basis
            .as_ref()
            .expect("late receipt must produce separate revaluation basis");
        assert_eq!(basis.receipt_document_id, receipt.receipt_document_id);
        assert_eq!(basis.prior_valuation, prior);
        assert_eq!(basis.proposed_valuation, adjusted);
        assert_eq!(basis.valuation_delta_minor, -500);
        assert_eq!(
            resolve_sync_conflict(&late_ctx).disposition,
            revalued.resolution.disposition
        );

        // Even with a late receipt attached, a competing FifoShortage stays held.
        let held_with_basis = resolve_lot_conflict(&shortage_ctx, &late_check);
        assert_eq!(
            held_with_basis.resolution.disposition,
            ConflictDisposition::BlockPendingResolution
        );
        assert_eq!(held_with_basis.prior_valuation, prior);
        assert!(held_with_basis.revaluation_basis.is_some());

        // Exact boundary (requested == available) still requires manual history re-verification.
        let boundary = resolve_lot_conflict(
            &shortage_ctx,
            &LotConsumptionCheck {
                available_qty: QtyMicro(QtyMicro::SCALE),
                ..shortage_check.clone()
            },
        );
        assert_eq!(
            boundary.resolution.disposition,
            ConflictDisposition::ManualReview
        );
        assert!(boundary.resolution.requires_separate_command);

        // Fail-closed cases: invalid qty/lot, currency mismatch, missing history/receipt.
        let invalid_qty = resolve_lot_conflict(
            &shortage_ctx,
            &LotConsumptionCheck {
                requested_qty: QtyMicro(0),
                ..shortage_check.clone()
            },
        );
        assert_eq!(
            invalid_qty.resolution.disposition,
            ConflictDisposition::BlockPendingResolution
        );
        assert!(invalid_qty.revaluation_basis.is_none());

        let currency_mismatch = resolve_lot_conflict(
            &late_ctx,
            &LotConsumptionCheck {
                late_receipt: Some(LateReceiptBasis {
                    adjusted_valuation: Money::new(33_550, CurrencyCode::USD).expect("valid USD"),
                    ..receipt
                }),
                ..shortage_check.clone()
            },
        );
        assert_eq!(
            currency_mismatch.resolution.disposition,
            ConflictDisposition::BlockPendingResolution
        );
        assert!(currency_mismatch.revaluation_basis.is_none());

        let no_history = resolve_lot_conflict(
            &late_ctx,
            &LotConsumptionCheck {
                has_confirmed_consumption: false,
                ..late_check
            },
        );
        assert_eq!(
            no_history.resolution.disposition,
            ConflictDisposition::BlockPendingResolution
        );
        assert!(no_history.revaluation_basis.is_none());
    }

    #[test]
    fn fiscal_fields_and_duplicate_number_preserve_card_and_dedup_by_basis() {
        let fiscal_ctx = ctx(
            SyncConflictClass::FiscalFieldsMismatch,
            "K24 concurrent supplier fiscal edit",
        );
        let fiscal_check = FiscalReconciliationCheck {
            counterparty_id: "pty_01J00000000000000000000001".to_owned(),
            field_diffs: vec![
                FiscalFieldDiff {
                    field_name: "tax_id".to_owned(),
                    base_value: "7700000001".to_owned(),
                    local_value: "7700000002".to_owned(),
                    server_value: "7700000003".to_owned(),
                    affects_accounting: true,
                },
                FiscalFieldDiff {
                    field_name: "contact_phone".to_owned(),
                    base_value: "+70000000001".to_owned(),
                    local_value: "+70000000002".to_owned(),
                    server_value: "+70000000003".to_owned(),
                    affects_accounting: false,
                },
            ],
        };
        let fiscal = resolve_fiscal_fields_conflict(&fiscal_ctx, &fiscal_check);
        assert_eq!(
            fiscal.resolution.disposition,
            ConflictDisposition::ManualReview
        );
        assert!(fiscal.resolution.preserve_original);
        assert!(fiscal.resolution.requires_separate_command);
        assert!(fiscal.resolution.storno_command.is_some());
        assert_eq!(fiscal.changed_fiscal_fields, vec!["tax_id"]);
        assert!(fiscal.requires_recalculation);
        // Repeat evaluation is deterministic; legacy adapter agrees on disposition.
        assert_eq!(
            resolve_fiscal_fields_conflict(&fiscal_ctx, &fiscal_check),
            fiscal
        );
        assert_eq!(
            resolve_sync_conflict(&fiscal_ctx).disposition,
            fiscal.resolution.disposition
        );

        // Non-accounting difference only: card still preserved, no recalculation flagged.
        let descriptive_only = resolve_fiscal_fields_conflict(
            &fiscal_ctx,
            &FiscalReconciliationCheck {
                counterparty_id: "pty_01J00000000000000000000001".to_owned(),
                field_diffs: vec![FiscalFieldDiff {
                    field_name: "contact_phone".to_owned(),
                    base_value: "+70000000001".to_owned(),
                    local_value: "+70000000002".to_owned(),
                    server_value: "+70000000003".to_owned(),
                    affects_accounting: false,
                }],
            },
        );
        assert!(descriptive_only.resolution.preserve_original);
        assert!(descriptive_only.changed_fiscal_fields.is_empty());
        assert!(!descriptive_only.requires_recalculation);
        assert!(descriptive_only.resolution.storno_command.is_none());

        // Missing counterparty id fails closed without overwrite or storno.
        let missing_party = resolve_fiscal_fields_conflict(
            &fiscal_ctx,
            &FiscalReconciliationCheck {
                counterparty_id: "  ".to_owned(),
                field_diffs: fiscal_check.field_diffs,
            },
        );
        assert_eq!(
            missing_party.resolution.disposition,
            ConflictDisposition::ManualReview
        );
        assert!(missing_party.resolution.storno_command.is_none());
        assert!(missing_party.requires_recalculation);

        // DuplicateDocumentNumber: matching basis links existing doc even if a free number is offered.
        let num_ctx = ctx(
            SyncConflictClass::DuplicateDocumentNumber,
            "K24 occupied document number",
        );
        let dup_check = DuplicateNumberCheck {
            series: "INV-2026".to_owned(),
            requested_number: "000105".to_owned(),
            basis_digest: "sha256:aaa111".to_owned(),
            existing_document_id: Some("doc_01J00000000000000000000900".to_owned()),
            existing_basis_digest: Some("sha256:aaa111".to_owned()),
            suggested_free_number: Some("000106".to_owned()),
        };
        let dup = resolve_duplicate_number_conflict(&num_ctx, &dup_check);
        assert_eq!(
            dup.resolution.disposition,
            ConflictDisposition::RejectDuplicate
        );
        assert!(dup.resolution.preserve_original);
        assert!(dup.duplicate_movement_blocked);
        assert_eq!(
            dup.decision,
            DuplicateNumberDecision::LinkExistingDuplicate {
                existing_document_id: "doc_01J00000000000000000000900".to_owned(),
            }
        );
        assert_eq!(resolve_duplicate_number_conflict(&num_ctx, &dup_check), dup);
        assert_eq!(
            resolve_sync_conflict(&num_ctx).disposition,
            dup.resolution.disposition
        );

        // Distinct basis colliding on occupied number proposes the distinct free number.
        let renumber = resolve_duplicate_number_conflict(
            &num_ctx,
            &DuplicateNumberCheck {
                existing_basis_digest: Some("sha256:bbb222".to_owned()),
                ..dup_check.clone()
            },
        );
        assert!(renumber.duplicate_movement_blocked);
        assert_eq!(
            renumber.decision,
            DuplicateNumberDecision::AssignFreeNumber {
                free_number: "000106".to_owned(),
            }
        );

        // Same free number as requested number or missing existing basis digest fails closed.
        let same_free = resolve_duplicate_number_conflict(
            &num_ctx,
            &DuplicateNumberCheck {
                existing_basis_digest: Some("sha256:bbb222".to_owned()),
                suggested_free_number: Some("000105".to_owned()),
                ..dup_check.clone()
            },
        );
        assert_eq!(
            same_free.decision,
            DuplicateNumberDecision::HoldForManualReview
        );

        let missing_digest = resolve_duplicate_number_conflict(
            &num_ctx,
            &DuplicateNumberCheck {
                existing_basis_digest: None,
                ..dup_check
            },
        );
        assert_eq!(
            missing_digest.decision,
            DuplicateNumberDecision::HoldForManualReview
        );
        assert!(missing_digest.duplicate_movement_blocked);
    }

    #[test]
    fn archive_conflict_distinguishes_archived_warehouse_vs_source_mismatch() {
        let arch_ctx = ctx(
            SyncConflictClass::ArchiveReferenceMismatch,
            "K25 archive conflict",
        );

        // Archived warehouse with valid active replacement: replacement allowed pending re-verification.
        let replace_kind = ArchiveConflictKind::ArchivedReference {
            entity_kind: "warehouse".to_owned(),
            archived_id: "whs_01J00000000000000000000001".to_owned(),
            replacement_id: Some("whs_01J00000000000000000000002".to_owned()),
            replacement_is_active: true,
        };
        let replaced = resolve_archive_conflict(&arch_ctx, &replace_kind);
        assert_eq!(
            replaced.resolution.disposition,
            ConflictDisposition::ManualReview
        );
        assert!(replaced.resolution.preserve_original);
        assert!(replaced.resolution.requires_separate_command);
        assert!(replaced.resolution.storno_command.is_none());
        assert!(!replaced.allow_source_substitution);
        assert!(replaced.dependent_action_blocked);
        assert!(replaced.requires_reverification);
        assert_eq!(
            replaced.decision,
            ArchiveResolutionDecision::AllowExplicitReplacement {
                replacement_id: "whs_01J00000000000000000000002".to_owned(),
            }
        );
        assert_eq!(resolve_archive_conflict(&arch_ctx, &replace_kind), replaced);

        // Archived warehouse with inactive replacement or same id fails closed.
        let inactive = resolve_archive_conflict(
            &arch_ctx,
            &ArchiveConflictKind::ArchivedReference {
                entity_kind: "warehouse".to_owned(),
                archived_id: "whs_01J00000000000000000000001".to_owned(),
                replacement_id: Some("whs_01J00000000000000000000002".to_owned()),
                replacement_is_active: false,
            },
        );
        assert_eq!(
            inactive.resolution.disposition,
            ConflictDisposition::QuarantineForVerification
        );
        assert_eq!(
            inactive.decision,
            ArchiveResolutionDecision::HoldPendingRestoreOrReplacement
        );
        assert!(inactive.dependent_action_blocked);

        let same_id = resolve_archive_conflict(
            &arch_ctx,
            &ArchiveConflictKind::ArchivedReference {
                entity_kind: "warehouse".to_owned(),
                archived_id: "whs_01J00000000000000000000001".to_owned(),
                replacement_id: Some("whs_01J00000000000000000000001".to_owned()),
                replacement_is_active: true,
            },
        );
        assert_eq!(
            same_id.decision,
            ArchiveResolutionDecision::HoldPendingRestoreOrReplacement
        );

        // Changed archive source reference: quarantined, never substituted as new original.
        let mismatch_kind = ArchiveConflictKind::SourceReferenceMismatch {
            source_id: "arc_01J00000000000000000000010".to_owned(),
            expected_hash: "sha256:111aaa".to_owned(),
            actual_hash: "sha256:999zzz".to_owned(),
        };
        let mismatch = resolve_archive_conflict(&arch_ctx, &mismatch_kind);
        assert_eq!(
            mismatch.resolution.disposition,
            ConflictDisposition::QuarantineForVerification
        );
        assert!(mismatch.resolution.preserve_original);
        assert!(mismatch.resolution.requires_separate_command);
        assert!(mismatch.resolution.storno_command.is_none());
        assert!(!mismatch.allow_source_substitution);
        assert!(mismatch.dependent_action_blocked);
        assert!(mismatch.requires_reverification);
        assert_eq!(
            mismatch.decision,
            ArchiveResolutionDecision::SuspendDependentAction
        );
        // Compatible pre-change adapter agrees identically on QuarantineForVerification.
        assert_eq!(
            resolve_sync_conflict(&arch_ctx).disposition,
            mismatch.resolution.disposition
        );
        assert_eq!(
            resolve_archive_conflict(&arch_ctx, &mismatch_kind),
            mismatch
        );

        // Missing digest also fails closed without substituting source.
        let missing_hash = resolve_archive_conflict(
            &arch_ctx,
            &ArchiveConflictKind::SourceReferenceMismatch {
                source_id: "arc_01J00000000000000000000010".to_owned(),
                expected_hash: "sha256:111aaa".to_owned(),
                actual_hash: "   ".to_owned(),
            },
        );
        assert_eq!(
            missing_hash.resolution.disposition,
            ConflictDisposition::QuarantineForVerification
        );
        assert!(!missing_hash.allow_source_substitution);
        assert!(missing_hash.dependent_action_blocked);
    }
}
