//! Position-by-position fact sequence comparison before any balance or sum calculation.
use std::collections::BTreeMap;

use aifina_core::BusinessDate;

use super::{FactType, ValidatedFact, posting::ProjectionError};

/// Authorized starting boundary for a compared fact sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceStart {
    /// Complete feed starting strictly after cursor `0`.
    Origin,
    /// Imported history starting at `first_cursor` (> 0) with a provenance proof.
    /// Does not require fabricated positions before `first_cursor`.
    ProvenImport {
        /// First included cursor in the imported history.
        first_cursor: i64,
        /// Non-empty reference/digest proving completeness at the import boundary.
        proof_ref: String,
    },
}

impl SequenceStart {
    /// Exclusive cursor immediately preceding the first expected position.
    pub fn after_cursor(&self) -> Result<i64, ProjectionError> {
        match self {
            Self::Origin => Ok(0),
            Self::ProvenImport {
                first_cursor,
                proof_ref,
            } => {
                if *first_cursor <= 0 {
                    return Err(ProjectionError::State(
                        "proven import start must be positive",
                    ));
                }
                if proof_ref.trim().is_empty() {
                    return Err(ProjectionError::State(
                        "proven import proof reference required",
                    ));
                }
                Ok(first_cursor - 1)
            }
        }
    }

    fn required_first_cursor(&self) -> Option<i64> {
        match self {
            Self::Origin => None,
            Self::ProvenImport { first_cursor, .. } => Some(*first_cursor),
        }
    }
}

/// Compared attribute of a verified FinBridge fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FactField {
    /// Identity/idempotency key (`sourceFactRef`).
    SourceFactRef,
    /// Operation type (`factType`).
    FactType,
    /// Aggregate revision (`revision`).
    Revision,
    /// Producer specification revision (`specRevision`).
    SpecRevision,
    /// ISO 4217 currency code (`money.currency`).
    Currency,
    /// Signed amount in minor units (`money.minor`).
    AmountMinor,
    /// Return/reversal/correction link (`originalFactRef`).
    OriginalFactRef,
    /// Event economic date (`economicDate`).
    EconomicDate,
    /// Inclusive service period (`servicePeriod`).
    ServicePeriod,
    /// UTC event timestamp (`occurredAt`).
    OccurredAt,
    /// Normalized economic content SHA-256 digest.
    EconomicContentDigest,
}

/// Specific discrepancy detected before totals calculation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceMismatch {
    /// Empty sequence or premature end before reaching fixed watermark `H`.
    EmptyBeforeWatermark {
        /// Cursor after which expected facts were absent.
        after_cursor: i64,
        /// Fixed inclusive upper bound `H`.
        upper_bound: i64,
    },
    /// Fact cursor lies outside `(after_cursor, upper_bound]`.
    OutOfWindow {
        /// Observed cursor outside the requested range.
        cursor: i64,
        /// Exclusive lower bound.
        after_cursor: i64,
        /// Inclusive upper bound.
        upper_bound: i64,
    },
    /// Cursors duplicated or out of strictly increasing order (for example 43 before 42).
    OutOfOrder {
        /// Preceding cursor in the stream.
        previous_cursor: i64,
        /// Cursor that violated strict monotonic order.
        observed_cursor: i64,
    },
    /// Expected cursor (such as 42 or proven start 41) is missing.
    MissingPosition {
        /// Expected cursor from the reference sequence or proven import start.
        expected_cursor: i64,
        /// Cursor observed instead, or `None` if the stream ended early.
        observed_cursor: Option<i64>,
    },
    /// Candidate stream contains an unexpected cursor absent from the reference.
    UnexpectedPosition {
        /// Extra cursor observed in the candidate stream.
        cursor: i64,
        /// Key of the unexpected fact.
        source_fact_ref: String,
    },
    /// Both streams contain the same cursor, but a compared attribute differs.
    FieldMismatch {
        /// Cursor where the mismatch occurred.
        cursor: i64,
        /// Attribute that differed.
        field: FactField,
        /// Value from the reference fact.
        expected: String,
        /// Value from the candidate fact.
        observed: String,
    },
    /// Same `sourceFactRef` reappeared with conflicting economics (e.g. +1 kopeck).
    ConflictingDuplicateKey {
        /// Cursor of the conflicting repeated delivery.
        cursor: i64,
        /// Cursor where this key was first seen.
        first_cursor: i64,
        /// Repeated identity key.
        source_fact_ref: String,
        /// First differing economic attribute.
        field: FactField,
        /// Value from the original delivery.
        first_value: String,
        /// Value from the conflicting repeat.
        repeated_value: String,
    },
}

/// First discrepancy preserved without overwriting by later errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceDiscrepancy {
    /// Zero-based position index in the aligned comparison.
    pub index: usize,
    /// Last cursor that matched completely prior to this discrepancy.
    pub last_matched_cursor: i64,
    /// Exact discrepancy reason.
    pub mismatch: SequenceMismatch,
}

/// Request to fetch the original producer sequence starting from the last match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceReplayRequest {
    /// Exclusive starting cursor (`last_matched_cursor` or `start.after_cursor()`).
    pub after_cursor: i64,
    /// Inclusive upper bound `H` of the comparison window.
    pub through_cursor: i64,
    /// Discrepancy that triggered this replay request.
    pub reason: SequenceMismatch,
}

/// Idempotent redelivery of an already-seen identity key with identical economics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateReplay {
    /// Cursor of the first delivery that established the unique movement.
    pub first_cursor: i64,
    /// Cursor of the repeated delivery.
    pub replayed_cursor: i64,
    /// Shared `sourceFactRef`.
    pub source_fact_ref: String,
}

/// Result of comparing two verified fact sequences prior to calculating totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceComparison {
    /// Authorized starting boundary.
    pub start: SequenceStart,
    /// Inclusive upper bound `H`.
    pub upper_bound: i64,
    /// Cursors that matched completely in strictly increasing order.
    pub matched_cursors: Vec<i64>,
    /// Deduplicated unique movement keys in first-seen order.
    pub unique_fact_refs: Vec<String>,
    /// Idempotent duplicate deliveries skipped during unique movement counting.
    pub duplicate_replays: Vec<DuplicateReplay>,
    /// Last cursor matched completely before any discrepancy.
    pub last_matched_cursor: i64,
    /// First discrepancy encountered, if any.
    pub first_discrepancy: Option<SequenceDiscrepancy>,
    /// Replay request starting strictly after `last_matched_cursor` when blocked.
    pub replay_request: Option<SequenceReplayRequest>,
}

impl SequenceComparison {
    /// True only when both sequences match position-by-position with zero conflicts.
    pub fn totals_calculation_allowed(&self) -> bool {
        self.first_discrepancy.is_none()
    }

    fn new(start: SequenceStart, upper_bound: i64, after_cursor: i64) -> Self {
        Self {
            start,
            upper_bound,
            matched_cursors: Vec::new(),
            unique_fact_refs: Vec::new(),
            duplicate_replays: Vec::new(),
            last_matched_cursor: after_cursor,
            first_discrepancy: None,
            replay_request: None,
        }
    }

    fn fail(mut self, index: usize, mismatch: SequenceMismatch) -> Self {
        let last_matched_cursor = self.last_matched_cursor;
        self.replay_request = Some(SequenceReplayRequest {
            after_cursor: last_matched_cursor,
            through_cursor: self.upper_bound,
            reason: mismatch.clone(),
        });
        self.first_discrepancy = Some(SequenceDiscrepancy {
            index,
            last_matched_cursor,
            mismatch,
        });
        self
    }
}

fn fact_type_name(kind: FactType) -> &'static str {
    match kind {
        FactType::PaymentCaptured => "payment.captured",
        FactType::RefundSucceeded => "refund.succeeded",
        FactType::InvoiceIssued => "invoice.issued",
        FactType::CreditNoteIssued => "credit_note.issued",
        FactType::WriteOffRecorded => "write_off.recorded",
        FactType::AllocationApplied => "allocation.applied",
        FactType::AllocationReversed => "allocation.reversed",
        FactType::ExposureOverRefund => "exposure.over_refund",
        FactType::ExposureOverCapture => "exposure.over_capture",
        FactType::ExposureDiscrepancy => "exposure.discrepancy",
    }
}

fn fmt_period(period: Option<(BusinessDate, BusinessDate)>) -> String {
    match period {
        Some((start, end)) => format!("{start}..={end}"),
        None => "none".into(),
    }
}

fn period_of(fact: &ValidatedFact) -> Option<(BusinessDate, BusinessDate)> {
    fact.details()
        .service_period
        .as_ref()
        .map(|p| (p.start_date, p.end_date))
}

fn compare_economic_fields(
    first: &ValidatedFact,
    repeated: &ValidatedFact,
) -> Option<(FactField, String, String)> {
    let a = first.details();
    let b = repeated.details();
    if a.fact_type != b.fact_type {
        return Some((
            FactField::FactType,
            fact_type_name(a.fact_type).into(),
            fact_type_name(b.fact_type).into(),
        ));
    }
    if a.revision != b.revision {
        return Some((
            FactField::Revision,
            a.revision.to_string(),
            b.revision.to_string(),
        ));
    }
    if a.money.currency != b.money.currency {
        return Some((
            FactField::Currency,
            a.money.currency.to_string(),
            b.money.currency.to_string(),
        ));
    }
    if a.money.minor != b.money.minor {
        return Some((
            FactField::AmountMinor,
            a.money.minor.to_string(),
            b.money.minor.to_string(),
        ));
    }
    if a.original_fact_ref != b.original_fact_ref {
        return Some((
            FactField::OriginalFactRef,
            a.original_fact_ref.as_deref().unwrap_or("none").into(),
            b.original_fact_ref.as_deref().unwrap_or("none").into(),
        ));
    }
    if a.economic_date != b.economic_date {
        return Some((
            FactField::EconomicDate,
            a.economic_date.to_string(),
            b.economic_date.to_string(),
        ));
    }
    let pa = period_of(first);
    let pb = period_of(repeated);
    if pa != pb {
        return Some((FactField::ServicePeriod, fmt_period(pa), fmt_period(pb)));
    }
    if first.economic_content_sha256() != repeated.economic_content_sha256() {
        return Some((
            FactField::EconomicContentDigest,
            first.economic_content_sha256().into(),
            repeated.economic_content_sha256().into(),
        ));
    }
    None
}

fn compare_aligned_facts(
    expected: &ValidatedFact,
    observed: &ValidatedFact,
) -> Option<(FactField, String, String)> {
    let a = expected.details();
    let b = observed.details();
    if a.source_fact_ref != b.source_fact_ref {
        return Some((
            FactField::SourceFactRef,
            a.source_fact_ref.clone(),
            b.source_fact_ref.clone(),
        ));
    }
    if let Some(diff) = compare_economic_fields(expected, observed) {
        return Some(diff);
    }
    if a.spec_revision != b.spec_revision {
        return Some((
            FactField::SpecRevision,
            a.spec_revision.clone(),
            b.spec_revision.clone(),
        ));
    }
    if a.occurred_at != b.occurred_at {
        return Some((
            FactField::OccurredAt,
            a.occurred_at.clone(),
            b.occurred_at.clone(),
        ));
    }
    None
}

/// Compare two verified fact sequences in `(start.after_cursor(), upper_bound]` before sums.
///
/// Validates proven import boundaries without fabricating earlier positions, checks
/// monotonic order (catching swaps like 43/42 and gaps like missing 42), compares key,
/// operation, version, currency, amount, return link, time, period, and economic digest
/// per position, deduplicates idempotent replays, and halts on conflicting key reuse.
pub fn compare_fact_sequences(
    start: SequenceStart,
    upper_bound: i64,
    reference: &[&ValidatedFact],
    candidate: &[&ValidatedFact],
) -> Result<SequenceComparison, ProjectionError> {
    let after_cursor = start.after_cursor()?;
    if upper_bound < after_cursor {
        return Err(ProjectionError::State("watermark precedes sequence start"));
    }

    // Validate the reference stream structure and ordering up front.
    let mut ref_prev = after_cursor;
    for (idx, fact) in reference.iter().enumerate() {
        let cursor = fact.details().cursor_seq;
        if cursor <= after_cursor || cursor > upper_bound {
            return Err(ProjectionError::State("reference fact outside window"));
        }
        if idx == 0
            && let Some(first) = start.required_first_cursor()
            && cursor != first
        {
            return Err(ProjectionError::State(
                "reference stream missing proven import start",
            ));
        }
        if cursor <= ref_prev {
            return Err(ProjectionError::State("reference stream out of order"));
        }
        ref_prev = cursor;
    }

    let mut report = SequenceComparison::new(start, upper_bound, after_cursor);
    let mut seen: BTreeMap<&str, (&ValidatedFact, i64)> = BTreeMap::new();

    if reference.is_empty() && candidate.is_empty() {
        if after_cursor < upper_bound {
            return Ok(report.fail(
                0,
                SequenceMismatch::EmptyBeforeWatermark {
                    after_cursor,
                    upper_bound,
                },
            ));
        }
        return Ok(report);
    }

    if candidate.is_empty() && after_cursor < upper_bound {
        return Ok(report.fail(
            0,
            SequenceMismatch::EmptyBeforeWatermark {
                after_cursor,
                upper_bound,
            },
        ));
    }

    let max_len = reference.len().max(candidate.len());
    for idx in 0..max_len {
        let exp = reference.get(idx).copied();
        let obs = candidate.get(idx).copied();

        match (exp, obs) {
            (Some(exp_fact), Some(obs_fact)) => {
                let exp_cursor = exp_fact.details().cursor_seq;
                let obs_cursor = obs_fact.details().cursor_seq;

                if obs_cursor <= after_cursor || obs_cursor > upper_bound {
                    return Ok(report.fail(
                        idx,
                        SequenceMismatch::OutOfWindow {
                            cursor: obs_cursor,
                            after_cursor,
                            upper_bound,
                        },
                    ));
                }
                if obs_cursor <= report.last_matched_cursor {
                    let previous_cursor = report.last_matched_cursor;
                    return Ok(report.fail(
                        idx,
                        SequenceMismatch::OutOfOrder {
                            previous_cursor,
                            observed_cursor: obs_cursor,
                        },
                    ));
                }
                if obs_cursor != exp_cursor {
                    // Distinguish a swap (e.g. [41, 43, 42]) from a missing cursor ([41, 43]).
                    let mismatch = if obs_cursor > exp_cursor {
                        let mut prev = obs_cursor;
                        let mut out_of_order = None;
                        for later in &candidate[idx + 1..] {
                            let c = later.details().cursor_seq;
                            if c <= prev {
                                out_of_order = Some((prev, c));
                                break;
                            }
                            prev = c;
                        }
                        if let Some((previous_cursor, observed_cursor)) = out_of_order {
                            SequenceMismatch::OutOfOrder {
                                previous_cursor,
                                observed_cursor,
                            }
                        } else {
                            SequenceMismatch::MissingPosition {
                                expected_cursor: exp_cursor,
                                observed_cursor: Some(obs_cursor),
                            }
                        }
                    } else {
                        SequenceMismatch::UnexpectedPosition {
                            cursor: obs_cursor,
                            source_fact_ref: obs_fact.details().source_fact_ref.clone(),
                        }
                    };
                    return Ok(report.fail(idx, mismatch));
                }

                // Check conflicting key reuse even when both streams contain the same positions.
                let key = obs_fact.details().source_fact_ref.as_str();
                if let Some((first_fact, first_cursor)) = seen.get(key).copied() {
                    if let Some((field, first_value, repeated_value)) =
                        compare_economic_fields(first_fact, obs_fact)
                    {
                        return Ok(report.fail(
                            idx,
                            SequenceMismatch::ConflictingDuplicateKey {
                                cursor: obs_cursor,
                                first_cursor,
                                source_fact_ref: key.into(),
                                field,
                                first_value,
                                repeated_value,
                            },
                        ));
                    }
                    if let Some((field, expected_val, observed_val)) =
                        compare_aligned_facts(exp_fact, obs_fact)
                    {
                        return Ok(report.fail(
                            idx,
                            SequenceMismatch::FieldMismatch {
                                cursor: obs_cursor,
                                field,
                                expected: expected_val,
                                observed: observed_val,
                            },
                        ));
                    }
                    report.duplicate_replays.push(DuplicateReplay {
                        first_cursor,
                        replayed_cursor: obs_cursor,
                        source_fact_ref: key.into(),
                    });
                } else {
                    if let Some((field, expected_val, observed_val)) =
                        compare_aligned_facts(exp_fact, obs_fact)
                    {
                        return Ok(report.fail(
                            idx,
                            SequenceMismatch::FieldMismatch {
                                cursor: obs_cursor,
                                field,
                                expected: expected_val,
                                observed: observed_val,
                            },
                        ));
                    }
                    seen.insert(key, (obs_fact, obs_cursor));
                    report.unique_fact_refs.push(key.into());
                }

                report.matched_cursors.push(obs_cursor);
                report.last_matched_cursor = obs_cursor;
            }
            (Some(exp_fact), None) => {
                let expected_cursor = exp_fact.details().cursor_seq;
                return Ok(report.fail(
                    idx,
                    SequenceMismatch::MissingPosition {
                        expected_cursor,
                        observed_cursor: None,
                    },
                ));
            }
            (None, Some(obs_fact)) => {
                let obs_cursor = obs_fact.details().cursor_seq;
                let mismatch = if obs_cursor <= after_cursor || obs_cursor > upper_bound {
                    SequenceMismatch::OutOfWindow {
                        cursor: obs_cursor,
                        after_cursor,
                        upper_bound,
                    }
                } else if obs_cursor <= report.last_matched_cursor {
                    SequenceMismatch::OutOfOrder {
                        previous_cursor: report.last_matched_cursor,
                        observed_cursor: obs_cursor,
                    }
                } else {
                    SequenceMismatch::UnexpectedPosition {
                        cursor: obs_cursor,
                        source_fact_ref: obs_fact.details().source_fact_ref.clone(),
                    }
                };
                return Ok(report.fail(idx, mismatch));
            }
            (None, None) => unreachable!(),
        }
    }

    Ok(report)
}

/// Gate a balance/sum calculation behind strict sequence verification.
///
/// The `calculate` closure receives only unique facts in first-seen order and is
/// executed strictly zero times when any sequence or duplicate-key discrepancy exists.
pub fn compare_fact_sequences_then<'a, T, F>(
    start: SequenceStart,
    upper_bound: i64,
    reference: &[&'a ValidatedFact],
    candidate: &[&'a ValidatedFact],
    calculate: F,
) -> Result<(SequenceComparison, Option<T>), ProjectionError>
where
    F: FnOnce(&[&'a ValidatedFact], &SequenceComparison) -> Result<T, ProjectionError>,
{
    let report = compare_fact_sequences(start, upper_bound, reference, candidate)?;
    if !report.totals_calculation_allowed() {
        return Ok((report, None));
    }
    let mut seen = std::collections::BTreeSet::new();
    let unique: Vec<&'a ValidatedFact> = candidate
        .iter()
        .copied()
        .filter(|fact| seen.insert(fact.details().source_fact_ref.as_str()))
        .collect();
    let outcome = calculate(&unique, &report)?;
    Ok((report, Some(outcome)))
}
