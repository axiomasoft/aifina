//! Pure treasury decisions shared by bank adapters.
#![forbid(unsafe_code)]

pub mod acquiring;
pub mod adapters;
pub mod autopilot;
pub use aifina_sdk_treasury::{
    bdds_guard, budget_limits, calendar_deferral, calendar_deferral_decision,
    categorization_memory, escalation_decision, execution_limit_guard, financial_contracts,
    forecast, payment_calendar, reconciler, review_digest, statement_import,
};
pub mod categorizer;
mod connector_router;
pub mod dedup;
mod models;
mod oauth_fencing;
pub mod payment_replacement;
pub mod payment_request;
pub mod payments;
pub mod statement_valuation;
pub mod sync_worker;
pub mod treasury_commands;

pub use connector_router::BankConnectorRouter;
pub use models::{RefreshDecision, RefreshLease};
pub use oauth_fencing::OAuthRefreshFencingCoordinator;

#[cfg(test)]
mod statement_incremental_tests;
#[cfg(test)]
mod statement_tests;

#[cfg(test)]
#[test]
fn registry_abilities_distinguish_write_and_read_without_legacy_alias() {
    use crate::adapters::bank::{command_ability, query_ability};
    use crate::statement_import::{
        ACCEPT_COMMAND, CANCEL_COMMAND, LEGACY_IMPORT_COMMAND, LEGACY_SYNC_COMMAND,
        LOOKUP_BY_INTENT_QUERY, READ_ATTEMPT_QUERY, REQUEST_SYNC_COMMAND, STAGE_FILE_COMMAND,
        UNPROCESSED_REPORT_QUERY,
    };
    for cmd in [
        STAGE_FILE_COMMAND,
        REQUEST_SYNC_COMMAND,
        ACCEPT_COMMAND,
        CANCEL_COMMAND,
        LEGACY_IMPORT_COMMAND,
        LEGACY_SYNC_COMMAND,
    ] {
        assert_eq!(command_ability(cmd), Some("bank.statement.import_match"));
    }
    for qry in [
        READ_ATTEMPT_QUERY,
        LOOKUP_BY_INTENT_QUERY,
        UNPROCESSED_REPORT_QUERY,
    ] {
        assert_eq!(query_ability(qry), Some("bank.statement.read"));
    }
    assert_ne!(STAGE_FILE_COMMAND, LEGACY_IMPORT_COMMAND);
    assert_ne!(REQUEST_SYNC_COMMAND, LEGACY_SYNC_COMMAND);
}
