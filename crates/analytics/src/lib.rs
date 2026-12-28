//! Storage-independent analytical planning and disclosure rules.
#![forbid(unsafe_code)]

/// Logical query plans and settlement arithmetic.
pub mod planner {
    pub mod expand_bifurcate_rollup;
    pub mod owner_ledger;
    pub mod pivot_2d_compiler;
    pub mod query_cost_guard;
    pub mod semantic_query_v2;
}

/// Snapshot-consistent batch and journal-tail planning.
pub mod rollup {
    pub mod lambda_tail_merger;
}

/// Disclosure controls applied before releasing aggregates.
pub mod security {
    pub mod sealed_contour_projector;
}

/// Shared request validation, disclosure and wire rows for journal turnover adapters.
pub mod turnover;

/// Ephemeral ledger scenarios and verified narratives.
pub mod cfo_whatif;
/// Multi-entity consolidation planning over management and elimination books.
pub mod consolidation;
/// Snapshot-pinned multi-currency consolidation reconciliation and cursor guards.
pub mod consolidation_snapshot;
pub mod drilldown;
pub mod month_close;
pub mod reports;
pub mod statements;

/// Driver-independent adapters shared by native and hosted reporting.
pub mod adapters {
    pub mod month_close;
    pub mod reports;
}

/// Re-exported pure reporting/drilldown/print contracts from `aifina-sdk-reporting`.
pub use aifina_sdk_reporting as sdk_reporting;
