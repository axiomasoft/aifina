//! Pure Layer 0 domain & infrastructure ports facade for AiFina 2.0 (`#![forbid(unsafe_code)]`).
//!
//! Re-exports all universal Layer 0 ports from [`erp_sdk_ports`] (`0 axum`, `0 sqlx`,
//! `0 rusqlite`, `0 tokio`) and adds AiFina-only accounting/statutory/RU port contracts
//! (`bank`, `crypto`, `edo`, `render`, `tabular` bank extensions, `tax_submission`, `ports::payroll`).

#![forbid(unsafe_code)]

pub use erp_sdk_ports::{
    BoxFuture, assistant_metering, cqrs, cqrs_typed, custody, db_error, egress, entitlement,
    events, fencing, hitl, human_proof, integrations, module, ocr, os_secret_store, pack_catalog,
    retention_keyring, scenario, seat_lease, signing, sql, sync_contract, xsd,
};

pub mod bank;
pub mod crypto;
pub mod edo;
pub mod ports;
pub mod render;
pub mod sql_batch;
pub mod tabular;
pub mod tax_submission;
pub mod wire;

pub use erp_sdk_ports::{
    ATCP_V2_SCHEMA_VERSION, AtcpV2Manifest, CadesLevel, CasBlobEntry, ChunkedDictIndexEntry,
    CmsSignature, CommandBus, CommandEnvelope, CommandReceipt, ConfirmationPort, CustodyBlobRef,
    CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict, CustodyPutReceipt,
    DetachedSignatureArtifact, DocumentSigningPort, DualDbSqlTx, EffectivePeriod, EgressHttpMethod,
    EgressPort, EgressRequest, EgressResponse, EntitlementEnvelope, EntitlementMode,
    EntitlementPort, EpochRevocationNotice, ExternalRetentionKeyringPort, FileCustodyPort,
    HitlDecision, HumanActorProof, LicenseHwmState, MandateVerificationRequest,
    MandateVerificationVerdict, MandateVerifierPort, OcrCellBox, OcrExtractedCell,
    OcrExtractionRequest, OcrExtractionResult, OcrPort, OcrSecurityFlag, OfflineSyncOperation,
    OsSecretError, OsSecretStorePort, OutboxEvent, OutboxPort, PackCatalogEntry, PackCatalogPort,
    PackCatalogQuery, ParsedTabularSheet, Proposal, QueryPage, QueryRequest, QuotaCheckVerdict,
    REVOKED_WIPE_SIGNAL, RetentionKeyringError, RevocationSignal, SIGNING_INTENT_MAX_TTL_SECONDS,
    SandboxQuota, SanitizedDbError, SemanticQuery, SignatureRestampPort, SignatureRestampRequest,
    SignatureUpgradePort, SignatureUpgradeRequest, SignatureUpgradeResult, SigningBridgeTransport,
    SigningCertificateDescriptor, SigningDisplayMetadata, SigningIntentEnvelope, SqlCell, SqlParam,
    SqlRow, StructuredDiffPreview, SubjectKeySlotRef, SyncClass, SyncCursor, SyncDeltaEnvelope,
    SyncEnvelopePort, SyncPokeEvent, SyncPullBatch, SyncPushAck, SyncPushBatch, TabularExportSpec,
    TabularInputFormat, TabularParseLimits, TabularParserPort, UiSchemaDocument, UiSchemaProvider,
    VERIFY_ORG_SQL, XsdValidationReport, XsdValidator, XsdViolation, fingerprint_sql,
    is_valid_sas_code, strip_driver_detail_and_hint,
};

pub use bank::{
    AcquiringSlip, AcquiringSlipRegistry, BankConnectionId, BankConnectorPort,
    BankDraftUploadReceipt, BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry,
    SbpDynamicQrTicket, ValidatedPaymentOrder58n,
};
pub use crypto::{
    CmsMetadata, CryptoProvider, DetachedCadesBesSignature, GostCertificateSummary, GostSignerPort,
    OneTimeSignChallenge, SignRequest, SigningSurface, VerificationReport,
};
pub use edo::{
    CounterpartyRoutingInfo, EdoBoxId, EdoDispatchReceipt, EdoEnvelopeRef, EdoEventBatch,
    EdoEventItem, EdoProviderPort, EdoSyncCursor, OutboundEdoPackage, UniversalMessageCode,
};
pub use render::{
    DocumentRenderPort, PdfRenderRequest, StatutoryFormTemplate, StatutoryPdfArtifact,
    StatutoryPdfRenderRequest,
};
pub use tax_submission::{
    EnsIonResponseXml, MchdAttachment, PreparedTksSubmission, TaxAgency, TaxSubmissionPort,
    TksDocflowDelta, TksDocflowItem, TksDocflowState, TksPdoReceipt,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-ports";

/// Runtime-independent licensing contracts.
pub mod licensing {
    pub mod seat_lease;
}
