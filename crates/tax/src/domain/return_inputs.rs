//! Versioned (`v2`) return-input binding contract separating fresh compilation, replay,
//! amendment, incomplete slices, and legacy snapshots with unknown close origin.
//!
//! Binds a declaration request to exact `(org, filing_unit, form, form_version, tax_period)`,
//! every constituent month's immutable `close_run_id`, per-source read positions, rule pack
//! digests, and explicit rational rules with mandatory `RoundingMode`. Legacy v1 requests without
//! `schemaVersion` stay readable for historical replay only; their close origin is never inferred
//! from dates, and fresh compilation under v1 is blocked once the v2 gate is enabled.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    BusinessDate, CurrencyCode, OrgId, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode,
    TaxId, WireMoney, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};

use super::pack_pinning::ReplayPolicy;
use crate::ports::contracts::ReturnRequest;

/// Contract schema version for bound v2 return compilation requests and receipts.
pub const RETURN_INPUTS_SCHEMA_V2: &str = "2";
/// Legacy v1 contract version tag lacking close-run and source-position bindings.
pub const LEGACY_RETURN_SCHEMA_V1: &str = "1";
/// Diagnostic tag for legacy snapshots whose originating close run was never recorded.
pub const LEGACY_CLOSE_ORIGIN_UNKNOWN: &str = "legacy_v1_close_origin_unknown";

/// Distinct intent of a return compilation request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReturnOperationKind {
    /// Compile a new declaration from confirmed close-run inputs.
    Fresh,
    /// Reproduce an immutable prior snapshot from its pinned inputs.
    Replay,
    /// Compile an amended declaration referencing a sealed predecessor snapshot.
    Amendment,
}

/// Origin classification of a persisted or returned declaration input receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReturnInputOrigin {
    /// Bound explicitly to exact `close_run_id` and source-position references under v2.
    BoundV2,
    /// Legacy snapshot without recorded close-run binding; never inferred from date.
    LegacyV1Unknown,
}

/// Distinct outcome separating incompleteness from validation refusal, replay, and legacy read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReturnOutcomeKind {
    /// All required inputs verified and controls passed; eligible for signing preparation.
    ReadyForSign,
    /// Required source parts or handoff boundaries are incomplete; held for review.
    IncompleteSlice,
    /// Critical business control failed after compilation.
    CriticalRefused,
    /// Structural or schema validation failed.
    ValidationFailed,
    /// Immutable prior snapshot reproduced with matching digest.
    Replayed,
    /// Amended draft prepared alongside an untouched prior snapshot.
    AmendedDraft,
    /// Historical v1 snapshot read without fabricating a close-run binding.
    LegacyReadOnly,
}

/// Verified reference to one immutable source position inside a constituent month slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourcePositionRef {
    /// Category of the input source (e.g. `TAX_LEDGER_ENTRY`, `DEFERRED_BALANCE_SNAP`).
    pub source_kind: String,
    /// Exact identifier of the source record or aggregated batch.
    pub source_id: String,
    /// Version or revision token of the source record.
    pub source_version: String,
    /// Canonical 64-hex SHA-256 of the read boundary cursor/watermark.
    pub read_boundary_digest: String,
    /// Verified record count observed inside the read boundary.
    pub verified_count: i64,
    /// Whether the source slice completed with no missing parts.
    pub is_complete: bool,
    /// Canonical 64-hex SHA-256 of the source contents.
    pub source_digest: String,
    /// Optional monetary subtotal in exact `WireMoney`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<WireMoney>,
}

/// Exact close-run and source binding for one constituent calendar month of a tax period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConstituentMonthInput {
    /// Calendar month in `YYYY-MM` format.
    pub posting_period: String,
    /// Accounting book scope label (e.g. `RSBU`, `MGMT`).
    pub book_code: String,
    /// Exact close-run identifier (`mcr_...`) distinguishing reruns for the same month.
    pub close_run_id: PrefixedUlid,
    /// 64-hex financial fingerprint sealed on the close run.
    pub financial_fingerprint: String,
    /// Predecessor close run superseded by `close_run_id`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_predecessor_run_id: Option<PrefixedUlid>,
    /// Whether all required parts for this month are verified complete.
    pub is_complete: bool,
    /// Exact source positions captured for this month.
    pub source_positions: Vec<SourcePositionRef>,
}

/// Explicit rational rule reference with half-open validity `[valid_from, valid_to)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppliedRuleRef {
    /// Stable rule identifier.
    pub rule_code: String,
    /// Rational numerator.
    pub rate_num: i64,
    /// Strictly positive rational denominator.
    pub rate_den: i64,
    /// Explicit rounding policy (no hidden default).
    pub rounding_mode: RoundingMode,
    /// Inclusive start date of the rule interval.
    pub valid_from: BusinessDate,
    /// Exclusive end date of the rule interval (`None` = open-ended).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<BusinessDate>,
    /// Date on which this rule revision entered the knowledge base.
    pub registered_at_date: BusinessDate,
}

impl AppliedRuleRef {
    /// Validates rational rate bounds and half-open interval ordering.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if self.rule_code.trim().is_empty() {
            return Err(invalid("rule_code must not be empty"));
        }
        RationalRate::new(self.rate_num, self.rate_den).map_err(|e| invalid(e.to_string()))?;
        if self.valid_to.is_some_and(|end| end <= self.valid_from) {
            return Err(invalid("rule valid_to must be strictly after valid_from"));
        }
        Ok(())
    }

    /// Returns `true` when `date` falls inside half-open `[valid_from, valid_to)`.
    #[must_use]
    pub fn covers(&self, date: BusinessDate) -> bool {
        date >= self.valid_from && self.valid_to.is_none_or(|end| date < end)
    }
}

/// Pinned rule-pack, schema, control, and engine digests bound to the return compilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackInputPin {
    /// Installed pack row identifier.
    pub pack_install_id: TaxId,
    /// Pack code.
    pub pack_id: String,
    /// Pack semantic version.
    pub pack_semver: String,
    /// 64-hex SHA-256 of the installed pack archive.
    pub pack_sha256: String,
    /// 64-hex SHA-256 of the resolved rule snapshot.
    pub rule_snapshot_hash: String,
    /// 64-hex SHA-256 of the form XSD schema.
    pub xsd_sha256: String,
    /// 64-hex SHA-256 of the form control predicates.
    pub cel_rules_sha256: String,
    /// Compiler/engine version tag.
    pub engine_version: String,
    /// Optional 64-hex SHA-256 of the country calculation WASM component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_module_sha256: Option<String>,
    /// Optional 64-hex SHA-256 of the calculation rule trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_trace_sha256: Option<String>,
    /// Explicit historical vs retroactive replay policy.
    pub replay_policy: ReplayPolicy,
    /// Audited justification/reference required when `replay_policy == ApplyRetroactivePatch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retroactive_audit_ref: Option<String>,
}

/// Optional handoff boundary check linking return inputs to an external shift transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShiftHandoffBoundary {
    /// Scoped seller/unit reference verified before reading the closed slice.
    pub seller_unit_ref: String,
    /// Total items expected in the handoff scope.
    pub expected_count: i64,
    /// Items verified at the current recipient.
    pub verified_count: i64,
    /// Items still remaining at the prior recipient (must be `0` to release transition).
    pub prior_recipient_remaining: i64,
    /// Whether the shift handoff boundary itself is complete.
    pub handoff_complete: bool,
}

/// Versioned (`v2`) return input bundle distinguishing every run before compilation begins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReturnInputBundleV2 {
    /// Contract version (strictly `"2"`).
    pub schema_version: String,
    /// Caller idempotency / reconciliation key scoped to current rights.
    pub intent_key: String,
    /// Operation classification (`FRESH`, `REPLAY`, `AMENDMENT`).
    pub operation_kind: ReturnOperationKind,
    /// Organization owning the filing.
    pub org_id: OrgId,
    /// Filing unit identifier.
    pub filing_unit_id: TaxId,
    /// Signed form code.
    pub form_code: String,
    /// Signed form edition/version.
    pub form_version: String,
    /// Tax period (`YYYY-MM`, `YYYY-Q[1-4]`, or `YYYY`).
    pub tax_period: String,
    /// Every constituent month of `tax_period` bound to an exact `close_run_id`.
    pub constituent_months: Vec<ConstituentMonthInput>,
    /// Functional reporting currency (ISO 4217).
    pub reporting_currency: CurrencyCode,
    /// Effective date for rule applicability checks.
    pub effective_date: BusinessDate,
    /// Knowledge cutoff timestamp (UTC epoch ms).
    pub knowledge_cutoff_at_ms: i64,
    /// Exact pack, schema, control, and engine digests.
    pub pack_ref: PackInputPin,
    /// Explicit rational rules selected for this compilation.
    #[serde(default)]
    pub applied_rules: Vec<AppliedRuleRef>,
    /// Prior snapshot required for `REPLAY` and `AMENDMENT`, forbidden for `FRESH`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_snapshot_id: Option<TaxId>,
    /// Optional 64-hex SHA-256 of the expected/prior file to guard against substitution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_file_sha256: Option<String>,
    /// Explicit justification required for `AMENDMENT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amendment_justification: Option<String>,
    /// Optional expected taxable base subtotal for independent reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_base_amount: Option<WireMoney>,
    /// Optional expected tax subtotal for independent reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tax_amount: Option<WireMoney>,
    /// Optional external shift handoff verification boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift_handoff: Option<ShiftHandoffBoundary>,
}

/// Versioned receipt distinguishing live compilation, replay, amendment, incompleteness, and legacy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReturnInputReceiptV2 {
    /// Contract version (`"2"` for bound receipts, `"1"` for legacy read-only).
    pub schema_version: String,
    /// Origin status (`BOUND_V2` or `LEGACY_V1_UNKNOWN`).
    pub origin: ReturnInputOrigin,
    /// Snapshot identifier.
    pub aggregate_id: TaxId,
    /// Distinct outcome classification.
    pub outcome: ReturnOutcomeKind,
    /// Compiled file SHA-256 when a file exists (`None` for incomplete slices without file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    /// Canonical RFC 8785 JCS SHA-256 of [`ReturnInputBundleV2`] (`None` for legacy snapshots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_bundle_sha256: Option<String>,
    /// Map `YYYY-MM -> close_run_id` (always empty for `LEGACY_V1_UNKNOWN`).
    #[serde(default)]
    pub bound_close_run_ids: BTreeMap<String, PrefixedUlid>,
    /// Base snapshot ID for `REPLAY` or `AMENDMENT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_snapshot_id: Option<TaxId>,
    /// Non-empty when `outcome == IncompleteSlice`.
    #[serde(default)]
    pub incomplete_reasons: Vec<String>,
    /// Diagnostic marker for downgraded legacy snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_note: Option<String>,
}

/// Result of classifying a raw return request through the v2 compatibility/rollback gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassifiedReturnRequest {
    /// Validated v2 bound request.
    V2(Box<ReturnInputBundleV2>),
    /// Legacy v1 request strictly scoped to reading/replaying an existing snapshot.
    LegacyReplay(ReturnRequest),
    /// Legacy v1 fresh compilation (permitted only when rollback gate is explicitly disabled).
    LegacyFresh(ReturnRequest),
}

fn invalid(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_return_inputs", detail).with_status(422)
}

fn check_sha64(label: &str, value: &str) -> Result<(), ProblemDetails> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid(format!(
            "{label} must be 64 lowercase hex characters"
        )));
    }
    Ok(())
}

fn check_month_format(month: &str) -> bool {
    let b = month.as_bytes();
    if b.len() != 7 || b[4] != b'-' {
        return false;
    }
    let year_ok = b[..4].iter().all(u8::is_ascii_digit);
    let m = month[5..7].parse::<u8>().ok();
    year_ok && matches!(m, Some(1..=12))
}

/// Returns the complete ordered list of `YYYY-MM` months covered by `tax_period`.
///
/// Accepts monthly (`YYYY-MM`), quarterly (`YYYY-Q1`..`YYYY-Q4`), and annual (`YYYY`) periods.
pub fn expected_constituent_months(tax_period: &str) -> Result<Vec<String>, ProblemDetails> {
    if check_month_format(tax_period) {
        return Ok(vec![tax_period.to_owned()]);
    }
    let b = tax_period.as_bytes();
    if b.len() == 4 && b.iter().all(u8::is_ascii_digit) {
        return Ok((1..=12).map(|m| format!("{tax_period}-{m:02}")).collect());
    }
    if b.len() == 7 && b[4] == b'-' && b[5] == b'Q' && b[..4].iter().all(u8::is_ascii_digit) {
        let q = (b[6] as char).to_digit(10);
        if let Some(q @ 1..=4) = q {
            let start = (q - 1) * 3 + 1;
            let year = &tax_period[..4];
            return Ok((start..start + 3)
                .map(|m| format!("{year}-{m:02}"))
                .collect());
        }
    }
    Err(invalid(format!("unsupported tax_period `{tax_period}`")))
}

impl ReturnInputBundleV2 {
    /// Validates structural contract invariants and returns any incompleteness reasons.
    ///
    /// Structural violations return `Err` (`422`). A non-empty `Ok(reasons)` means the request is
    /// syntactically valid but the underlying slice is incomplete and must remain on review
    /// (`IncompleteSlice`), never conflated with schema/XSD or critical-control refusals.
    pub fn validate(&self) -> Result<Vec<String>, ProblemDetails> {
        if self.schema_version != RETURN_INPUTS_SCHEMA_V2 {
            return Err(ProblemDetails::from_code(
                "aifina.tax.unsupported_return_schema",
                format!(
                    "expected schemaVersion {RETURN_INPUTS_SCHEMA_V2}, got `{}`",
                    self.schema_version
                ),
            )
            .with_status(422));
        }
        if self.intent_key.trim().is_empty()
            || self.form_code.trim().is_empty()
            || self.form_version.trim().is_empty()
            || self.pack_ref.pack_id.trim().is_empty()
            || self.pack_ref.pack_semver.trim().is_empty()
            || self.pack_ref.engine_version.trim().is_empty()
        {
            return Err(invalid(
                "intent_key, form, version, pack, and engine fields must not be empty",
            ));
        }
        if self.knowledge_cutoff_at_ms < 0 {
            return Err(invalid("knowledge_cutoff_at_ms must be non-negative"));
        }
        match self.operation_kind {
            ReturnOperationKind::Fresh if self.base_snapshot_id.is_some() => {
                return Err(invalid("FRESH compilation must not set base_snapshot_id"));
            }
            ReturnOperationKind::Replay if self.base_snapshot_id.is_none() => {
                return Err(invalid("REPLAY requires base_snapshot_id"));
            }
            ReturnOperationKind::Amendment => {
                if self.base_snapshot_id.is_none() {
                    return Err(invalid("AMENDMENT requires base_snapshot_id"));
                }
                if self
                    .amendment_justification
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    return Err(invalid(
                        "AMENDMENT requires non-empty amendment_justification",
                    ));
                }
            }
            _ => {}
        }
        if self.pack_ref.replay_policy == ReplayPolicy::ApplyRetroactivePatch
            && self
                .pack_ref
                .retroactive_audit_ref
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Err(invalid(
                "APPLY_RETROACTIVE_PATCH requires retroactive_audit_ref",
            ));
        }
        for (label, digest) in [
            ("pack_sha256", self.pack_ref.pack_sha256.as_str()),
            (
                "rule_snapshot_hash",
                self.pack_ref.rule_snapshot_hash.as_str(),
            ),
            ("xsd_sha256", self.pack_ref.xsd_sha256.as_str()),
            ("cel_rules_sha256", self.pack_ref.cel_rules_sha256.as_str()),
        ] {
            check_sha64(label, digest)?;
        }
        for (label, opt) in [
            ("wasm_module_sha256", &self.pack_ref.wasm_module_sha256),
            ("rule_trace_sha256", &self.pack_ref.rule_trace_sha256),
            ("previous_file_sha256", &self.previous_file_sha256),
        ] {
            if let Some(val) = opt {
                check_sha64(label, val)?;
            }
        }
        for (label, money) in [
            ("expected_base_amount", &self.expected_base_amount),
            ("expected_tax_amount", &self.expected_tax_amount),
        ] {
            if let Some(m) = money
                && m.currency != self.reporting_currency
            {
                return Err(invalid(format!(
                    "{label} currency {} does not match reporting_currency {}",
                    m.currency, self.reporting_currency
                )));
            }
        }
        for rule in &self.applied_rules {
            rule.validate()?;
        }

        let expected: BTreeSet<String> = expected_constituent_months(&self.tax_period)?
            .into_iter()
            .collect();
        let mut seen = BTreeSet::new();
        let mut incomplete = Vec::new();
        for month in &self.constituent_months {
            if !check_month_format(&month.posting_period) || month.book_code.trim().is_empty() {
                return Err(invalid(
                    "constituent month must specify valid YYYY-MM and book_code",
                ));
            }
            if !seen.insert(month.posting_period.clone()) {
                return Err(invalid(format!(
                    "duplicate constituent month `{}`",
                    month.posting_period
                )));
            }
            check_sha64("financial_fingerprint", &month.financial_fingerprint)?;
            if !month.is_complete {
                incomplete.push(format!("month:{}:incomplete", month.posting_period));
            }
            if month.source_positions.is_empty() {
                incomplete.push(format!("month:{}:missing_sources", month.posting_period));
            }
            for src in &month.source_positions {
                if src.source_kind.trim().is_empty()
                    || src.source_id.trim().is_empty()
                    || src.source_version.trim().is_empty()
                    || src.verified_count < 0
                {
                    return Err(invalid(
                        "source position fields must be non-empty with verified_count >= 0",
                    ));
                }
                check_sha64("read_boundary_digest", &src.read_boundary_digest)?;
                check_sha64("source_digest", &src.source_digest)?;
                if let Some(amt) = &src.amount
                    && amt.currency != self.reporting_currency
                {
                    return Err(invalid(format!(
                        "source `{}` currency {} does not match {}",
                        src.source_id, amt.currency, self.reporting_currency
                    )));
                }
                if !src.is_complete {
                    incomplete.push(format!("source:{}:incomplete", src.source_id));
                }
            }
        }
        if seen != expected {
            return Err(invalid(format!(
                "constituent_months {seen:?} must match tax_period `{}` months {expected:?}",
                self.tax_period
            )));
        }
        if let Some(handoff) = &self.shift_handoff {
            if handoff.seller_unit_ref.trim().is_empty()
                || handoff.expected_count < 0
                || handoff.verified_count < 0
                || handoff.prior_recipient_remaining < 0
            {
                return Err(invalid(
                    "shift_handoff counts must be non-negative with non-empty seller_unit_ref",
                ));
            }
            if !handoff.handoff_complete
                || handoff.verified_count != handoff.expected_count
                || handoff.prior_recipient_remaining > 0
            {
                incomplete.push(format!(
                    "shift_handoff:{}:verified={}/{}:remaining={}",
                    handoff.seller_unit_ref,
                    handoff.verified_count,
                    handoff.expected_count,
                    handoff.prior_recipient_remaining
                ));
            }
        }
        Ok(incomplete)
    }

    /// Computes canonical RFC 8785 JCS SHA-256 distinguishing runs before calculation.
    pub fn bundle_sha256(&self) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(self).map_err(|e| invalid(e.to_string()))
    }

    /// Validates contract invariants and rejects incomplete slices with `409 Conflict`.
    pub fn require_complete(&self) -> Result<String, ProblemDetails> {
        let incomplete = self.validate()?;
        if !incomplete.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.tax.return_inputs_incomplete",
                format!(
                    "return input slice is incomplete: {}",
                    incomplete.join(", ")
                ),
            )
            .with_status(409));
        }
        self.bundle_sha256()
    }

    /// Guard against substituting a file produced for a different close run/snapshot.
    pub fn verify_file_digest(&self, candidate_sha256: &str) -> Result<(), ProblemDetails> {
        check_sha64("candidate_file_sha256", candidate_sha256)?;
        if let Some(expected) = &self.previous_file_sha256
            && expected != candidate_sha256
            && self.operation_kind == ReturnOperationKind::Replay
        {
            return Err(ProblemDetails::from_code(
                "aifina.tax.return_file_substitution_blocked",
                "candidate file digest does not match expected pinned snapshot digest",
            )
            .with_status(409));
        }
        Ok(())
    }

    /// Builds a map `YYYY-MM -> close_run_id` from validated constituent months.
    #[must_use]
    pub fn close_run_map(&self) -> BTreeMap<String, PrefixedUlid> {
        self.constituent_months
            .iter()
            .map(|m| (m.posting_period.clone(), m.close_run_id.clone()))
            .collect()
    }
}

/// Builds a read-only receipt for a legacy snapshot without fabricating a close-run ID from date.
#[must_use]
pub fn legacy_snapshot_receipt(
    snapshot_id: TaxId,
    content_sha256: Option<String>,
) -> ReturnInputReceiptV2 {
    ReturnInputReceiptV2 {
        schema_version: LEGACY_RETURN_SCHEMA_V1.to_owned(),
        origin: ReturnInputOrigin::LegacyV1Unknown,
        aggregate_id: snapshot_id,
        outcome: ReturnOutcomeKind::LegacyReadOnly,
        content_sha256,
        input_bundle_sha256: None,
        bound_close_run_ids: BTreeMap::new(),
        base_snapshot_id: None,
        incomplete_reasons: Vec::new(),
        origin_note: Some(LEGACY_CLOSE_ORIGIN_UNKNOWN.to_owned()),
    }
}

/// Selects the active rule revision for `operation_date` as of `knowledge_cutoff_date`.
///
/// Later `registered_at_date` entries take precedence only when `<= knowledge_cutoff_date`,
/// and interval matching is strictly half-open `[valid_from, valid_to)`.
#[must_use]
pub fn select_effective_rule<'a>(
    rules: &'a [AppliedRuleRef],
    rule_code: &str,
    operation_date: BusinessDate,
    knowledge_cutoff_date: BusinessDate,
) -> Option<&'a AppliedRuleRef> {
    rules
        .iter()
        .filter(|r| {
            r.rule_code == rule_code
                && r.registered_at_date <= knowledge_cutoff_date
                && r.covers(operation_date)
        })
        .max_by(|a, b| a.registered_at_date.cmp(&b.registered_at_date))
}

/// Classifies a raw JSON request under the v2 compatibility and rollback gate.
///
/// When `allow_legacy_new_compile` is `false`, legacy v1 requests without `baseSnapshotId` are
/// blocked (`422 aifina.tax.legacy_return_contract_blocked`) while historical replays stay open.
pub fn classify_return_request(
    raw: &str,
    allow_legacy_new_compile: bool,
) -> Result<ClassifiedReturnRequest, ProblemDetails> {
    let val: serde_json::Value = serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
    let Some(obj) = val.as_object() else {
        return Err(invalid("return request payload must be a JSON object"));
    };
    if let Some(version) = obj.get("schemaVersion") {
        let ver = version.as_str().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.tax.unsupported_return_schema",
                "schemaVersion must be a string",
            )
            .with_status(422)
        })?;
        if ver != RETURN_INPUTS_SCHEMA_V2 {
            return Err(ProblemDetails::from_code(
                "aifina.tax.unsupported_return_schema",
                format!("unsupported schemaVersion `{ver}`"),
            )
            .with_status(422));
        }
        let bundle: ReturnInputBundleV2 =
            serde_json::from_value(val).map_err(|e| invalid(e.to_string()))?;
        let _ = bundle.validate()?;
        return Ok(ClassifiedReturnRequest::V2(Box::new(bundle)));
    }
    let legacy: ReturnRequest = serde_json::from_value(val).map_err(|e| invalid(e.to_string()))?;
    if legacy.base_snapshot_id.is_some() {
        return Ok(ClassifiedReturnRequest::LegacyReplay(legacy));
    }
    if !allow_legacy_new_compile {
        return Err(ProblemDetails::from_code(
            "aifina.tax.legacy_return_contract_blocked",
            "new return compilation requires schemaVersion 2 with explicit close_run_id bindings",
        )
        .with_status(422));
    }
    Ok(ClassifiedReturnRequest::LegacyFresh(legacy))
}
