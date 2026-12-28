//! Pure Rust authorization engine (`crates/authz`, `#![forbid(unsafe_code)]`, Layer 0/1):
//! - Complete 85-ability catalog (`authz_ability`) + 9-key `ai_forbidden = true` lock
//! - 8 canonical business personas (`|active_persona| == 1`) + 2 access-admin roles
//! - Synchronous `Pdp` (`<= 2 us` p99), `0 TTL` invalidation via `authz_rules_version`, typed ABAC,
//!   and recursive `BoundaryFreePayloadValidator`
//! - `HumanActorProofVerifier` + 3-barrier `AiForbiddenCommitGuard` + MCP tool registry guard
//! - `AdaptiveSodEngine` (`SOD-01..SOD-10`, `SOLO_FASTTRACK` vs `CONTROLLED_MATRIX`,
//!   `DualControlStore`, `SOD-01` persistent bank latch, `DelegationRecord`, Break-Glass)
//! - `MandatorySecurityRewriter` (dual-leg `is_sensitive` + `OverlaySandbox`), `StickyPayrollRouter`
//!   (`k >= 3` + `2*max <= total`), and fail-closed `AuditReadObligation` (`Δ1`)
//! - Chunk-boundary-safe `PiiScrubber` (`< 0.4 ms` / 4 KB).

#![forbid(unsafe_code)]

pub mod ability_catalog;
mod ability_catalog_part_a;
mod ability_catalog_part_b;
pub mod adaptive_sod;
pub mod bank_memo;
mod boundary_abac;
pub mod human_actor_proof;
pub mod k_anonymity;
mod payroll_aggregation;
pub mod pdp;
mod persona_masks;
pub mod persona_registry;
mod pii_checksums;
pub use pii_checksums::valid_company_tax_id;
pub mod pii_scrubber;
pub mod pii_vault_isolated;
pub mod product_catalogs;
mod role_store;
pub mod sensitive_fls;
mod snapshot_cache;
pub mod sod_approvals;
mod sod_rules;
pub mod spi;
pub mod xpia;

pub use ability_catalog::{
    ABILITY_CATALOG, AI_FORBIDDEN_BITMASK, AI_FORBIDDEN_KEYS, AbilityBitMask, AbilitySpec,
    SensitivityLevel, WriteTier, is_ai_forbidden_key, lookup_ability,
};
pub use adaptive_sod::{
    AdaptiveSodEngine, ApprovalDecision, ApprovalStatus, BREAK_GLASS_MIN_REASON_CHARS,
    BackgroundJobStatus, BackgroundRunAsStep, BankAccountLatchState, BatchSignItem,
    BreakGlassInput, DUAL_CONTROL_ESCALATION_SECS, DelegationRecord, DualControlApproval,
    DualControlDecisionOutcome, DualControlStore, InMemorySodAuditSink, SOD_RULES, SodAuditRecord,
    SodAuditSink, SodEvalOutcome, SodExecutionContext, SodGovernanceMode, SodRuleSpec, SodScope,
    resolve_effective_principal, revalidate_background_step,
};
pub use erp_sdk_authz::{capability, scope_guard, snapshot_cache as sdk_snapshot_cache};
pub use human_actor_proof::{
    AiForbiddenCommitGuard, ExecutionPhase, HumanActorProofVerifier, McpToolDescriptor,
    McpToolRegistry, OperationProofBinding, TrustedMfaEvidence,
};
pub use pdp::{
    AbacCondition, AbacContext, BoundaryFreePayloadValidator, CanonicalDecisionTrace,
    ContextBoundCommand, ContextBoundDecision, ContextRecoveryAction, DecisionEffect,
    FORBIDDEN_BOUNDARY_KEYS, GenericPdp, GenericPdpDecision, GenericSubjectSnapshot, Pdp,
    PdpDecision, PdpObligations, PreparedAuthzCommand, ScopeCheckStage, SubjectSnapshot,
    ZeroTtlSnapshotCache, compute_catalog_merkle_root, parse_direction_scope,
};
pub use persona_masks::{
    BasisAccessDecision, BasisAccessRequest, BasisAccessStep, BasisDenialReason,
    evaluate_basis_access,
};
pub use persona_registry::{
    EXTERNAL_AUDITOR_MAX_GRANT_SECS, PersonaDescriptor, PersonaId, PersonaRoleRegistry,
    PersonaSpec, RoleAbilityGrant, RoleKind, RoleRecord, UiDensity, UserRoleAssignment,
};
pub use pii_scrubber::{
    MCP_MIN_PAYROLL_PEOPLE, PiiScrubber, ScrubbedOutput, StreamingPiiScrubber,
    guard_mcp_payroll_sample,
};
pub use product_catalogs::{
    AifinaAbilityCatalog, AifinaPersonaCatalog, AifinaPiiPatternDetector, AifinaSodRuleCatalog,
    DefaultKAnonymityGuard,
};
pub use sensitive_fls::{
    AuditReadTx, BankStatementRow, ERR_SENSITIVE_SCOPE_DENIED, JournalLineRow, MIN_K_ANONYMITY,
    MandatorySecurityRewriter, PayrollAccrualInput, PayrollPostingBucket, QuerySecurityMode,
    ReadAuditEntry, ReportingObligations, RewrittenBankResult, RewrittenJournalResult,
    SensitiveScopeDeniedError, StickyPayrollRouter, execute_fail_closed_audited_read,
    requires_audit_read,
};
pub use spi::{
    AbilityCatalog, DetectedPiiSpan, KAnonymityGuard, KAnonymityVerdict, PersonaCatalog,
    PiiPatternDetector, SodRuleCatalog,
};
