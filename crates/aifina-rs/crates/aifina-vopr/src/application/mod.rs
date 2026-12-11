//! Application orchestration for deterministic VOPR campaigns and trace shrinking.

pub mod trace_runner;

pub use trace_runner::{
    AccountingCommandStrategy, AccountingOp, BOOKS, CURRENCIES, CampaignConfig, CampaignReport,
    ShrunkCounterexample, VoprFailure, run_campaign, run_single_trace, shrink_failing_trace,
};
