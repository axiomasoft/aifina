//! Transaction and OCR boundaries for primary documents.
use crate::model::PrimaryDocument;
use crate::ocr::pdf_hidden_span_sanitizer::DecodedPage;
use aifina_authz::bank_memo::UntrustedData;
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::balance::Resource;
use aifina_ports::{
    BoxFuture, CommandReceipt, CustodyBlobRef, FileCustodyPort, OcrExtractionRequest,
    OcrSecurityFlag, SandboxQuota,
};
use std::collections::BTreeMap;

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

    /// Atomically update an existing draft revision with optimistic CAS and optional resource map.
    fn save_revision<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _key: &'a str,
        _expected_draft_revision: i64,
        _document: PrimaryDocument,
        _resources: Option<BTreeMap<PrefixedUlid, Resource>>,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async {
            Err(ProblemDetails::from_code(
                "aifina.docs.revision_unsupported",
                "repository does not support versioned draft updates",
            )
            .with_status(501))
        })
    }

    /// Load the complete graph visible to this tenant, organization and persona.
    fn get<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<PrimaryDocument>, ProblemDetails>>;
}

/// Custody adapter with a trusted malware-scan record for the exact tenant and immutable blob.
pub trait OcrFileCustodyPort: FileCustodyPort {
    /// Return the attested byte length only for a CLEAN blob. Reject unknown or pending status.
    fn clean_size<'a>(
        &'a self,
        org: &'a aifina_core::OrgId,
        source: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<u64, ProblemDetails>>;
}

/// Sandboxed format decoder; quotas apply during decoding, before allocation.
pub trait OcrDecoderPort: Send + Sync {
    /// Decode a QR symbol from the source, if present.
    fn qr_payload(
        &self,
        bytes: &UntrustedData<Vec<u8>>,
        limits: &SandboxQuota,
    ) -> Result<Option<String>, ProblemDetails>;
    /// Decode displayed RGB pages and PDF display-list text with effective paint attributes.
    fn pages(
        &self,
        bytes: &UntrustedData<Vec<u8>>,
        limits: &SandboxQuota,
    ) -> Result<Vec<DecodedPage>, ProblemDetails>;
}

/// Append a tenant-scoped security event without recording the hidden instructions.
pub trait OcrAuditPort: Send + Sync {
    /// Record the suppressed span count before exposing the page to extraction.
    fn record(
        &self,
        request: &OcrExtractionRequest,
        flag: OcrSecurityFlag,
        count: usize,
    ) -> Result<(), ProblemDetails>;
}
