//! Storage-independent analytical planning and disclosure rules, re-exporting pure engines
//! from [`aifina_sdk_reporting`].
#![forbid(unsafe_code)]

pub use aifina_sdk_reporting::{
    cfo_whatif, consolidation, consolidation_snapshot, drilldown, planner, reports, rollup,
    security, turnover,
};

pub mod month_close;
pub mod statements;

/// Driver-independent adapters shared by native and hosted reporting.
pub mod adapters {
    pub mod month_close;
    pub mod reports;
}
