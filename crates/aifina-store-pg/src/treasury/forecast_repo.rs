//! JSON lookup on the active treasury transaction for its SQL dialect.
pub(super) const BANK_LEDGER_ACCOUNT: &str =
    "(CAST(o.settings AS jsonb) -> 'bankLedgerAccounts' ->> a.id)";

#[test]
fn forecast_dispatch_and_append_only_rls_installation() {
    use crate::adapters::tax::{command_ability, query_ability};
    use aifina_store_sqlite::engines::bank::{forecast, treasury_requests};
    assert_eq!(
        command_ability(forecast::GENERATE),
        Some(treasury_requests::CREATE)
    );
    assert_eq!(query_ability(forecast::VIEW), Some(treasury_requests::READ));
    assert!(super::MIGRATION.contains(
        "CALL axioma.install_paired_force_rls('public', 'trs_cash_forecast_snap', 'org_id'"
    ));
}
