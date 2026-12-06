//! RFC 9457 Problem Details (`application/problem+json; charset=utf-8`) with the complete
//! 40-code catalog (`S03.01 §3.4`) plus parser/WASM domain codes and AI/UI `hint`.

use serde::{Deserialize, Serialize};

/// Canonical high-level category for RFC 9457 errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// Input payload, schema, or accounting validation error.
    ValidationFailure,
    /// Authentication, RBAC, SoD, licensing, or human-proof error.
    PermissionFailure,
    /// Optimistic locking, epoch, idempotency, or legal hold conflict.
    ConflictFailure,
    /// Resource missing or hidden by RLS.
    NotFoundFailure,
    /// Accounting/tax period is closed or sealed.
    PeriodClosedFailure,
    /// Regulatory content pack rejected or requires SDK upgrade.
    ContentPackRejected,
    /// Plugin parked by Kill-Switch or incompatible.
    PluginIncompatible,
    /// Upstream, storage, rate-limit, or runtime infrastructure error.
    InfraFailure,
}

impl ProblemKind {
    /// Canonical snake_case category label emitted in `ProblemDetails::category`.
    #[must_use]
    pub const fn as_category(self) -> &'static str {
        match self {
            Self::ValidationFailure => "validation_failure",
            Self::PermissionFailure => "permission_failure",
            Self::ConflictFailure => "conflict_failure",
            Self::NotFoundFailure => "not_found",
            Self::PeriodClosedFailure => "period_closed",
            Self::ContentPackRejected => "content_pack_rejected",
            Self::PluginIncompatible => "plugin_incompatible",
            Self::InfraFailure => "infra_failure",
        }
    }
}

/// Field-level validation or business rule violation inside [`ProblemDetails`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProblemViolation {
    /// JSON field path or semantic location.
    pub field: String,
    /// Stable machine reason code.
    pub code: String,
    /// Human-readable diagnostic message.
    pub message: String,
}

/// Canonical RFC 9457 Problem Details envelope (`S03.01 §3.3`) with `hint` for AI agents and UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProblemDetails {
    /// URI reference `urn:aifina:problem:<domain>:<reason>`.
    #[serde(rename = "type")]
    pub problem_type: String,
    /// Short human-readable summary.
    pub title: String,
    /// HTTP status code (`400..=599`).
    pub status: u16,
    /// Specific diagnostic explanation.
    pub detail: String,
    /// Request URI path or command instance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Machine code `aifina.<domain>.<reason>`.
    pub code: String,
    /// High-level category string.
    pub category: String,
    /// Whether retrying with the same `Idempotency-Key` is safe/meaningful.
    pub retryable: bool,
    /// Whether explicit owner/human intervention is required.
    pub owner_action_required: bool,
    /// Actionable remediation hint for AI IDE agents and UI renderers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Whether client should keep the same `Idempotency-Key` on retry.
    pub same_key: bool,
    /// Request correlation ULID (`cmd_...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// Optional PDP decision reference ULID (`dec_...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_ref: Option<String>,
    /// Detailed field/rule violations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<ProblemViolation>,
}

impl ProblemDetails {
    /// Builds a canonical [`ProblemDetails`] from a registered catalog code (`aifina.<domain>.<reason>`).
    #[must_use]
    pub fn from_code(code: &str, detail: impl Into<String>) -> Self {
        if let Some(spec) = lookup_problem_spec(code) {
            Self {
                problem_type: spec.problem_type.to_owned(),
                title: spec.title.to_owned(),
                status: spec.status,
                detail: detail.into(),
                instance: None,
                code: spec.code.to_owned(),
                category: spec.kind.as_category().to_owned(),
                retryable: spec.retryable,
                owner_action_required: false,
                hint: Some(spec.default_hint.to_owned()),
                same_key: spec.retryable,
                correlation_id: None,
                decision_ref: None,
                violations: Vec::new(),
            }
        } else {
            Self {
                problem_type: format!("urn:aifina:problem:unknown:{}", code.replace('.', ":")),
                title: "Application Error".to_owned(),
                status: 500,
                detail: detail.into(),
                instance: None,
                code: code.to_owned(),
                category: ProblemKind::InfraFailure.as_category().to_owned(),
                retryable: false,
                owner_action_required: false,
                hint: Some("Check diagnostic detail and correlationId.".to_owned()),
                same_key: false,
                correlation_id: None,
                decision_ref: None,
                violations: Vec::new(),
            }
        }
    }

    /// Attaches a custom actionable remediation hint.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Attaches the HTTP instance path.
    #[must_use]
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = Some(instance.into());
        self
    }

    /// Attaches a request correlation ID.
    #[must_use]
    pub fn with_correlation_id(mut self, correlation_id: impl Into<String>) -> Self {
        self.correlation_id = Some(correlation_id.into());
        self
    }

    /// Attaches field-level violations.
    #[must_use]
    pub fn with_violations(mut self, violations: Vec<ProblemViolation>) -> Self {
        self.violations = violations;
        self
    }

    /// Overrides the HTTP status code when a transport wrapper requires an exact status (e.g. 405, 413, 504).
    #[must_use]
    pub const fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// Overrides `retryable` and `same_key` flags.
    #[must_use]
    pub const fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self.same_key = retryable;
        self
    }
}

impl std::fmt::Display for ProblemDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{} {}] {}", self.status, self.code, self.detail)
    }
}

impl std::error::Error for ProblemDetails {}

/// Static metadata entry in the canonical RFC 9457 error catalog (`S03.01 §3.4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProblemCodeSpec {
    /// Machine code `aifina.<domain>.<reason>`.
    pub code: &'static str,
    /// RFC 9457 `type` URN (`urn:aifina:problem:<domain>:<reason>`).
    pub problem_type: &'static str,
    /// Default HTTP status code.
    pub status: u16,
    /// Canonical category.
    pub kind: ProblemKind,
    /// Default retryability flag.
    pub retryable: bool,
    /// Default short title.
    pub title: &'static str,
    /// Default AI/UI actionable hint.
    pub default_hint: &'static str,
}

/// Complete catalog of all 40 canonical `S03.01 §3.4` error codes (plus parser/crypto/WASM/transport codes).
pub const CANONICAL_PROBLEM_CODES: &[ProblemCodeSpec] = &[
    // --- 40 canonical S03.01 §3.4 codes ---
    ProblemCodeSpec {
        code: "aifina.validation.invalid_payload",
        problem_type: "urn:aifina:problem:validation:invalid-payload",
        status: 400,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Invalid Request Payload",
        default_hint: "Ensure valid UTF-8 JSON without float literals or lone UTF-16 surrogates; encode Money as {\"currency\":\"RUB\",\"minor\":\"...\"}.",
    },
    ProblemCodeSpec {
        code: "aifina.validation.unsafe_integer",
        problem_type: "urn:aifina:problem:validation:unsafe-integer",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Unsafe I-JSON Integer Literal",
        default_hint: "Encode integers outside ±9007199254740991 as canonical decimal strings.",
    },
    ProblemCodeSpec {
        code: "aifina.validation.money_scale_invalid",
        problem_type: "urn:aifina:problem:validation:money-scale-invalid",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Invalid Monetary Scale or Balance",
        default_hint: "Verify ISO 4217 minor units scale and ensure net + vat == gross.",
    },
    ProblemCodeSpec {
        code: "aifina.validation.boundary_arg_forbidden",
        problem_type: "urn:aifina:problem:validation:boundary-arg-forbidden",
        status: 400,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Boundary Context Argument Forbidden in Payload",
        default_hint: "Remove org_id/orgId/tenant_id/tenantId/actor_id/actorId from JSON body and query; tenant context is derived strictly from auth session.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.unauthenticated",
        problem_type: "urn:aifina:problem:auth:unauthenticated",
        status: 401,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Authentication Required",
        default_hint: "Supply a valid OAuth 2.1 Bearer token, X-Flex-Sibling-Token (TTL <= 45s), or X-Axioma-Wire-Signature.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.permission_denied",
        problem_type: "urn:aifina:problem:auth:permission-denied",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Permission Denied by PDP",
        default_hint: "Inspect decisionRef via /api/v1/personas/decisions/{decisionRef}/explain or switch active persona.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.ai_execution_forbidden",
        problem_type: "urn:aifina:problem:auth:ai-execution-forbidden",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "AI Execution Forbidden",
        default_hint: "This legal or banking operation requires an authenticated human actor with HumanActorProof.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.sod_conflict",
        problem_type: "urn:aifina:problem:auth:sod-conflict",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Segregation of Duties Conflict",
        default_hint: "A different authorized user must execute or approve this step per active SoD rules.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.dual_control_required",
        problem_type: "urn:aifina:problem:auth:dual-control-required",
        status: 428,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Dual Control Approval Required",
        default_hint: "Submit approval decision via /api/v1/personas/approvals/{approvalId}/decide by a second actor.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.policy_epoch_stale",
        problem_type: "urn:aifina:problem:auth:policy-epoch-stale",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: true,
        title: "Stale Policy or Staff Epoch",
        default_hint: "Refresh active persona and policy_epoch before retrying the request.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.partner_staff_revoked",
        problem_type: "urn:aifina:problem:auth:partner-staff-revoked",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Partner Staff Access Revoked",
        default_hint: "Staff access was revoked via staff_epoch bump; contact partner administrator.",
    },
    ProblemCodeSpec {
        code: "aifina.auth.tax_hygiene_cross_inn_ban",
        problem_type: "urn:aifina:problem:auth:tax-hygiene-cross-inn-ban",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Cross-INN Batch Signing Prohibited",
        default_hint: "Sign each legal entity's INN in a separate session (SOD-08 / Art. 86 NK RF).",
    },
    ProblemCodeSpec {
        code: "aifina.auth.mchd_required",
        problem_type: "urn:aifina:problem:auth:mchd-required",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Active MChD 003 Required for L0 Partner Gateway",
        default_hint: "Register an active MChD 003 (mchd_registry_guid) in cp_partner_client_grant before transmitting from L0 partner gateway.",
    },
    ProblemCodeSpec {
        code: "aifina.security.rls_violation",
        problem_type: "urn:aifina:problem:security:rls-violation",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Row-Level Security Policy Violation",
        default_hint: "Verify active organization context, direction scope, sensitive-row privilege, and sandbox mode.",
    },
    ProblemCodeSpec {
        code: "aifina.ledger.worm_immutable",
        problem_type: "urn:aifina:problem:ledger:worm-immutable",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "WORM Append-Only Record Is Immutable",
        default_hint: "Posted accounting and audit records are immutable (402-FZ); issue a red storno or temporal supersede version.",
    },
    ProblemCodeSpec {
        code: "aifina.license.read_only_grace_expired",
        problem_type: "urn:aifina:problem:license:read-only-grace-expired",
        status: 402,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "License Expired (Read & Export Only)",
        default_hint: "Renew commercial entitlement or activate a signed .axlic envelope; GET and exports remain available.",
    },
    ProblemCodeSpec {
        code: "aifina.license.slot_not_entitled",
        problem_type: "urn:aifina:problem:license:slot-not-entitled",
        status: 402,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "Feature Slot Not Entitled",
        default_hint: "Upgrade commercial plan or activate the required module slot in .axlic.",
    },
    ProblemCodeSpec {
        code: "aifina.license.clock_rollback_detected",
        problem_type: "urn:aifina:problem:license:clock-rollback-detected",
        status: 403,
        kind: ProblemKind::PermissionFailure,
        retryable: false,
        title: "License Clock Rollback or Tamper Detected",
        default_hint: "Synchronize system clock via NTP and re-verify signed .axlic envelope.",
    },
    ProblemCodeSpec {
        code: "aifina.sys.fenced_reconciliation",
        problem_type: "urn:aifina:problem:sys:fenced-reconciliation",
        status: 423,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Database Fenced for Reconciliation",
        default_hint: "Complete authority anchor reconciliation before resuming mutations.",
    },
    ProblemCodeSpec {
        code: "aifina.resource.not_found",
        problem_type: "urn:aifina:problem:resource:not-found",
        status: 404,
        kind: ProblemKind::NotFoundFailure,
        retryable: false,
        title: "Resource Not Found",
        default_hint: "Verify the prefixed ULID and active organization scope.",
    },
    ProblemCodeSpec {
        code: "aifina.archive.legal_hold_locked",
        problem_type: "urn:aifina:problem:archive:legal-hold-locked",
        status: 423,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Archive Object Locked by Legal Hold",
        default_hint: "Objects under 402-FZ WORM retention or Legal Hold cannot be mutated or deleted.",
    },
    ProblemCodeSpec {
        code: "aifina.idempotency.key_missing",
        problem_type: "urn:aifina:problem:idempotency:key-missing",
        status: 400,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Missing or Invalid Idempotency-Key Header",
        default_hint: "Provide header Idempotency-Key matching ^[\\x21-\\x7E]{16,128}$ on every mutating request.",
    },
    ProblemCodeSpec {
        code: "aifina.idempotency.command_in_progress",
        problem_type: "urn:aifina:problem:idempotency:command-in-progress",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: true,
        title: "Idempotent Command Currently In Progress",
        default_hint: "Wait for Retry-After seconds and retry with the exact same Idempotency-Key.",
    },
    ProblemCodeSpec {
        code: "aifina.idempotency.fingerprint_mismatch",
        problem_type: "urn:aifina:problem:idempotency:fingerprint-mismatch",
        status: 422,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Idempotency-Key Reused With Different Request Tuple",
        default_hint: "Generate a fresh Idempotency-Key for a modified method, route, query, or payload.",
    },
    ProblemCodeSpec {
        code: "aifina.conflict.revision_mismatch",
        problem_type: "urn:aifina:problem:conflict:revision-mismatch",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Optimistic Revision Mismatch",
        default_hint: "Reload the latest aggregate revision and re-apply changes.",
    },
    ProblemCodeSpec {
        code: "aifina.ledger.unbalanced_entry",
        problem_type: "urn:aifina:problem:ledger:unbalanced-entry",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Unbalanced Journal Entry",
        default_hint: "Ensure total debit minor units equal total credit minor units per currency and book.",
    },
    ProblemCodeSpec {
        code: "aifina.ledger.period_closed",
        problem_type: "urn:aifina:problem:ledger:period-closed",
        status: 409,
        kind: ProblemKind::PeriodClosedFailure,
        retryable: false,
        title: "Accounting Period Is Closed",
        default_hint: "Post an adjustment in an open period or request a DualControl period reopen if not sealed.",
    },
    ProblemCodeSpec {
        code: "aifina.ledger.storno_ceiling_exceeded",
        problem_type: "urn:aifina:problem:ledger:storno-ceiling-exceeded",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Red Storno Ceiling Exceeded",
        default_hint: "Cumulative partial red stornos cannot exceed the original journal entry amount.",
    },
    ProblemCodeSpec {
        code: "aifina.bank.payment_58n_invalid",
        problem_type: "urn:aifina:problem:bank:payment-58n-invalid",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Invalid 58n / 762-P Payment Order Requisites",
        default_hint: "Validate 9-digit BIK key, 20-digit account checksum, UIN, and 58n tax fields.",
    },
    ProblemCodeSpec {
        code: "aifina.bank.bec_account_quarantined",
        problem_type: "urn:aifina:problem:bank:bec-account-quarantined",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Counterparty Bank Account Quarantined (BEC Guard)",
        default_hint: "Confirm new counterparty bank requisites via DualControl out-of-band verification.",
    },
    ProblemCodeSpec {
        code: "aifina.treasury.earmarked_igk_violation",
        problem_type: "urn:aifina:problem:treasury:earmarked-igk-violation",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Earmarked IGK Account Violation",
        default_hint: "Payments from earmarked 55.IGK accounts are restricted to matching state contract expenses.",
    },
    ProblemCodeSpec {
        code: "aifina.edo.mchd_invalid_or_revoked",
        problem_type: "urn:aifina:problem:edo:mchd-invalid-or-revoked",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "MChD 003 Invalid or Revoked",
        default_hint: "Verify 7-step MChD 003 validity, authority code, and FNS CPRR revocation status.",
    },
    ProblemCodeSpec {
        code: "aifina.tax.ks_critical_refusal",
        problem_type: "urn:aifina:problem:tax:ks-critical-refusal",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Tax Control Ratio or XSD Critical Refusal",
        default_hint: "Fix failing control ratios or XSD violations listed in violations before submission.",
    },
    ProblemCodeSpec {
        code: "aifina.tax.unverified_territory_coverage",
        problem_type: "urn:aifina:problem:tax:unverified-territory-coverage",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Unverified Territory Tax Pack Coverage",
        default_hint: "Install the verified regional .atcp overlay for the target OKTMO territory.",
    },
    ProblemCodeSpec {
        code: "aifina.marking.fbs_kiz_scan_required",
        problem_type: "urn:aifina:problem:marking:fbs-kiz-scan-required",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "GS1 KIZ Scan Required for Marked Goods",
        default_hint: "Scan full GS1 crypto KIZ codes for all marked line items before posting shipment.",
    },
    ProblemCodeSpec {
        code: "aifina.construction.netting_gen_fee_prohibited",
        problem_type: "urn:aifina:problem:construction:netting-gen-fee-prohibited",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Netting General Contractor Fee Inside KS-2 Prohibited",
        default_hint: "Issue a separate counter-UPD 5.03 and mutual offset act instead of netting inside KS-2.",
    },
    ProblemCodeSpec {
        code: "aifina.regcontent.pack_rejected",
        problem_type: "urn:aifina:problem:regcontent:pack-rejected",
        status: 422,
        kind: ProblemKind::ContentPackRejected,
        retryable: false,
        title: "Regulatory Content Pack Rejected",
        default_hint: "Verify TUF Ed25519 signature, non-rollback version, zero executable code, and golden tests.",
    },
    ProblemCodeSpec {
        code: "aifina.regcontent.sdk_upgrade_required",
        problem_type: "urn:aifina:problem:regcontent:sdk-upgrade-required",
        status: 422,
        kind: ProblemKind::ContentPackRejected,
        retryable: false,
        title: "Core SDK Upgrade Required for Content Pack",
        default_hint: "Upgrade aifina-server to satisfy manifest.minSdkVersion before activating this .atcp pack.",
    },
    ProblemCodeSpec {
        code: "aifina.plugin.incompatible_or_parked",
        problem_type: "urn:aifina:problem:plugin:incompatible-or-parked",
        status: 503,
        kind: ProblemKind::PluginIncompatible,
        retryable: true,
        title: "Plugin Parked by Kill-Switch or Incompatible",
        default_hint: "Retry after plugin drain completes or install a compatible signed release from RegHub.",
    },
    ProblemCodeSpec {
        code: "aifina.query.missing_index_or_budget",
        problem_type: "urn:aifina:problem:query:missing-index-or-budget",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Semantic Query Missing Covering Index or Over Budget",
        default_hint: "Narrow filter predicates using an indexed org_id-leading dimension.",
    },
    ProblemCodeSpec {
        code: "aifina.infra.storage_unsafe_fs",
        problem_type: "urn:aifina:problem:infra:storage-unsafe-fs",
        status: 503,
        kind: ProblemKind::InfraFailure,
        retryable: false,
        title: "Unsafe Database Filesystem Blocked",
        default_hint: "Move the SQLite database file to a local non-cloud-synced filesystem (not SMB/NFS/OneDrive).",
    },
    ProblemCodeSpec {
        code: "aifina.infra.upstream_unavailable",
        problem_type: "urn:aifina:problem:infra:upstream-unavailable",
        status: 502,
        kind: ProblemKind::InfraFailure,
        retryable: true,
        title: "Upstream Gateway Unavailable",
        default_hint: "External EDO/Bank/CPRR gateway failed closed; retry with the same Idempotency-Key.",
    },
    ProblemCodeSpec {
        code: "aifina.infra.rate_limited",
        problem_type: "urn:aifina:problem:infra:rate-limited",
        status: 429,
        kind: ProblemKind::InfraFailure,
        retryable: true,
        title: "Rate Limit Exceeded",
        default_hint: "Back off per Retry-After header and retry with the same Idempotency-Key.",
    },
    // --- Additional normative P1.5 transport / parser / crypto / wasm codes ---
    ProblemCodeSpec {
        code: "aifina.http.payload_too_large",
        problem_type: "urn:aifina:problem:http:payload-too-large",
        status: 413,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "HTTP Request Body Exceeds 4 MiB Cap",
        default_hint: "Split large payloads or upload binary artifacts via FileCustodyPort streaming endpoint.",
    },
    ProblemCodeSpec {
        code: "aifina.http.request_timeout",
        problem_type: "urn:aifina:problem:http:request-timeout",
        status: 504,
        kind: ProblemKind::InfraFailure,
        retryable: true,
        title: "Request Deadline Exceeded (25s)",
        default_hint: "Retry with the same Idempotency-Key or use an async batch endpoint.",
    },
    ProblemCodeSpec {
        code: "aifina.http.method_not_allowed",
        problem_type: "urn:aifina:problem:http:method-not-allowed",
        status: 405,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "HTTP Method Not Allowed",
        default_hint: "Check the Allow header; stateless MCP endpoint accepts POST only.",
    },
    ProblemCodeSpec {
        code: "aifina.crypto.expired_skzi",
        problem_type: "urn:aifina:problem:crypto:expired-skzi",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Uncertified or Expired SKZI Blocked by FSB Gate",
        default_hint: "Upgrade to certified CryptoPro CSP 5.0 R3+ or ViPNet CSP 5 before signing.",
    },
    ProblemCodeSpec {
        code: "aifina.parser.doctype_forbidden",
        problem_type: "urn:aifina:problem:parser:doctype-forbidden",
        status: 400,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "XML DOCTYPE or ENTITY Forbidden",
        default_hint: "Remove DTD/ENTITY declarations and UTF-16/NUL bytes from the XML document before upload.",
    },
    ProblemCodeSpec {
        code: "aifina.parser.payload_too_large",
        problem_type: "urn:aifina:problem:parser:payload-too-large",
        status: 413,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Parser Payload Exceeds Size Limit",
        default_hint: "Use streaming import for documents exceeding 50 MiB XML / 64 MiB IPC frame.",
    },
    ProblemCodeSpec {
        code: "aifina.parser.xsd_invalid",
        problem_type: "urn:aifina:problem:parser:xsd-invalid",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "XML Failed XSD Validation",
        default_hint: "Fix XML attributes and elements at the reported line and column numbers.",
    },
    ProblemCodeSpec {
        code: "aifina.parser.tabular_bomb_rejected",
        problem_type: "urn:aifina:problem:parser:tabular-bomb-rejected",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Tabular Bomb or Path Traversal Rejected",
        default_hint: "Upload a valid spreadsheet within 128 MiB uncompressed, 500,000 cells, and <= 50x ratio.",
    },
    ProblemCodeSpec {
        code: "aifina.parser.sandbox_timeout_or_killed",
        problem_type: "urn:aifina:problem:parser:sandbox-timeout-or-killed",
        status: 504,
        kind: ProblemKind::InfraFailure,
        retryable: false,
        title: "Parser Sandbox Terminated by Resource or Seccomp Limit",
        default_hint: "Inspect the uploaded document for cyclic references, excessive nesting, or malformed binary streams.",
    },
    ProblemCodeSpec {
        code: "aifina.sys.placement_fenced",
        problem_type: "urn:aifina:problem:sys:placement-fenced",
        status: 503,
        kind: ProblemKind::InfraFailure,
        retryable: true,
        title: "Organization Placement Epoch Fenced",
        default_hint: "Invalidate cached route in PlacementRouter, reload from Control Plane, and retry.",
    },
    ProblemCodeSpec {
        code: "aifina.infra.migrations_forbidden",
        problem_type: "urn:aifina:problem:infra:migrations-forbidden",
        status: 500,
        kind: ProblemKind::InfraFailure,
        retryable: false,
        title: "Schema Migrations Forbidden on Runtime Pool",
        default_hint: "Run DDL migrations exclusively via direct :5432 coordinator under role aifina_migrator.",
    },
    ProblemCodeSpec {
        code: "aifina.sync.offline_authority_required",
        problem_type: "urn:aifina:problem:sync:offline-authority-required",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Server Authority Required in Cloud-Offline Mode",
        default_hint: "Save the document as a DRAFT and perform posting, numbering, reversal, or period close after reconnecting to the server.",
    },
    ProblemCodeSpec {
        code: "aifina.sync.version_conflict",
        problem_type: "urn:aifina:problem:sync:version-conflict",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Offline Draft Optimistic Version Conflict",
        default_hint: "Compare the local copy in sync_conflict_archive with the authoritative server snapshot and choose ACCEPT_SERVER or FORK_NEW_DRAFT.",
    },
    ProblemCodeSpec {
        code: "aifina.sys.writer_superseded_by_recovery",
        problem_type: "urn:aifina:problem:sys:writer-superseded-by-recovery",
        status: 409,
        kind: ProblemKind::ConflictFailure,
        retryable: false,
        title: "Writer Superseded by Disaster Recovery Promotion",
        default_hint: "This node's writer authority was invalidated by emergency DR failover; reconnect it as a fresh replica.",
    },
    ProblemCodeSpec {
        code: "aifina.cas.chunk_blake3_mismatch",
        problem_type: "urn:aifina:problem:cas:chunk-blake3-mismatch",
        status: 422,
        kind: ProblemKind::ValidationFailure,
        retryable: true,
        title: "CAS Chunk BLAKE3 Digest Mismatch",
        default_hint: "Query the current Upload-Offset via HEAD and re-upload the corrupted chunk.",
    },
    ProblemCodeSpec {
        code: "aifina.cas.invalid_chunk_size",
        problem_type: "urn:aifina:problem:cas:invalid-chunk-size",
        status: 400,
        kind: ProblemKind::ValidationFailure,
        retryable: false,
        title: "Invalid CAS Chunk Size",
        default_hint: "Upload non-empty chunks up to 1 MiB (1,048,576 bytes) with matching Upload-Offset.",
    },
    ProblemCodeSpec {
        code: "aifina.migration.cutover_aborted",
        problem_type: "urn:aifina:problem:migration:cutover-aborted",
        status: 503,
        kind: ProblemKind::InfraFailure,
        retryable: true,
        title: "Online ModeMigration Cutover Aborted",
        default_hint: "Cutover rolled back safely without changing placement_epoch; retry with the same Idempotency-Key.",
    },
];

/// Looks up a registered [`ProblemCodeSpec`] by its canonical code (`aifina.<domain>.<reason>`).
#[must_use]
pub fn lookup_problem_spec(code: &str) -> Option<&'static ProblemCodeSpec> {
    CANONICAL_PROBLEM_CODES
        .iter()
        .find(|spec| spec.code == code)
}
