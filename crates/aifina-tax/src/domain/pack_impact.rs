//! Pure read-only pack impact preview, interval splitting, and applicability vs entitlement types.

use std::collections::BTreeSet;

use aifina_core::{
    BusinessDate, OrgId, ProblemDetails, TaxId, domain::temporal::ValidInterval, jcs_sha256_hex,
};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use crate::application::activation::{check_overlay, requires_install};

/// Half-open `[valid_from, valid_to)` split produced when an incoming rule overlaps an active rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntervalSplit {
    /// Unaffected slice strictly before `incoming_from`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_before: Option<DateRange>,
    /// Overlapping slice superseded by the incoming rule.
    pub replaced: DateRange,
    /// Unaffected slice strictly at or after `incoming_to`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_after: Option<DateRange>,
}

/// Serializable half-open date interval `[valid_from, valid_to)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateRange {
    /// Inclusive lower bound.
    pub valid_from: BusinessDate,
    /// Exclusive upper bound (`None` = unbounded future).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<BusinessDate>,
}

impl DateRange {
    /// True when `date` falls inside half-open `[valid_from, valid_to)`.
    #[must_use]
    pub fn covers(self, date: BusinessDate) -> bool {
        self.valid_from <= date && self.valid_to.is_none_or(|end| date < end)
    }

    /// Converts to [`ValidInterval`].
    #[must_use]
    pub const fn as_valid_interval(self) -> ValidInterval {
        ValidInterval {
            valid_from: self.valid_from,
            valid_to: self.valid_to,
        }
    }
}

/// Computes the preserved left/right slices and replaced overlap for two half-open intervals.
///
/// Returns `None` when the intervals do not intersect.
#[must_use]
pub fn split_interval(
    existing_from: BusinessDate,
    existing_to: Option<BusinessDate>,
    incoming_from: BusinessDate,
    incoming_to: Option<BusinessDate>,
) -> Option<IntervalSplit> {
    let existing_after_incoming_start = existing_to.is_none_or(|end| end > incoming_from);
    let incoming_after_existing_start = incoming_to.is_none_or(|end| end > existing_from);
    if !(existing_after_incoming_start && incoming_after_existing_start) {
        return None;
    }
    let retained_before = (existing_from < incoming_from).then_some(DateRange {
        valid_from: existing_from,
        valid_to: Some(incoming_from),
    });
    let replaced_from = existing_from.max(incoming_from);
    let replaced_to = match (existing_to, incoming_to) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let retained_after = incoming_to
        .filter(|end| existing_to.is_none_or(|t| t > *end))
        .map(|end| DateRange {
            valid_from: end,
            valid_to: existing_to,
        });
    Some(IntervalSplit {
        retained_before,
        replaced: DateRange {
            valid_from: replaced_from,
            valid_to: replaced_to,
        },
        retained_after,
    })
}

/// Update channel entitlement evaluated independently of norm applicability and app licensing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UpdateEntitlement {
    /// Active subscription grants acquisition of new packages on this channel.
    Entitled {
        /// Subscription cutoff timestamp (UTC epoch ms).
        updates_until_ms: i64,
    },
    /// Subscription expired before `as_of_ms`; existing snapshots stay readable.
    Expired {
        /// Subscription cutoff timestamp (UTC epoch ms).
        updates_until_ms: i64,
    },
    /// Subscription is active, but does not include the requested channel.
    ChannelNotAllowed {
        /// Channel rejected by entitlement.
        channel: String,
    },
    /// No untampered license/update subscription binding exists for this org.
    MissingSubscription,
}

impl UpdateEntitlement {
    /// True only when a new update may be acquired on the requested channel.
    #[must_use]
    pub const fn is_entitled(&self) -> bool {
        matches!(self, Self::Entitled { .. })
    }

    /// Maps a denied update entitlement to a distinct RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn refusal_problem(&self) -> Option<ProblemDetails> {
        let (code, detail) = match self {
            Self::Entitled { .. } => return None,
            Self::Expired { .. } => ("aifina.tax.subscription_expired", "pack updates expired"),
            Self::ChannelNotAllowed { channel } => {
                return Some(
                    ProblemDetails::from_code(
                        "aifina.tax.channel_not_entitled",
                        format!("subscription does not include channel `{channel}`"),
                    )
                    .with_status(403),
                );
            }
            Self::MissingSubscription => (
                "aifina.tax.subscription_missing",
                "no active update subscription",
            ),
        };
        Some(ProblemDetails::from_code(code, detail).with_status(403))
    }
}

/// Classifies a subscription envelope payload (`planeBRegcontent`) without mutating state.
#[must_use]
pub fn classify_subscription(
    updates_until_ms: Option<i64>,
    channels: Option<&[String]>,
    requested_channel: &str,
    now_ms: i64,
) -> UpdateEntitlement {
    let Some(until) = updates_until_ms else {
        return UpdateEntitlement::MissingSubscription;
    };
    if until < now_ms {
        return UpdateEntitlement::Expired {
            updates_until_ms: until,
        };
    }
    let has_channel = channels.is_some_and(|list| list.iter().any(|c| c == requested_channel));
    if !has_channel {
        return UpdateEntitlement::ChannelNotAllowed {
            channel: requested_channel.to_owned(),
        };
    }
    UpdateEntitlement::Entitled {
        updates_until_ms: until,
    }
}

/// Package applicability verdict evaluated independently of update channel entitlement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ApplicabilityVerdict {
    /// Incoming package is valid for installation on the current scope/parent.
    Applicable,
    /// Identical version and archive digest are already active (idempotent noop).
    AlreadyInstalledNoop,
    /// Overlay jurisdiction does not match the active parent base pack jurisdiction.
    ScopeMismatch {
        /// Jurisdiction of the active base pack.
        expected_jurisdiction: String,
        /// Jurisdiction declared by the incoming pack.
        actual_jurisdiction: String,
    },
    /// Required parent base pack is not currently active in this organization.
    ParentMissing {
        /// Missing parent pack code.
        parent_pack_id: String,
    },
    /// Parent pack is not a `federal_base` pack.
    ParentKindInvalid {
        /// Actual pack kind stored on the referenced parent.
        actual_kind: String,
    },
    /// Overlay carries a disallowed companion WASM component.
    OverlayComponentForbidden,
    /// Active parent version does not satisfy the overlay's declared range.
    ParentIncompatible {
        /// Installed parent version.
        parent_version: String,
        /// Required parent version range.
        requirement: String,
    },
    /// Overlay tries to populate a slot absent from the signed base pack.
    SlotUnauthorized {
        /// Unauthorized slot names.
        slots: BTreeSet<String>,
    },
    /// Incoming pack requires a newer core ABI version.
    MinCoreAbiUnsupported {
        /// Minimum core version required by the pack.
        required: String,
        /// Current host core version.
        current: String,
    },
    /// Incoming version is lower than the active version.
    RollbackDetected {
        /// Active version.
        current_version: String,
        /// Incoming version.
        incoming_version: String,
    },
    /// Same version carries different archive bytes.
    DigestConflict {
        /// Conflicting version.
        version: String,
    },
    /// Unknown or invalid `pack_kind` / slot combination.
    InvalidPackKind {
        /// Rejected pack kind.
        pack_kind: String,
    },
}

impl ApplicabilityVerdict {
    /// True when the package is structurally applicable (`Applicable` or `AlreadyInstalledNoop`).
    #[must_use]
    pub const fn is_applicable(&self) -> bool {
        matches!(self, Self::Applicable | Self::AlreadyInstalledNoop)
    }

    /// Returns the distinct `(problem_code, http_status)` for non-applicable verdicts.
    #[must_use]
    pub fn problem_code(&self) -> Option<(&'static str, u16)> {
        Some(match self {
            Self::Applicable | Self::AlreadyInstalledNoop => return None,
            Self::ScopeMismatch { .. } => ("aifina.tax.pack_scope_mismatch", 422),
            Self::ParentMissing { .. } => ("aifina.tax.overlay_parent_missing", 422),
            Self::ParentKindInvalid { .. } => ("aifina.tax.overlay_parent_invalid", 422),
            Self::OverlayComponentForbidden => ("aifina.tax.overlay_component_forbidden", 422),
            Self::ParentIncompatible { .. } => ("aifina.tax.overlay_parent_incompatible", 422),
            Self::SlotUnauthorized { .. } => ("aifina.tax.overlay_slot_unauthorized", 422),
            Self::MinCoreAbiUnsupported { .. } => ("aifina.tax.min_core_abi_unsupported", 422),
            Self::RollbackDetected { .. } => ("aifina.tax.tuf_rollback_detected", 409),
            Self::DigestConflict { .. } => ("aifina.tax.manifest_digest_conflict", 409),
            Self::InvalidPackKind { .. } => ("aifina.tax.invalid_pack_kind", 422),
        })
    }
}

/// Active parent pack summary returned in [`PackImpactPreview`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParentPackSnapshot {
    /// Active install identifier.
    pub install_id: TaxId,
    /// Base pack code.
    pub pack_code: String,
    /// Base pack kind.
    pub pack_kind: String,
    /// Base semantic version.
    pub semver: String,
    /// Base archive SHA-256.
    pub content_sha256: String,
    /// Base jurisdiction code.
    pub jurisdiction: String,
    /// Extension slots declared by the base pack.
    pub extension_slots: BTreeSet<String>,
}

/// Rule interval specification supplied to a read-only impact preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleIntervalSpec {
    /// Rule code within the pack.
    pub rule_code: String,
    /// Inclusive start date.
    pub valid_from: BusinessDate,
    /// Exclusive end date (`None` = open-ended).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<BusinessDate>,
}

/// Read-only preview request for a candidate pack or amendment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackImpactRequest {
    /// Incoming package code.
    pub pack_code: String,
    /// Incoming semantic version.
    pub semver: Version,
    /// Minimum core ABI version required.
    pub min_sdk_version: Version,
    /// Pack jurisdiction scope.
    pub jurisdiction: String,
    /// Update entitlement channel.
    pub channel: String,
    /// Pack kind (`federal_base` or `regional_overlay`).
    pub pack_kind: String,
    /// Canonical 64-hex SHA-256 of the candidate archive.
    pub content_sha256: String,
    /// Required parent base pack code for `regional_overlay`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_base_pack_id: Option<String>,
    /// Required parent version range for `regional_overlay`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_base_version_range: Option<String>,
    /// Extension slots populated by this pack.
    #[serde(default)]
    pub populated_slots: BTreeSet<String>,
    /// Optional companion WASM component digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_module_sha256: Option<String>,
    /// Rule intervals to compare against active rules without mutating storage.
    #[serde(default)]
    pub rules: Vec<RuleIntervalSpec>,
    /// Evaluation timestamp (UTC epoch ms).
    pub as_of_ms: i64,
    /// Optional expected parent digest to detect parent drift between preview calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_parent_sha256: Option<String>,
    /// Optional caller reconciliation key echoed for idempotent audit correlation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation_key: Option<String>,
}

/// Impact of one incoming rule interval against an active overlapping rule row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleIntervalImpact {
    /// Existing active rule ID.
    pub existing_rule_id: String,
    /// Scoped rule key (`<pack_code>/<rule_code>`).
    pub rule_key: String,
    /// Existing effective interval.
    pub existing_interval: DateRange,
    /// Incoming effective interval.
    pub incoming_interval: DateRange,
    /// Resulting preserved left/right slices and replaced overlap.
    pub split: IntervalSplit,
}

/// Existing filing snapshot potentially affected by the candidate pack/amendment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AffectedDocumentRef {
    /// Immutable snapshot identifier.
    pub snapshot_id: String,
    /// Filing unit owning the snapshot.
    pub filing_unit_id: String,
    /// Reporting period.
    pub reporting_period: String,
    /// Statutory form code.
    pub form_code: String,
    /// Snapshot status.
    pub status: String,
    /// Pack digest originally pinned on the snapshot.
    pub pack_sha256: String,
    /// Rule snapshot hash originally pinned on the snapshot.
    pub rule_snapshot_hash: String,
    /// Knowledge cutoff recorded on the snapshot.
    pub knowledge_cutoff_at_ms: i64,
    /// True when the period is sealed (`FILED_LOCKED`).
    pub filed_locked: bool,
}

/// Non-mutating preview comparing applicability, update entitlement, interval splits, and filings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackImpactPreview {
    /// Organization owning the preview scope.
    pub org_id: OrgId,
    /// Always `false`: preview never installs packs or mutates rules/snapshots.
    pub mutates_data: bool,
    /// Always `false`: pack installation/preview never extends the app license.
    pub extends_license: bool,
    /// Always `false`: pack installation/preview never confirms statutory filing submission.
    pub confirms_filing: bool,
    /// Candidate pack code.
    pub pack_code: String,
    /// Candidate semantic version.
    pub incoming_semver: String,
    /// Candidate archive digest.
    pub incoming_sha256: String,
    /// Candidate jurisdiction scope.
    pub jurisdiction: String,
    /// Candidate channel.
    pub channel: String,
    /// Active parent pack summary, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentPackSnapshot>,
    /// True when `expected_parent_sha256` was supplied and differs from the active parent digest.
    pub parent_changed_since_expected: bool,
    /// Package applicability verdict (independent of update entitlement).
    pub applicability: ApplicabilityVerdict,
    /// Update channel entitlement (independent of applicability and app license).
    pub update_entitlement: UpdateEntitlement,
    /// True only when the pack is a fresh applicable release and the channel is entitled.
    pub can_install_new: bool,
    /// Split preview showing both unaffected boundaries for every overlapping rule.
    pub rule_impacts: Vec<RuleIntervalImpact>,
    /// Existing scoped snapshots potentially affected (never modified by preview).
    pub affected_documents: Vec<AffectedDocumentRef>,
    /// Reconciliation key bound to this preview observation.
    pub reconciliation_key: String,
}

/// Evaluates package applicability against active install and optional parent pack.
#[must_use]
pub fn evaluate_applicability(
    req: &PackImpactRequest,
    current_active: Option<(&Version, &str)>,
    parent: Option<&ParentPackSnapshot>,
    core_version: &Version,
) -> ApplicabilityVerdict {
    match requires_install(
        current_active,
        &req.semver,
        &req.content_sha256,
        &req.min_sdk_version,
        core_version,
    ) {
        Ok(false) => return ApplicabilityVerdict::AlreadyInstalledNoop,
        Ok(true) => {}
        Err(err) => {
            return match err.code.as_str() {
                "aifina.tax.min_core_abi_unsupported" => {
                    ApplicabilityVerdict::MinCoreAbiUnsupported {
                        required: req.min_sdk_version.to_string(),
                        current: core_version.to_string(),
                    }
                }
                "aifina.tax.tuf_rollback_detected" => ApplicabilityVerdict::RollbackDetected {
                    current_version: current_active
                        .map(|(v, _)| v.to_string())
                        .unwrap_or_default(),
                    incoming_version: req.semver.to_string(),
                },
                _ => ApplicabilityVerdict::DigestConflict {
                    version: req.semver.to_string(),
                },
            };
        }
    }
    match req.pack_kind.as_str() {
        "federal_base" if req.populated_slots.is_empty() => ApplicabilityVerdict::Applicable,
        "regional_overlay" => {
            let Some(parent_code) = req.parent_base_pack_id.as_deref() else {
                return ApplicabilityVerdict::ParentMissing {
                    parent_pack_id: String::new(),
                };
            };
            let Some(base) = parent else {
                return ApplicabilityVerdict::ParentMissing {
                    parent_pack_id: parent_code.to_owned(),
                };
            };
            if base.pack_kind != "federal_base" {
                return ApplicabilityVerdict::ParentKindInvalid {
                    actual_kind: base.pack_kind.clone(),
                };
            }
            if base.jurisdiction != req.jurisdiction {
                return ApplicabilityVerdict::ScopeMismatch {
                    expected_jurisdiction: base.jurisdiction.clone(),
                    actual_jurisdiction: req.jurisdiction.clone(),
                };
            }
            if req.wasm_module_sha256.is_some() {
                return ApplicabilityVerdict::OverlayComponentForbidden;
            }
            let Ok(base_ver) = Version::parse(&base.semver) else {
                return ApplicabilityVerdict::ParentKindInvalid {
                    actual_kind: "invalid_semver".to_owned(),
                };
            };
            let req_str = req
                .parent_base_version_range
                .as_deref()
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(", ");
            let Ok(ver_req) = VersionReq::parse(&req_str) else {
                return ApplicabilityVerdict::ParentIncompatible {
                    parent_version: base.semver.clone(),
                    requirement: req_str,
                };
            };
            match check_overlay(
                &base_ver,
                &ver_req,
                &base.extension_slots,
                &req.populated_slots,
            ) {
                Ok(()) => ApplicabilityVerdict::Applicable,
                Err(err) if err.code == "aifina.tax.overlay_parent_incompatible" => {
                    ApplicabilityVerdict::ParentIncompatible {
                        parent_version: base.semver.clone(),
                        requirement: req_str,
                    }
                }
                Err(_) => ApplicabilityVerdict::SlotUnauthorized {
                    slots: req
                        .populated_slots
                        .difference(&base.extension_slots)
                        .cloned()
                        .collect(),
                },
            }
        }
        other => ApplicabilityVerdict::InvalidPackKind {
            pack_kind: other.to_owned(),
        },
    }
}

/// Computes a deterministic reconciliation key when the caller did not supply one.
pub fn compute_reconciliation_key(
    org_id: &OrgId,
    req: &PackImpactRequest,
    parent_sha256: Option<&str>,
) -> Result<String, ProblemDetails> {
    if let Some(key) = req
        .reconciliation_key
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        return Ok(key.to_owned());
    }
    jcs_sha256_hex(&(
        org_id.as_str(),
        &req.pack_code,
        &req.content_sha256,
        parent_sha256,
        req.as_of_ms,
    ))
    .map_err(|e| {
        ProblemDetails::from_code("aifina.tax.invalid_context", e.to_string()).with_status(422)
    })
}
