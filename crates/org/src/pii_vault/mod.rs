//! 152-FZ `PII Vault`, per-subject `XChaCha20-Poly1305` envelope encryption,
//! `ExternalRetentionKeyringPort` integration, versioned `HMAC-SHA256` blind indexes,
//! 402-FZ / 125-ФЗ / NK RF event-driven retention holds, crash-safe WORM RKN Order No. 179
//! destruction acts (`Typst 0.15.1 PDF/A`), post-cutoff backup replay, and `INV-PII-ZERO-LEDGER`
//! `CommandBus` sanitization (`ADR-013`, `P2.5`).

pub mod blind_index;
pub mod envelope_crypto;
pub mod ledger_sanitizer;
pub mod records;
pub mod replay_and_bundle;
pub mod retention;
pub mod rkn179_act_builder;
pub mod rkn179_verifier;
pub mod ru_profile;
pub mod store_port;
pub mod types;
pub mod vault_orchestrator;
pub mod vault_service;

pub use ru_profile::{Rkn179EvidenceBuilder, Ru152FzProfile};

pub use blind_index::{
    BlindIndexFieldKind, canonicalize_email, canonicalize_inn_fl_12, canonicalize_passport_rf,
    canonicalize_phone_e164, canonicalize_snils_11, compute_blind_index_hmac,
    is_valid_inn_12_digits, is_valid_luhn_digits, is_valid_snils_digits, operational_field_kinds,
};
pub use envelope_crypto::{
    AadContextParts, InMemoryExternalRetentionKeyring, PiiEnvelopeCrypto, SubjectDekPair,
};
pub use ledger_sanitizer::{
    PII_LEAK_VIOLATION_CODE, PiiLeakFinding, PiiLedgerSanitizerMiddleware,
    sanitize_command_envelope, scan_text_for_raw_pii,
};
pub use records::{
    BlindIndexRecord, DestructionActRecord, RetentionHoldRecord, SubjectRecord, VaultCipherRecord,
    VaultKeyRecord,
};
pub use replay_and_bundle::{
    PiiVaultBundle, ReplayReport, SignedWormActEntry, SignedWormActHistory,
    WormDestructionHistorySink, export_pii_vault_bundle, import_pii_vault_bundle_and_reapply,
    reapply_post_cutoff_destruction_acts,
};
pub use retention::{
    check_full_shred_eligibility, check_sod10_litigation_release_vs_shred,
    compute_act_retain_until, compute_candidate_30d_deadline, compute_release_retain_until,
    extend_retention_deadline, retention_bucket_for_iso_date,
};
pub use rkn179_act_builder::{
    Rkn179ActInput, Rkn179BuiltEvidence, Rkn179EntityDetails, Rkn179Signer,
    Rkn179SignerEvidenceMode, build_and_custody_rkn179_evidence, categories_for_destruction_slot,
};
pub use rkn179_verifier::verify_rkn179_evidence_artifacts;
pub use store_port::{
    ArchiveReadRequest, CreateSubjectInput, DestructionAuditAttribution, OperationalReadRequest,
    PiiVaultAuthzContext, PiiVaultReadAuditEntry, PiiVaultStore, ScheduledRetentionMandate,
    SubjectPlaintextPayload,
};
pub use types::{
    CANONICAL_DESTRUCTION_METHOD, CipherSlot, DestructionReasonCode, DestructionSlot, HoldBasis,
    ISPDN_IDENTIFIER, KeySlot, PiiVaultError, RetentionBasis, StatutoryArchivePurpose,
    SubjectCategory, VaultStatus,
};
pub use vault_orchestrator::{
    CrashBoundary, DestructionOpStage, DestructionOpState, DestructionOutcome, DestructionRequest,
    PiiDestructionOrchestrator,
};
pub use vault_service::{
    PiiVaultService, PreparedSubjectBundle, partition_person_pii_payload_bytes,
    validate_core_pii_has_no_operational_fields,
};
