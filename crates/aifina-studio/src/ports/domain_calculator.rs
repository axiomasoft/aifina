//! Pure formula evaluation over a proposed document revision.
use crate::domain::form_session::{Accumulators, CellEdits, DocumentRows, FormError};
use aifina_core::{Money, PrefixedUlid};
use std::collections::{BTreeMap, HashMap};

/// Immutable proposed document passed to a calculator.
pub struct DocState<'a> {
    pub(crate) rows: &'a DocumentRows,
    pub(crate) edits: &'a CellEdits,
}

impl DocState<'_> {
    /// Return the proposed value for the requested cell.
    pub fn value(&self, row: &PrefixedUlid, column: &str) -> Option<Money> {
        self.edits
            .get(&(row.clone(), column.to_owned()))
            .or_else(|| self.rows.get(row)?.get(column))
            .copied()
    }

    /// Iterate only the cells touched by the input operation.
    pub fn edited(&self) -> &CellEdits {
        self.edits
    }
}

/// Proposed column totals visible during a T0 calculation.
pub struct AccumulatorView<'a> {
    pub(crate) current: &'a Accumulators,
    pub(crate) proposed: &'a HashMap<String, Money>,
}

impl AccumulatorView<'_> {
    /// Column total including the current input edit.
    pub fn total(&self, column: &str) -> Option<Money> {
        self.proposed
            .get(column)
            .copied()
            .or_else(|| self.current.total(column))
    }
    /// Last committed calculator-owned accumulator.
    pub fn calculated(&self, name: &str) -> Option<Money> {
        self.current.calculated(name)
    }
}

/// Calculation result held apart from committed state until validation succeeds.
#[derive(Default)]
pub struct Calculation {
    /// Final derived cell values.
    pub patch: CellEdits,
    /// Replacements for named formula accumulators.
    pub accumulators: BTreeMap<String, Money>,
}

/// Domain-owned formulas, invoked without database or transport access.
pub trait DomainCalculator {
    /// Compute derived edits in topological order against the staged inputs and totals.
    fn recalculate_t0(
        &self,
        doc_state: &DocState<'_>,
        cone: &[String],
        accumulators: &AccumulatorView<'_>,
    ) -> Result<Calculation, FormError>;
}
