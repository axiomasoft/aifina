//! Pre-compilation verification of a versioned (`v2`) return-input bundle against fetched
//! tax-register and close-run rows (`J15b`).
//!
//! Enforces that:
//! - Every bound source part is present and complete (even if already `Posted`).
//! - No payment or ledger leg is included more than once.
//! - Undeclared backdated rows present in the register are rejected before compilation.
//! - Close-run bindings match the exact `close_run_id`s declared for each month.
//! - External shift handoff remainders hold the bundle incomplete without altering recipients.
//! - Discrepancies carry structured source identifiers and owner remediation routes, keeping
//!   incompleteness strictly distinct from XSD and critical-control refusals.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{CurrencyCode, PrefixedUlid, ProblemDetails, WireMoney, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

use super::storage::{Row, amount, field, missing};
use crate::domain::return_inputs::{ReturnInputBundleV2, SourcePositionRef};

/// Category of a pre-compilation bundle discrepancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BundleDiscrepancyKind {
    /// Source part declared in the bundle is missing from the register slice.
    MissingPart,
    /// Source part or month slice is marked incomplete.
    IncompleteSource,
    /// Duplicate payment or ledger leg detected inside the bundle or fetched batch.
    DuplicateSource,
    /// Live register row exists that was not declared in the bound close-run inputs.
    UndeclaredBackdatedRow,
    /// Fetched close-run row does not match the bound `close_run_id`.
    CloseRunMismatch,
    /// Declared subtotal differs from verified register rows.
    AmountMismatch,
    /// Shift handoff has unverified items or remainder at the prior recipient.
    HandoffRemaining,
}

/// Structured discrepancy preserving source identity and owner remediation route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleDiscrepancy {
    /// Discrepancy category.
    pub kind: BundleDiscrepancyKind,
    /// Source category (`TAX_LEDGER_ENTRY`, `MONTH_SLICE`, `SHIFT_HANDOFF`, ...).
    pub source_kind: String,
    /// Exact identifier of the affected source, row, month, or handoff unit.
    pub source_id: String,
    /// Human-readable explanation of the mismatch.
    pub detail: String,
    /// Target route for owner review/remediation (never silently auto-corrected).
    pub owner_route: String,
}

/// Result of reconciling a [`ReturnInputBundleV2`] against prefetched register rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleVerificationReport {
    /// Canonical RFC 8785 JCS SHA-256 of the verified bundle.
    pub bundle_sha256: String,
    /// Exact month-to-close-run bindings from the bundle.
    pub close_run_ids: BTreeMap<String, PrefixedUlid>,
    /// Unique ledger leg IDs verified once.
    pub unique_leg_ids: Vec<String>,
    /// Verified taxable base subtotal computed from unique register legs.
    pub verified_base: WireMoney,
    /// Declared expected tax subtotal, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tax: Option<WireMoney>,
    /// All detected discrepancies (empty means complete and safe to compile).
    pub discrepancies: Vec<BundleDiscrepancy>,
}

impl BundleVerificationReport {
    /// Returns `true` only when zero discrepancies remain.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.discrepancies.is_empty()
    }

    /// Encodes an incomplete/mismatched verification report as `409 Conflict`, distinct from
    /// `422 aifina.tax.xsd_validation_failed` and `422 aifina.tax.ks_critical_refusal`.
    #[must_use]
    pub fn to_problem(&self) -> ProblemDetails {
        let summary = self
            .discrepancies
            .iter()
            .map(|d| format!("{:?}({}, owner={})", d.kind, d.source_id, d.owner_route))
            .collect::<Vec<_>>()
            .join("; ");
        let payload = jcs_sha256_hex(&self.discrepancies).unwrap_or_default();
        ProblemDetails::from_code(
            "aifina.tax.return_inputs_incomplete",
            format!("return bundle incomplete [{payload}]: {summary}"),
        )
        .with_status(409)
    }
}

/// Reconciles `bundle` against prefetched `batch_rows` before compiling or persisting a return.
///
/// Structural contract violations return `Err` (`422`). Slice incompleteness, missing parts,
/// duplicates, undeclared backdated rows, close-run mismatches, amount mismatches, and handoff
/// remainders are all collected into [`BundleVerificationReport::discrepancies`] so callers can
/// inspect every discrepancy source and owner route before refusing with `409`.
pub fn verify_bundle_against_batch(
    bundle: &ReturnInputBundleV2,
    batch_rows: &[Row],
    currency: CurrencyCode,
) -> Result<BundleVerificationReport, ProblemDetails> {
    let _ = bundle.validate()?;
    if currency != bundle.reporting_currency {
        return Err(ProblemDetails::from_code(
            "aifina.tax.invalid_return_inputs",
            format!(
                "store currency {currency} does not match bundle reporting_currency {}",
                bundle.reporting_currency
            ),
        )
        .with_status(422));
    }

    let mut discrepancies = Vec::new();
    let mut declared_sources: BTreeMap<(String, String), &SourcePositionRef> = BTreeMap::new();
    let mut declared_leg_ids: BTreeSet<String> = BTreeSet::new();
    let close_run_ids = bundle.close_run_map();
    let bound_run_strings: BTreeSet<&str> =
        close_run_ids.values().map(PrefixedUlid::as_str).collect();

    for month in &bundle.constituent_months {
        if !month.is_complete {
            discrepancies.push(BundleDiscrepancy {
                kind: BundleDiscrepancyKind::IncompleteSource,
                source_kind: "MONTH_SLICE".to_owned(),
                source_id: month.posting_period.clone(),
                detail: format!("month {} is marked incomplete", month.posting_period),
                owner_route: format!("close_run:{}", month.close_run_id),
            });
        }
        if month.source_positions.is_empty() {
            discrepancies.push(BundleDiscrepancy {
                kind: BundleDiscrepancyKind::MissingPart,
                source_kind: "MONTH_SLICE".to_owned(),
                source_id: month.posting_period.clone(),
                detail: format!(
                    "month {} declares zero source positions",
                    month.posting_period
                ),
                owner_route: format!("close_run:{}", month.close_run_id),
            });
        }
        for src in &month.source_positions {
            let key = (src.source_kind.clone(), src.source_id.clone());
            if declared_sources.insert(key, src).is_some() {
                discrepancies.push(BundleDiscrepancy {
                    kind: BundleDiscrepancyKind::DuplicateSource,
                    source_kind: src.source_kind.clone(),
                    source_id: src.source_id.clone(),
                    detail: format!(
                        "source {} ({}) declared more than once in bundle",
                        src.source_id, src.source_kind
                    ),
                    owner_route: format!("close_run:{}", month.close_run_id),
                });
            }
            if !src.is_complete {
                discrepancies.push(BundleDiscrepancy {
                    kind: BundleDiscrepancyKind::IncompleteSource,
                    source_kind: src.source_kind.clone(),
                    source_id: src.source_id.clone(),
                    detail: format!("source {} is marked incomplete", src.source_id),
                    owner_route: format!("source:{}", src.source_id),
                });
            }
            if matches!(
                src.source_kind.as_str(),
                "TAX_LEDGER_ENTRY" | "SHIFT_AGGREGATE" | "PAYMENT_PART"
            ) {
                declared_leg_ids.insert(src.source_id.clone());
            }
        }
    }

    // Track (id, tag) pairs for duplicate detection and sum unique base amounts per leg id.
    let mut seen_leg_tags: BTreeSet<(String, String)> = BTreeSet::new();
    let mut leg_base_by_id: BTreeMap<String, i64> = BTreeMap::new();
    let mut seen_close_runs: BTreeSet<String> = BTreeSet::new();

    for row in batch_rows {
        let kind = field(row, "kind")?;
        match kind {
            "leg" => {
                let id = field(row, "id")?.to_owned();
                let tag = row.get("tag").cloned().unwrap_or_default();
                let row_currency = CurrencyCode::parse(field(row, "currency")?).map_err(missing)?;
                if row_currency != currency {
                    return Err(missing("batch row currency mismatch"));
                }
                if !seen_leg_tags.insert((id.clone(), tag.clone())) {
                    discrepancies.push(BundleDiscrepancy {
                        kind: BundleDiscrepancyKind::DuplicateSource,
                        source_kind: "TAX_LEDGER_ENTRY".to_owned(),
                        source_id: id.clone(),
                        detail: format!("duplicate ledger leg ({id}, tag={tag}) in batch"),
                        owner_route: format!("tax_register:{id}"),
                    });
                    continue;
                }
                let signed_base = amount(row, "basis")?
                    .checked_mul(amount(row, "sign")?)
                    .ok_or_else(|| missing("signed basis overflow"))?;
                let entry = leg_base_by_id.entry(id.clone()).or_insert(0);
                *entry = entry
                    .checked_add(signed_base)
                    .ok_or_else(|| missing("verified base overflow"))?;

                if !declared_leg_ids.contains(&id) {
                    discrepancies.push(BundleDiscrepancy {
                        kind: BundleDiscrepancyKind::UndeclaredBackdatedRow,
                        source_kind: "TAX_LEDGER_ENTRY".to_owned(),
                        source_id: id.clone(),
                        detail: format!(
                            "register contains undeclared row {id} not present in bound close slice"
                        ),
                        owner_route: format!("tax_register:{id}"),
                    });
                }
            }
            "close" => {
                let Some(close_ref) = row.get("close_run_id").map(String::as_str) else {
                    let row_id = row.get("id").map_or("unknown", String::as_str).to_owned();
                    discrepancies.push(BundleDiscrepancy {
                        kind: BundleDiscrepancyKind::CloseRunMismatch,
                        source_kind: "CLOSE_RUN".to_owned(),
                        source_id: row_id.clone(),
                        detail: format!(
                            "close row {row_id} is missing required close_run_id projection"
                        ),
                        owner_route: format!("close_run:{row_id}"),
                    });
                    continue;
                };
                let period_matches = row.get("period").is_none_or(|p| {
                    close_run_ids.get(p).map(PrefixedUlid::as_str) == Some(close_ref)
                });
                if !bound_run_strings.contains(close_ref) || !period_matches {
                    discrepancies.push(BundleDiscrepancy {
                        kind: BundleDiscrepancyKind::CloseRunMismatch,
                        source_kind: "CLOSE_RUN".to_owned(),
                        source_id: close_ref.to_owned(),
                        detail: format!(
                            "close row {close_ref} does not match bound close_run_ids {bound_run_strings:?}"
                        ),
                        owner_route: format!("close_run:{close_ref}"),
                    });
                } else {
                    seen_close_runs.insert(close_ref.to_owned());
                }
            }
            _ => {}
        }
    }

    // Verify every declared close_run_id is actually present in the confirmed close slice.
    for (period, expected_run) in &close_run_ids {
        if !seen_close_runs.contains(expected_run.as_str()) {
            discrepancies.push(BundleDiscrepancy {
                kind: BundleDiscrepancyKind::MissingPart,
                source_kind: "CLOSE_RUN".to_owned(),
                source_id: expected_run.to_string(),
                detail: format!(
                    "bound close_run_id {expected_run} for period {period} is absent from confirmed close slice"
                ),
                owner_route: format!("close_run:{expected_run}"),
            });
        }
    }

    // Verify every declared leg source exists in the register and matches its declared subtotal.
    for ((kind, id), src) in &declared_sources {
        if !matches!(
            kind.as_str(),
            "TAX_LEDGER_ENTRY" | "SHIFT_AGGREGATE" | "PAYMENT_PART"
        ) {
            continue;
        }
        match leg_base_by_id.get(id) {
            None => {
                discrepancies.push(BundleDiscrepancy {
                    kind: BundleDiscrepancyKind::MissingPart,
                    source_kind: kind.clone(),
                    source_id: id.clone(),
                    detail: format!(
                        "declared source {id} ({kind}) is missing from tax register slice"
                    ),
                    owner_route: format!("source:{id}"),
                });
            }
            Some(&actual_base) => {
                if let Some(expected) = &src.amount
                    && expected.minor != actual_base
                {
                    discrepancies.push(BundleDiscrepancy {
                        kind: BundleDiscrepancyKind::AmountMismatch,
                        source_kind: kind.clone(),
                        source_id: id.clone(),
                        detail: format!(
                            "source {id} declared amount {} != verified register base {actual_base}",
                            expected.minor
                        ),
                        owner_route: format!("tax_register:{id}"),
                    });
                }
            }
        }
    }

    // Verify shift handoff boundary independently without modifying any recipient state.
    if let Some(handoff) = &bundle.shift_handoff
        && (!handoff.handoff_complete
            || handoff.verified_count != handoff.expected_count
            || handoff.prior_recipient_remaining > 0)
    {
        discrepancies.push(BundleDiscrepancy {
            kind: BundleDiscrepancyKind::HandoffRemaining,
            source_kind: "SHIFT_HANDOFF".to_owned(),
            source_id: handoff.seller_unit_ref.clone(),
            detail: format!(
                "handoff incomplete: verified={}/{}, prior_recipient_remaining={}",
                handoff.verified_count, handoff.expected_count, handoff.prior_recipient_remaining
            ),
            owner_route: format!("shift_handoff:{}", handoff.seller_unit_ref),
        });
    }

    let mut total_base_minor = 0_i64;
    for &val in leg_base_by_id.values() {
        total_base_minor = total_base_minor
            .checked_add(val)
            .ok_or_else(|| missing("total base overflow"))?;
    }
    if let Some(expected_base) = &bundle.expected_base_amount
        && expected_base.minor != total_base_minor
    {
        discrepancies.push(BundleDiscrepancy {
            kind: BundleDiscrepancyKind::AmountMismatch,
            source_kind: "BUNDLE_TOTAL".to_owned(),
            source_id: bundle.intent_key.clone(),
            detail: format!(
                "expected base {} != verified register base {total_base_minor}",
                expected_base.minor
            ),
            owner_route: format!("filing_unit:{}", bundle.filing_unit_id),
        });
    }

    Ok(BundleVerificationReport {
        bundle_sha256: bundle.bundle_sha256()?,
        close_run_ids,
        unique_leg_ids: leg_base_by_id.into_keys().collect(),
        verified_base: WireMoney {
            currency,
            minor: total_base_minor,
        },
        expected_tax: bundle.expected_tax_amount,
        discrepancies,
    })
}
