//! External `RuntimeAuthority` anchors, Ed25519 JCS tokens, PITR/clone fence guard,
//! `ClaimDisasterRecoveryWriterCommand`, and `EffectDispatchGateway` (`ADR-015`, `P2.3 §3.4`).

pub mod cp_authority_issuer;
pub mod dr_promotion;
pub mod effect_dispatch;
pub mod runtime_authority_guard;
pub mod runtime_lineage;
pub mod server_seal_file_anchor;

pub use cp_authority_issuer::{CpAuthorityLedgerState, CpRuntimeAuthorityIssuer};
pub use dr_promotion::{
    ClaimDisasterRecoveryWriterCommand, DrPromotionReport, SignedReconciliationClearance,
};
pub use effect_dispatch::{
    DispatchOutcome, EffectDispatchGateway, ExternalEffectGatewayPort, ExternalEffectSendRequest,
    ExternalGatewayOutcome,
};
pub use runtime_authority_guard::{
    AuthorityBootVerdict, DbRuntimeLineageRow, ExternalAuthorityAnchor, OnPremSealAnchorAdapter,
    RuntimeAuthorityGuard,
};
pub use runtime_lineage::{
    RUNTIME_AUTHORITY_MAX_TTL_MS, RUNTIME_AUTHORITY_VERSION, RuntimeAuthorityTokenPayloadV1,
    RuntimeAuthorityTokenV1, VerifiedAuthorityClaims, external_effect_idempotency_key,
    generate_lineage_uuid_v4,
};
pub use server_seal_file_anchor::{ServerSealAnchorError, ServerSealFileAnchor};
