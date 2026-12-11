//! Pure Layer 0 domain & infrastructure ports for AiFina 2.0 (`#![forbid(unsafe_code)]`).
//!
//! Strictly ZERO runtime/storage/HTTP dependencies (`0 axum`, `0 sqlx`, `0 rusqlite`, `0 tokio`,
//! `0 futures`, `0 async-trait`). Uses a local std-only [`BoxFuture`] alias.
//!
//! Contains:
//! - [`HumanActorProof`] (300s hard cap for `ai_forbidden` legal/banking actions)
//! - CQRS traits: [`CommandBus`], [`SemanticQuery`], [`UiSchemaProvider`], [`OutboxPort`]
//! - Low-level verification/parsing ports: [`CryptoProvider`], [`XsdValidator`], [`TabularParserPort`]
//! - All 10 translated ports from `packages/aifina_ports`:
//!   1. [`GostSignerPort`]
//!   2. [`TaxSubmissionPort`]
//!   3. [`EdoProviderPort`]
//!   4. [`BankConnectorPort`] (strictly zero auto-debit methods!)
//!   5. [`FileCustodyPort`] (WORM + guarded `delete_blob` -> `423 Locked`)
//!   6. [`DocumentRenderPort`]
//!   7. [`TabularParserPort`]
//!   8. [`OcrPort`]
//!   9. [`EntitlementPort`] (5-state `.axlic`)
//!   10. [`EgressPort`]

#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::Pin;

pub mod assistant_metering;
pub mod bank;
pub mod cqrs;
pub mod crypto;
pub mod custody;
pub mod db_error;
pub mod edo;
pub mod egress;
pub mod entitlement;
pub mod hitl;
pub mod human_proof;
pub mod ocr;
pub mod os_secret_store;
pub mod pack_catalog;
pub mod render;
pub mod retention_keyring;
pub mod scenario;
pub mod signing;
pub mod sql;
pub mod sync_contract;
pub mod tabular;
pub mod tax_submission;
pub mod wire;
pub mod xsd;

/// Std-only boxed Send future (eliminates `futures` and `async-trait` from Layer 0).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub use bank::{
    AcquiringSlip, AcquiringSlipRegistry, BankConnectionId, BankConnectorPort,
    BankDraftUploadReceipt, BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry,
    SbpDynamicQrTicket, ValidatedPaymentOrder58n,
};
pub use cqrs::{
    CommandBus, CommandEnvelope, CommandReceipt, OutboxEvent, OutboxPort, QueryPage, QueryRequest,
    SemanticQuery, UiSchemaDocument, UiSchemaProvider,
};
pub use crypto::{
    CadesLevel, CmsMetadata, CmsSignature, CryptoProvider, DetachedCadesBesSignature,
    GostCertificateSummary, GostSignerPort, OneTimeSignChallenge, SignRequest, SigningSurface,
    VerificationReport,
};
pub use custody::{
    CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort,
};
pub use db_error::{SanitizedDbError, fingerprint_sql, strip_driver_detail_and_hint};
pub use edo::{
    CounterpartyRoutingInfo, EdoBoxId, EdoDispatchReceipt, EdoEnvelopeRef, EdoEventBatch,
    EdoEventItem, EdoProviderPort, EdoSyncCursor, OutboundEdoPackage, UniversalMessageCode,
};
pub use egress::{EgressHttpMethod, EgressPort, EgressRequest, EgressResponse};
pub use entitlement::{
    EntitlementEnvelope, EntitlementMode, EntitlementPort, EpochRevocationNotice, LicenseHwmState,
    QuotaCheckVerdict, REVOKED_WIPE_SIGNAL, RevocationSignal,
};
pub use hitl::{ConfirmationPort, HitlDecision, Proposal, StructuredDiffPreview};
pub use human_proof::HumanActorProof;
pub use ocr::{
    OcrCellBox, OcrExtractedCell, OcrExtractionRequest, OcrExtractionResult, OcrPort,
    OcrSecurityFlag,
};
pub use os_secret_store::{OsSecretError, OsSecretStorePort};
pub use pack_catalog::{
    ATCP_V2_SCHEMA_VERSION, AtcpV2Manifest, CasBlobEntry, ChunkedDictIndexEntry, EffectivePeriod,
    PackCatalogEntry, PackCatalogPort, PackCatalogQuery,
};
pub use render::{
    DocumentRenderPort, PdfRenderRequest, StatutoryFormTemplate, StatutoryPdfArtifact,
    StatutoryPdfRenderRequest, TabularExportSpec,
};
pub use retention_keyring::{
    ExternalRetentionKeyringPort, RetentionKeyringError, SubjectKeySlotRef,
};
pub use signing::{
    DetachedSignatureArtifact, DocumentSigningPort, MandateVerificationRequest,
    MandateVerificationVerdict, MandateVerifierPort, SIGNING_INTENT_MAX_TTL_SECONDS,
    SignatureRestampPort, SignatureRestampRequest, SignatureUpgradePort, SignatureUpgradeRequest,
    SignatureUpgradeResult, SigningBridgeTransport, SigningCertificateDescriptor,
    SigningDisplayMetadata, SigningIntentEnvelope, is_valid_sas_code,
};
pub use sql::{DualDbSqlTx, SqlCell, SqlParam, SqlRow, VERIFY_ORG_SQL};
pub use sync_contract::{
    SyncClass, SyncCursor, SyncDeltaEnvelope, SyncEnvelopePort, SyncPokeEvent, SyncPullBatch,
    SyncPushAck, SyncPushBatch,
};
pub use tabular::{
    ParsedTabularSheet, SandboxQuota, TabularInputFormat, TabularParseLimits, TabularParserPort,
};
pub use tax_submission::{
    EnsIonResponseXml, MchdAttachment, PreparedTksSubmission, TaxAgency, TaxSubmissionPort,
    TksDocflowDelta, TksDocflowItem, TksDocflowState, TksPdoReceipt,
};
pub use xsd::{XsdValidationReport, XsdValidator, XsdViolation};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-ports";

pub mod ports;
