//! Pure treasury decisions shared by bank adapters.
#![forbid(unsafe_code)]

pub mod acquiring;
pub mod categorizer;
mod connector_router;
pub mod dedup;
mod models;
mod oauth_fencing;
pub mod payments;
pub mod reconciler;
pub mod sync_worker;

pub use connector_router::BankConnectorRouter;
pub use models::{RefreshDecision, RefreshLease};
pub use oauth_fencing::OAuthRefreshFencingCoordinator;

#[cfg(test)]
mod statement_tests;
