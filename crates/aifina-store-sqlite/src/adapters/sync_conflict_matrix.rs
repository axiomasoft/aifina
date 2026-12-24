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
}
