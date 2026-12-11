//! Reconstruct predecessor entries exclusively from sealed facts and historical group evidence.
use super::rollup_projection_builder::analytic_slice;
use crate::domain::{
    coa::{AccountClass, BookScope, LegSide},
    journal::{
        JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode, invalid,
        sealed::{EntryIdentity, SealedGroup},
        storno::{Reversal, StornoMode, StornoScope},
    },
};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PrefixedUlid, ProblemDetails,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct HistoricalLine {
    id: PrefixedUlid,
    number: u16,
    class: AccountClass,
    line: JournalLine,
    original_number: Option<u16>,
    profit: i64,
}
#[derive(Deserialize)]
struct HistoricalEntry {
    id: JournalEntryId,
    book: BookScope,
    date: BusinessDate,
    currency: CurrencyCode,
    document: Option<DocumentId>,
    reversed: Option<JournalEntryId>,
    red: i64,
    lines: Vec<HistoricalLine>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Evidence {
    recon_bridge_code: Option<ReconBridgeCode>,
    doc_signed_on: Option<BusinessDate>,
    storno_scope: Option<StornoScope>,
    tax_period_nu: Option<String>,
    vat_period: Option<String>,
    vat_sheet_kind: Option<String>,
}

/// Upgrade the predecessor's one-to-many or many-to-one allocations by balance class.
/// An entry with more than one funded endpoint on both sides needs historical pair evidence.
pub fn recover_group(
    id: &str,
    economic_date: &str,
    payload: &str,
    headers: &[String],
) -> Result<SealedGroup, ProblemDetails> {
    let source: Evidence = serde_json::from_str(payload).map_err(invalid)?;
    let records = headers
        .iter()
        .map(|s| serde_json::from_str::<HistoricalEntry>(s).map_err(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let first = records
        .first()
        .ok_or_else(|| invalid("missing sealed header"))?;
    let bridge = source
        .recon_bridge_code
        .or(match first.book {
            BookScope::Mgmt if records.len() == 1 => Some(ReconBridgeCode::ScopeMgmtOnly),
            BookScope::MgmtElim if records.len() == 1 => {
                Some(ReconBridgeCode::IntercompanyElimination)
            }
            _ => None,
        })
        .ok_or_else(|| invalid("missing historical bridge classification"))?;
    let mut posting = PostingGroup {
        document_id: first.document.clone(),
        economic_date: BusinessDate::parse(economic_date).map_err(invalid)?,
        doc_signed_on: source.doc_signed_on.unwrap_or(first.date),
        edo_received_on: None,
        occurred_on: first.date,
        tax_period_nu: source.tax_period_nu,
        vat_period: source.vat_period,
        vat_sheet_kind: source.vat_sheet_kind,
        functional_currency: first.currency,
        recon_bridge_code: bridge,
        entries: vec![],
    };
    let mut identities = vec![];
    let mut profits = BTreeMap::new();
    for header in records {
        if header.currency != posting.functional_currency
            || header.document != posting.document_id
            || header.date != posting.occurred_on
            || header.lines.is_empty()
        {
            return Err(invalid("inconsistent historical book emissions"));
        }
        let mut lines = vec![];
        let mut original_numbers = vec![];
        let mut ids = vec![];
        let mut classes = BTreeMap::<AccountClass, (Vec<u16>, Vec<u16>)>::new();
        let mut seen = BTreeSet::new();
        let mut pnl = 0_i128;
        for row in header.lines {
            let measures = row.line.measures();
            if usize::from(row.number) != lines.len() + 1
                || !seen.insert(row.id.clone())
                || measures == [0; 4]
                || measures
                    .iter()
                    .any(|m| if header.red == 1 { *m > 0 } else { *m < 0 })
                || row.original_number.is_some() != header.reversed.is_some()
            {
                return Err(invalid("inconsistent historical journal line"));
            }
            if row.line.leg.base_amount.minor != 0 {
                let (dr, cr) = classes.entry(row.class).or_default();
                if row.line.leg.side == LegSide::Debit {
                    dr.push(row.number)
                } else {
                    cr.push(row.number)
                }
            }
            if row.profit == 1 {
                let sign = if row.line.leg.side == LegSide::Debit {
                    -1
                } else {
                    1
                };
                pnl += i128::from(row.line.leg.base_amount.minor) * sign;
            }
            if let Some(n) = row.original_number {
                original_numbers.push(n)
            }
            ids.push(row.id);
            lines.push(row.line);
        }
        let mut pairs = vec![];
        for (debits, credits) in classes.values() {
            let sum = |ns: &[u16]| {
                ns.iter()
                    .map(|n| i128::from(lines[usize::from(*n) - 1].leg.base_amount.minor))
                    .sum::<i128>()
            };
            if sum(debits) != sum(credits) || (debits.len() != 1 && credits.len() != 1) {
                return Err(invalid("ambiguous or unbalanced historical correspondence"));
            }
            for d in debits {
                for c in credits {
                    let allocated = if debits.len() == 1 { c } else { d };
                    pairs.push(JournalPair {
                        debit_line_no: *d,
                        credit_line_no: *c,
                        base_amount: lines[usize::from(*allocated) - 1].leg.base_amount,
                        nu_amount: Money::zero(header.currency),
                    });
                }
            }
        }
        let reversal = match header.reversed {
            Some(entry_id) => Some(Reversal {
                entry_id,
                line_numbers: original_numbers,
                scope: source
                    .storno_scope
                    .ok_or_else(|| invalid("missing historical reversal scope"))?,
                mode: if header.red == 1 {
                    StornoMode::RedNegative
                } else {
                    StornoMode::CounterEntry
                },
            }),
            None if header.red == 0 => None,
            None => return Err(invalid("missing original entry")),
        };
        if profits.insert(header.book, pnl).is_some() {
            return Err(invalid("duplicate book"));
        }
        identities.push(EntryIdentity {
            id: header.id,
            line_ids: ids,
            pair_ids: (0..pairs.len())
                .map(|_| PrefixedUlid::generate("jcp").map_err(invalid))
                .collect::<Result<_, _>>()?,
            analytic_slices: lines.iter().map(analytic_slice).collect::<Result<_, _>>()?,
            reversal,
            entry_kind: None,
            line_reversals: Vec::new(),
            close_run_id: None,
        });
        posting.entries.push(JournalEntry {
            book_code: header.book,
            occurred_on: (header.date != posting.occurred_on).then_some(header.date),
            lines,
            pairs,
        });
    }
    bridge.reconcile(&profits)?;
    Ok(SealedGroup {
        id: JournalEntryId::parse(id).map_err(invalid)?,
        reason: None,
        posting,
        identities,
        force_sensitive: false,
    })
}
