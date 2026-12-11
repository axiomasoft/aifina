//! Full and partial reversals preserve the original accounting dimensions.
use super::{JournalEntry, JournalLine, invalid};
use crate::domain::coa::LegSide;
use aifina_core::{JournalEntryId, ProblemDetails};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Mechanism for reversing an entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StornoMode {
    /// Negative measures on the original side.
    RedNegative,
    /// Positive measures on the opposite side.
    CounterEntry,
}
/// Coverage required of the reversal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StornoScope {
    /// Every original line and every measure in full.
    Full,
    /// An explicitly allocated subset of the original.
    Partial,
}
/// Immutable reference to the original book entry and its line identities.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reversal {
    /// Original sealed entry ID.
    pub entry_id: JournalEntryId,
    /// One-based original line number for each new line.
    pub line_numbers: Vec<u16>,
    /// Full or partial.
    pub scope: StornoScope,
    /// Counter or red reversal.
    pub mode: StornoMode,
}
/// Four independent cumulative magnitudes, ordered as on a journal line.
pub fn consume_ceiling(
    original: [i64; 4],
    used: [i64; 4],
    delta: [i64; 4],
) -> Result<[i64; 4], ProblemDetails> {
    let mut next = used;
    for i in 0..4 {
        next[i] = delta[i]
            .checked_abs()
            .and_then(|d| used[i].checked_add(d))
            .filter(|&v| used[i] >= 0 && v <= original[i])
            .ok_or_else(overflow)?;
    }
    Ok(next)
}
fn overflow() -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.storno_overflow", "I3_STORNO_OVERFLOW")
        .with_status(409)
}
fn reverse_line(line: &mut JournalLine, mode: StornoMode) -> Result<(), ProblemDetails> {
    if mode == StornoMode::CounterEntry {
        line.leg.side = match line.leg.side {
            LegSide::Credit => LegSide::Debit,
            LegSide::Debit => LegSide::Credit,
        };
    } else {
        for n in [
            &mut line.leg.amount.minor,
            &mut line.leg.base_amount.minor,
            &mut line.nu_amount.minor,
            &mut line.qty_micro.0,
        ] {
            *n = n.checked_neg().ok_or_else(overflow)?;
        }
    }
    Ok(())
}
/// Derive a full reversal, including zero-base lines and all explicit pairs.
pub fn reverse_full_entry(
    original: &JournalEntry,
    mode: StornoMode,
) -> Result<JournalEntry, ProblemDetails> {
    let mut entry = original.clone();
    for line in &mut entry.lines {
        reverse_line(line, mode)?;
    }
    for pair in &mut entry.pairs {
        match mode {
            StornoMode::CounterEntry => {
                std::mem::swap(&mut pair.debit_line_no, &mut pair.credit_line_no)
            }
            StornoMode::RedNegative => {
                pair.base_amount.minor =
                    pair.base_amount.minor.checked_neg().ok_or_else(overflow)?;
                pair.nu_amount.minor = pair.nu_amount.minor.checked_neg().ok_or_else(overflow)?;
            }
        }
    }
    Ok(entry)
}
/// Compare measures, signs, sides and all analytics against the immutable original.
pub fn validate_reversal(
    original: &JournalEntry,
    new: &JournalEntry,
    link: &Reversal,
) -> Result<(), ProblemDetails> {
    if original.book_code != new.book_code || link.line_numbers.len() != new.lines.len() {
        return Err(invalid("reversal scope mismatch"));
    }
    let mut seen = BTreeSet::new();
    for (line, &number) in new.lines.iter().zip(&link.line_numbers) {
        let orig = usize::from(number)
            .checked_sub(1)
            .and_then(|n| original.lines.get(n))
            .ok_or_else(|| invalid("unknown original line"))?;
        if !seen.insert(number) {
            return Err(invalid("duplicate original line"));
        }
        consume_ceiling(orig.measures(), [0; 4], line.measures())?;
        let mut expected = orig.clone();
        reverse_line(&mut expected, link.mode)?;
        if link.scope == StornoScope::Partial {
            let measures = line.measures();
            if measures.iter().any(|&n| {
                if link.mode == StornoMode::RedNegative {
                    n > 0
                } else {
                    n < 0
                }
            }) {
                return Err(invalid("invalid reversal sign"));
            }
            expected.leg.amount.minor = measures[0];
            expected.leg.base_amount.minor = measures[1];
            expected.nu_amount.minor = measures[2];
            expected.qty_micro = line.qty_micro;
        }
        if &expected != line {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.storno_analytic_mismatch",
                "ERR_STORNO_ANALYTIC_MISMATCH",
            )
            .with_status(422));
        }
    }
    if link.scope == StornoScope::Full && seen.len() != original.lines.len() {
        return Err(invalid("incomplete full reversal"));
    }
    Ok(())
}
