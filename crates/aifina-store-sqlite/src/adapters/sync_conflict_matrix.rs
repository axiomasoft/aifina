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
}
