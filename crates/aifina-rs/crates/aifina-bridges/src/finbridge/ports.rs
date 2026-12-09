//! Read side of the caller's scoped accounting unit of work.
use aifina_core::UnitOfWork;

use super::{
    AccountingScope, OriginalEffect, PostingState, ProjectionError, SettledAdvance, ValidatedFact,
    VatRule,
};

/// Pinned applied receipt. Its VAT basis is available even after a lot is closed.
#[derive(Clone)]
pub struct AppliedReceipt {
    /// Previously committed digest.
    pub economic_digest: String,
    /// Rule used for the posted fact.
    pub vat_rule: VatRule,
}

/// All lookups use the same tenant/org transaction and its consistent read version.
/// Implementations resolve external dimensions at the economic date. The projector
/// only borrows the transaction; its caller owns commit and rollback.
pub trait PostingReadPort: UnitOfWork {
    /// Verified owner of the transaction.
    fn scope(&self) -> &AccountingScope;
    /// Look up a committed posting by source reference in this organization.
    fn applied(&self, source_ref: &str) -> Result<Option<AppliedReceipt>, ProjectionError>;
    /// Look up the posted original by its exact reference.
    fn original(&self, source_ref: &str) -> Result<Option<OriginalEffect>, ProjectionError>;
    /// Resolve a settled advance by source reference and/or document number and date.
    fn advance_rule(&self, advance: &SettledAdvance) -> Result<Option<VatRule>, ProjectionError>;
    /// Read signed policy, temporal aliases and accounting evidence for this fact.
    fn posting_state(&self, fact: &ValidatedFact) -> Result<PostingState, ProjectionError>;
}
