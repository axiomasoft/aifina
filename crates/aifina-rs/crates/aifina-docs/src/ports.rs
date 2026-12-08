//! Transaction boundary implemented by each primary-document store.
use crate::model::PrimaryDocument;
use aifina_core::{DocumentId, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, CommandReceipt};

/// Tenant-scoped document writes and single-document projection.
pub trait PrimaryDocumentRepository: Send + Sync {
    /// Atomically save the validated draft aggregate and idempotent command receipt.
    /// Require a writable ledger draft. Verify the catalog currency exponent and resolve references, locks and dimensions in the context organization.
    fn save<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        document: PrimaryDocument,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>>;

    /// Load the complete graph visible to this tenant, organization and persona.
    fn get<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<PrimaryDocument>, ProblemDetails>>;
}
