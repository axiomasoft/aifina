//! Bound estimated scan and pivot costs before materialization.

pub(super) const EAGER_CELLS: u64 = 5_000;

/// Expansion strategy for a two-dimensional report.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Expansion {
    /// Materialize all requested cells.
    Eager,
    /// Fetch children only for an opened group.
    LazyChildren,
}

/// Independent limits supplied by the deployment for each query.
#[derive(Clone, Copy, Debug)]
pub struct QueryCostGuard {
    /// Maximum estimated input facts across all branches.
    pub max_scan_rows: u64,
    /// Maximum estimated pivot cardinality.
    pub max_cells: u64,
}

impl QueryCostGuard {
    /// Checks the estimates without wrapping and selects the expansion strategy.
    pub fn assess(
        &self,
        rows: u64,
        columns: u64,
        scan_rows: u64,
    ) -> Result<Expansion, &'static str> {
        let cells = rows.checked_mul(columns).ok_or("ERR_QUERY_COST")?;
        if cells > self.max_cells || scan_rows > self.max_scan_rows {
            return Err("ERR_QUERY_COST");
        }
        Ok(if cells <= EAGER_CELLS {
            Expansion::Eager
        } else {
            Expansion::LazyChildren
        })
    }
}
