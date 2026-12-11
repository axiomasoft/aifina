use super::*;
pub(super) async fn lock(
    tx: &mut Transaction<'_>,
    org: &str,
    id: &str,
) -> Result<(), ProblemDetails> {
    sqlx::query("SELECT id FROM trs_bdds_limit WHERE org_id=$1 AND id=$2 ORDER BY id FOR UPDATE")
        .bind(org)
        .bind(id)
        .fetch_optional(&mut *tx.0)
        .await
        .map_err(aifina_tax::adapters::storage::failure)?;
    Ok(())
}

#[test]
fn treasury_request_smoke_handlers_and_rls() {
    use crate::adapters::tax::{command_ability, query_ability};
    use aifina_store_sqlite::engines::bank::treasury_requests::*;
    for k in [CREATE, APPROVE, MANAGE] {
        assert_eq!(command_ability(k), Some(k));
    }
    for k in [CALENDAR, LIMITS] {
        assert_eq!(query_ability(k), Some(READ));
    }
    for table in [
        "trs_payment_request",
        "trs_bdds_limit",
        "trs_contract_schedule",
        "trs_financial_contract",
        "trs_budget_scope",
        "trs_payment_instruction",
    ] {
        assert!(MIGRATION.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
        )));
    }
}
