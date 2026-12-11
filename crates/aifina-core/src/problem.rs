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
    /// URI reference (`urn:axioma:problem:<domain>:<reason>` or `urn:aifina:problem:<domain>:<reason>`).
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
    /// Builds a canonical [`ProblemDetails`] directly from a [`ProblemCodeSpec`] (platform,
    /// product, or custom downstream catalog entry).
    #[must_use]
    pub fn from_spec(spec: &ProblemCodeSpec, detail: impl Into<String>) -> Self {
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
    }

    /// Builds a canonical [`ProblemDetails`] from a registered catalog code (`aifina.<domain>.<reason>`
    /// or `axioma.<domain>.<reason>`).
    #[must_use]
    pub fn from_code(code: &str, detail: impl Into<String>) -> Self {
        if let Some(spec) = lookup_problem_spec(code) {
            Self::from_spec(spec, detail)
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
    /// RFC 9457 `type` URN (`urn:axioma:problem:<domain>:<reason>` or `urn:aifina:problem:<domain>:<reason>`).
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

mod platform_catalog;
mod product_catalog;

pub use platform_catalog::PLATFORM_PROBLEM_CODES;
pub use product_catalog::PRODUCT_PROBLEM_CODES;

const COMBINED_PROBLEM_COUNT: usize = PLATFORM_PROBLEM_CODES.len() + PRODUCT_PROBLEM_CODES.len();

const fn combine_catalogs() -> [ProblemCodeSpec; COMBINED_PROBLEM_COUNT] {
    let mut out = [PLATFORM_PROBLEM_CODES[0]; COMBINED_PROBLEM_COUNT];
    let mut i = 0;
    while i < PLATFORM_PROBLEM_CODES.len() {
        out[i] = PLATFORM_PROBLEM_CODES[i];
        i += 1;
    }
    let mut j = 0;
    while j < PRODUCT_PROBLEM_CODES.len() {
        out[PLATFORM_PROBLEM_CODES.len() + j] = PRODUCT_PROBLEM_CODES[j];
        j += 1;
    }
    out
}

const COMBINED_PROBLEM_SPECS: [ProblemCodeSpec; COMBINED_PROBLEM_COUNT] = combine_catalogs();

/// Canonical RFC 9457 error catalog combining [`PLATFORM_PROBLEM_CODES`] (`urn:axioma:problem:*`)
/// and [`PRODUCT_PROBLEM_CODES`] (`urn:aifina:problem:*`).
pub const CANONICAL_PROBLEM_CODES: &[ProblemCodeSpec] = &COMBINED_PROBLEM_SPECS;

/// Looks up a registered [`ProblemCodeSpec`] by its canonical code (`aifina.<domain>.<reason>`
/// or platform alias `axioma.<domain>.<reason>`).
#[must_use]
pub fn lookup_problem_spec(code: &str) -> Option<&'static ProblemCodeSpec> {
    if let Some(spec) = CANONICAL_PROBLEM_CODES
        .iter()
        .find(|spec| spec.code == code)
    {
        return Some(spec);
    }
    if let Some(suffix) = code.strip_prefix("axioma.") {
        return PLATFORM_PROBLEM_CODES
            .iter()
            .find(|spec| spec.code.strip_prefix("aifina.") == Some(suffix));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_and_product_catalogs_are_disjoint_and_partition_canonical_codes() {
        assert!(!PLATFORM_PROBLEM_CODES.is_empty());
        assert!(!PRODUCT_PROBLEM_CODES.is_empty());
        assert_eq!(
            CANONICAL_PROBLEM_CODES.len(),
            PLATFORM_PROBLEM_CODES.len() + PRODUCT_PROBLEM_CODES.len()
        );
        for spec in PLATFORM_PROBLEM_CODES {
            assert!(
                spec.problem_type.starts_with("urn:axioma:problem:"),
                "platform spec {} must use urn:axioma:problem:*",
                spec.code
            );
            assert_eq!(lookup_problem_spec(spec.code), Some(spec));
            if let Some(suffix) = spec.code.strip_prefix("aifina.") {
                let alias = format!("axioma.{suffix}");
                assert_eq!(lookup_problem_spec(&alias), Some(spec));
            }
        }
        for spec in PRODUCT_PROBLEM_CODES {
            assert!(
                spec.problem_type.starts_with("urn:aifina:problem:"),
                "product spec {} must use urn:aifina:problem:*",
                spec.code
            );
            assert_eq!(lookup_problem_spec(spec.code), Some(spec));
            assert!(
                !PLATFORM_PROBLEM_CODES.iter().any(|p| p.code == spec.code),
                "duplicate code {} across platform and product catalogs",
                spec.code
            );
        }
    }

    #[test]
    fn from_spec_builds_problem_details_for_custom_catalog_entry() {
        const CUSTOM: ProblemCodeSpec = ProblemCodeSpec {
            code: "axioma.custom.example",
            problem_type: "urn:axioma:problem:custom:example",
            status: 418,
            kind: ProblemKind::ValidationFailure,
            retryable: true,
            title: "Custom Example",
            default_hint: "Retry with valid input.",
        };
        let pd = ProblemDetails::from_spec(&CUSTOM, "custom detail");
        assert_eq!(pd.code, CUSTOM.code);
        assert_eq!(pd.problem_type, CUSTOM.problem_type);
        assert_eq!(pd.status, 418);
        assert_eq!(pd.detail, "custom detail");
        assert!(pd.retryable);
        assert!(pd.same_key);
        assert_eq!(pd.hint.as_deref(), Some("Retry with valid input."));
    }
}
