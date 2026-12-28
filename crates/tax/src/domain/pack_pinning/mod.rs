//! Time-Travel Pack Pinning types and immutable provenance stamping for `reg_period_pack_pins`.
//!
//! Resolves pinned `.atcp` v2 packs by `(tenant_id, jurisdiction_code, valid_date)`,
//! enforces `StrictHistoricalReplay` by default for closed periods, requires an explicit
//! audited [`RetroactivePatchAudit`] for `ApplyRetroactivePatch`, and stamps immutable
//! `(pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)` digests onto postings and filings.

mod resolver;
#[cfg(test)]
mod tests;

pub use resolver::PackPinResolver;

use aifina_core::{
    ActorId, BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TenantId, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Replay policy matching `reg_period_pack_pins.replay_policy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReplayPolicy {
    /// Default for closed periods: replay strictly with the historically pinned pack.
    StrictHistoricalReplay,
    /// Explicit, audited operator override applying a retroactive regulatory patch.
    ApplyRetroactivePatch,
}

impl ReplayPolicy {
    /// Canonical SQL token matching `chk_reg_period_pack_pins_replay_policy`.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::StrictHistoricalReplay => "STRICT_HISTORICAL_REPLAY",
            Self::ApplyRetroactivePatch => "APPLY_RETROACTIVE_PATCH",
        }
    }

    /// Parses canonical SQL enum token.
    pub fn parse_sql(raw: &str) -> Result<Self, PinResolutionError> {
        match raw {
            "STRICT_HISTORICAL_REPLAY" => Ok(Self::StrictHistoricalReplay),
            "APPLY_RETROACTIVE_PATCH" => Ok(Self::ApplyRetroactivePatch),
            other => Err(PinResolutionError::InvalidPin(format!(
                "unknown replay_policy `{other}`"
            ))),
        }
    }
}

/// Lifecycle state of the accounting/tax period covering `valid_date`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PeriodPinStatus {
    /// Period is still open for regular operational postings.
    Open,
    /// Period is closed/filed; defaults strictly to [`ReplayPolicy::StrictHistoricalReplay`].
    Closed,
}

/// Bitemporal pin row mapped from `reg_period_pack_pins`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackPinRecord {
    /// Row primary key (`pin_...` / prefixed ULID).
    pub id: PrefixedUlid,
    /// Tenant isolation boundary.
    pub tenant_id: TenantId,
    /// Organization owning the pinned period slice.
    pub org_id: OrgId,
    /// Two-letter uppercase ISO 3166-1 alpha-2 jurisdiction code.
    pub jurisdiction_code: String,
    /// Pack family (e.g. `"tax-accounting"`).
    pub pack_family: String,
    /// Pack identifier inside the family.
    pub pack_id: String,
    /// Semantic release version.
    pub pack_semver: String,
    /// Canonical 64-hex SHA-256 of the pinned `.atcp` manifest.
    pub pinned_pack_sha256: String,
    /// Optional 64-hex SHA-256 of the pinned `calc.wasm` component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calc_wasm_sha256: Option<String>,
    /// Optional 64-hex SHA-256 of the pinned rule trace snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_trace_sha256: Option<String>,
    /// Prior pin ID amended retroactively by this pin, if this is a retroactive patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retroactive_amendment_of: Option<PrefixedUlid>,
    /// Recorded replay policy on the pin slice.
    pub replay_policy: ReplayPolicy,
    /// Inclusive start of valid interval `[valid_from, valid_to)`.
    pub valid_from: BusinessDate,
    /// Exclusive end of valid interval (`None` represents unbounded future).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<BusinessDate>,
    /// Transaction-time recording timestamp (UTC epoch ms).
    pub recorded_at_ms: i64,
    /// Superseding pin ID when this slice was closed in transaction time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by_id: Option<PrefixedUlid>,
    /// Transaction-time supersession timestamp (UTC epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_at_ms: Option<i64>,
}

impl PackPinRecord {
    /// Validates digest formatting, ISO length, and `[valid_from, valid_to)` ordering.
    pub fn validate(&self) -> Result<(), PinResolutionError> {
        if !resolver::is_valid_iso2(&self.jurisdiction_code) {
            return Err(PinResolutionError::InvalidPin(format!(
                "jurisdiction_code `{}` must be 2 uppercase ASCII letters",
                self.jurisdiction_code
            )));
        }
        if self.pack_family.trim().is_empty()
            || self.pack_id.trim().is_empty()
            || self.pack_semver.trim().is_empty()
        {
            return Err(PinResolutionError::InvalidPin(
                "pack_family, pack_id, and pack_semver must be non-empty".to_owned(),
            ));
        }
        resolver::validate_sha256("pinned_pack_sha256", &self.pinned_pack_sha256)?;
        if let Some(wasm) = &self.calc_wasm_sha256 {
            resolver::validate_sha256("calc_wasm_sha256", wasm)?;
        }
        if let Some(trace) = &self.rule_trace_sha256 {
            resolver::validate_sha256("rule_trace_sha256", trace)?;
        }
        if let Some(valid_to) = self.valid_to
            && valid_to <= self.valid_from
        {
            return Err(PinResolutionError::InvalidPin(format!(
                "valid_to {valid_to} must be strictly after valid_from {}",
                self.valid_from
            )));
        }
        Ok(())
    }

    /// True when `valid_date` falls inside half-open `[valid_from, valid_to)`.
    #[must_use]
    pub fn covers_date(&self, valid_date: BusinessDate) -> bool {
        self.valid_from <= valid_date && self.valid_to.is_none_or(|end| valid_date < end)
    }

    /// True when this pin is currently active in transaction time.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.superseded_by_id.is_none() && self.superseded_at_ms.is_none()
    }
}

/// Mandatory operator audit record authorizing [`ReplayPolicy::ApplyRetroactivePatch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetroactivePatchAudit {
    /// Authenticated operator approving the retroactive patch.
    pub actor_id: ActorId,
    /// Human-readable audit justification.
    pub reason: String,
    /// Statutory amendment or legal basis citation.
    pub legal_basis: String,
    /// Explicit pin ID of the retroactive amendment being applied.
    pub target_patch_pin_id: PrefixedUlid,
    /// UTC epoch ms timestamp of operator approval.
    pub approved_at_ms: i64,
}

impl RetroactivePatchAudit {
    /// Validates mandatory audit fields and computes canonical RFC 8785 JCS SHA-256.
    pub fn validate_and_hash(&self) -> Result<String, PinResolutionError> {
        if self.reason.trim().is_empty() || self.legal_basis.trim().is_empty() {
            return Err(PinResolutionError::RetroactiveAuditRequired(
                "reason and legal_basis must be non-empty".to_owned(),
            ));
        }
        jcs_sha256_hex(self).map_err(|e| PinResolutionError::InvalidPin(e.to_string()))
    }
}

/// Resolution query over `reg_period_pack_pins`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinResolutionRequest {
    /// Tenant isolation scope.
    pub tenant_id: TenantId,
    /// Two-letter uppercase ISO jurisdiction code.
    pub jurisdiction_code: String,
    /// Optional pack family filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_family: Option<String>,
    /// Business date being posted or replayed.
    pub valid_date: BusinessDate,
    /// Period status (closed periods default strictly to [`ReplayPolicy::StrictHistoricalReplay`]).
    pub period_status: PeriodPinStatus,
    /// Explicit replay mode override (`None` defaults safely by `period_status`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_policy: Option<ReplayPolicy>,
    /// Required audit evidence when `requested_policy == Some(ReplayPolicy::ApplyRetroactivePatch)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retroactive_audit: Option<RetroactivePatchAudit>,
}

/// Outcome of resolving a time-travel pack pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedPackPin {
    /// Selected pin record.
    pub pin: PackPinRecord,
    /// Effective replay policy applied by the resolver.
    pub effective_policy: ReplayPolicy,
    /// Available unapplied retroactive patch pin ID (surfaced during strict replay without overwriting).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_retroactive_patch: Option<PrefixedUlid>,
    /// Canonical JCS SHA-256 of the [`RetroactivePatchAudit`] when a retroactive patch was applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retroactive_audit_sha256: Option<String>,
}

/// Immutable cryptographic provenance stamped onto postings and statutory filings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImmutablePackAuditStamp {
    /// Resolved pin row identifier.
    pub pin_id: PrefixedUlid,
    /// Canonical 64-hex SHA-256 of the pinned `.atcp` manifest.
    pub pinned_pack_sha256: String,
    /// Optional canonical 64-hex SHA-256 of the pinned `calc.wasm` component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calc_wasm_sha256: Option<String>,
    /// Canonical 64-hex SHA-256 of the deterministic rule evaluation trace.
    pub rule_trace_sha256: String,
    /// Effective replay policy used for this posting/filing.
    pub replay_policy: ReplayPolicy,
    /// Canonical JCS SHA-256 of [`RetroactivePatchAudit`] when `ApplyRetroactivePatch` was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retroactive_audit_sha256: Option<String>,
}

impl ImmutablePackAuditStamp {
    /// Validates every digest inside the stamp.
    pub fn validate(&self) -> Result<(), PinResolutionError> {
        resolver::validate_sha256("pinned_pack_sha256", &self.pinned_pack_sha256)?;
        if let Some(wasm) = &self.calc_wasm_sha256 {
            resolver::validate_sha256("calc_wasm_sha256", wasm)?;
        }
        resolver::validate_sha256("rule_trace_sha256", &self.rule_trace_sha256)?;
        if let Some(audit) = &self.retroactive_audit_sha256 {
            resolver::validate_sha256("retroactive_audit_sha256", audit)?;
        }
        if self.replay_policy == ReplayPolicy::ApplyRetroactivePatch
            && self.retroactive_audit_sha256.is_none()
        {
            return Err(PinResolutionError::RetroactiveAuditRequired(
                "ApplyRetroactivePatch stamp must carry retroactive_audit_sha256".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Target record (posting or statutory filing) carrying an immutable pack audit stamp.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StampedRegulatoryArtifact {
    /// Artifact identifier (journal posting ID or filing snapshot ID).
    pub artifact_id: PrefixedUlid,
    /// Artifact classification (`"POSTING"` or `"FILING"`).
    pub artifact_kind: String,
    /// Immutable pack audit stamp once attached.
    stamp: Option<ImmutablePackAuditStamp>,
}

impl StampedRegulatoryArtifact {
    /// Creates an unstamped artifact wrapper ready to receive its immutable stamp.
    #[must_use]
    pub fn new(artifact_id: PrefixedUlid, artifact_kind: impl Into<String>) -> Self {
        Self {
            artifact_id,
            artifact_kind: artifact_kind.into(),
            stamp: None,
        }
    }

    /// Stamps `(pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)` once.
    ///
    /// Idempotent when re-stamped with an identical stamp; fails closed on any mutation attempt.
    pub fn stamp_immutable(
        &mut self,
        stamp: ImmutablePackAuditStamp,
    ) -> Result<&ImmutablePackAuditStamp, PinResolutionError> {
        stamp.validate()?;
        if let Some(existing) = &self.stamp {
            if existing != &stamp {
                return Err(PinResolutionError::ImmutableStampConflict {
                    artifact_id: self.artifact_id.to_string(),
                });
            }
        } else {
            self.stamp = Some(stamp);
        }
        self.stamp
            .as_ref()
            .ok_or_else(|| PinResolutionError::InvalidPin("stamp unexpectedly missing".to_owned()))
    }

    /// Returns the immutable stamp if present.
    #[must_use]
    pub fn stamp(&self) -> Option<&ImmutablePackAuditStamp> {
        self.stamp.as_ref()
    }
}

/// Failure during pack pin validation, resolution, or immutable stamping.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PinResolutionError {
    /// Malformed pin row, ISO code, or SHA-256 digest.
    #[error("invalid pack pin: {0}")]
    InvalidPin(String),
    /// Two active pins overlap for the same `(tenant, org, iso, pack_family)`.
    #[error("overlapping active pack pins `{left_id}` and `{right_id}`")]
    OverlappingPins {
        /// First overlapping pin ID.
        left_id: String,
        /// Second overlapping pin ID.
        right_id: String,
    },
    /// No pin covers `(tenant_id, jurisdiction_code, valid_date)`.
    #[error("no pack pin found for jurisdiction `{jurisdiction_code}` on {valid_date}")]
    PinNotFound {
        /// Requested jurisdiction.
        jurisdiction_code: String,
        /// Requested business date.
        valid_date: BusinessDate,
    },
    /// Retroactive patch requested without a valid operator audit or matching amendment pin.
    #[error("retroactive patch requires explicit audit: {0}")]
    RetroactiveAuditRequired(String),
    /// Attempted to overwrite an already-stamped posting/filing with different digests.
    #[error("immutable pack stamp conflict on artifact `{artifact_id}`")]
    ImmutableStampConflict {
        /// Conflicting artifact ID.
        artifact_id: String,
    },
}

impl PinResolutionError {
    /// Maps this error to an RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn problem(self) -> ProblemDetails {
        let (code, status) = match &self {
            Self::PinNotFound { .. } => ("aifina.tax.pack_pin_not_found", 404),
            Self::RetroactiveAuditRequired(_) => ("aifina.tax.retroactive_audit_required", 403),
            Self::OverlappingPins { .. } | Self::ImmutableStampConflict { .. } => {
                ("aifina.tax.pack_pin_conflict", 409)
            }
            Self::InvalidPin(_) => ("aifina.tax.pack_pin_invalid", 422),
        };
        ProblemDetails::from_code(code, self.to_string()).with_status(status)
    }
}
