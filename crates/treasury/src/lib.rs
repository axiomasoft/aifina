//! Pure treasury decisions shared by bank adapters.
#![forbid(unsafe_code)]

pub mod acquiring;
pub mod adapters;
pub mod autopilot;
pub mod bdds_guard;
pub mod budget_limits;
pub mod calendar_deferral;
pub mod calendar_deferral_decision;
pub mod categorization_memory;
pub mod categorizer;
mod connector_router;
pub mod dedup;
pub mod escalation_decision;
pub mod execution_limit_guard;
pub mod financial_contracts;
pub mod forecast;
mod models;
mod oauth_fencing;
pub mod payment_calendar;
pub mod payment_replacement;
pub mod payment_request;
pub mod payments;
pub mod reconciler;
pub mod review_digest;
pub mod statement_import;
pub mod statement_valuation;
pub mod sync_worker;
pub mod treasury_commands;

pub use connector_router::BankConnectorRouter;
pub use models::{RefreshDecision, RefreshLease};
pub use oauth_fencing::OAuthRefreshFencingCoordinator;

/// Re-exported pure treasury/budgeting/reconciliation engine from `aifina-sdk-treasury`.
pub use aifina_sdk_treasury as sdk_treasury;

#[cfg(test)]
mod statement_incremental_tests;
#[cfg(test)]
mod statement_tests;
