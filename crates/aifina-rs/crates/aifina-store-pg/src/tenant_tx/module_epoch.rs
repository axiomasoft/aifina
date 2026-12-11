//! Barrier-2 transaction-local GUC `axioma.module_epochs` (`is_local = true`, zero session `SET`)
//! and `ERR_PLG_MODULE_EPOCH_STALE` error mapping for [`TenantTx`].

use std::collections::BTreeMap;

use aifina_core::canonicalize_jcs_string;
use aifina_reghub::ERR_PLG_MODULE_EPOCH_STALE;

use super::{TenantTx, map_sqlx_error};
use crate::pool_factory::PgStoreError;

/// Transaction-local PostgreSQL GUC carrying expected per-module `plg_module_epoch.generation` map.
pub const MODULE_EPOCHS_GUC: &str = "axioma.module_epochs";
/// Parameterized 1-RTT statement setting `axioma.module_epochs` with `is_local = true` (`T13` safe).
pub const APPLY_MODULE_EPOCHS_LOCAL_SQL: &str =
    "SELECT set_config('axioma.module_epochs', $1, true)";

/// Encodes per-module expected generations as canonical RFC 8785 JCS JSON (`{module_id: gen}`).
pub fn encode_module_epochs_jcs(epochs: &BTreeMap<String, u64>) -> Result<String, PgStoreError> {
    if epochs.iter().any(|(m, g)| m.trim().is_empty() || *g == 0) {
        return Err(PgStoreError::InvalidPrologue(
            "invalid module epoch entry".into(),
        ));
    }
    canonicalize_jcs_string(epochs).map_err(|e| PgStoreError::InvalidPrologue(e.to_string()))
}

/// Applies `axioma.module_epochs` transaction-locally (`is_local = true`) inside [`TenantTx`].
pub async fn apply_module_epochs_guc(
    tx: &mut TenantTx<'_>,
    epochs: &BTreeMap<String, u64>,
) -> Result<(), PgStoreError> {
    let (payload, org_id) = (encode_module_epochs_jcs(epochs)?, tx.org_id().to_owned());
    sqlx::query(APPLY_MODULE_EPOCHS_LOCAL_SQL)
        .bind(payload)
        .execute(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, &org_id))?;
    Ok(())
}

/// Maps PostgreSQL trigger exception `ERR_PLG_MODULE_EPOCH_STALE` into [`PgStoreError::ModuleEpochStale`].
#[must_use]
pub fn map_module_epoch_error(db_message: &str, org_id: &str) -> Option<PgStoreError> {
    db_message
        .contains(ERR_PLG_MODULE_EPOCH_STALE)
        .then(|| PgStoreError::ModuleEpochStale(format!("{org_id}: {db_message}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pg_module_epoch_prologue_and_stale_error_mapping() -> Result<(), Box<dyn std::error::Error>>
    {
        assert!(
            APPLY_MODULE_EPOCHS_LOCAL_SQL.contains("set_config('axioma.module_epochs', $1, true)")
        );
        assert!(
            !APPLY_MODULE_EPOCHS_LOCAL_SQL
                .to_ascii_uppercase()
                .contains("SET ")
        );
        let jcs = encode_module_epochs_jcs(&BTreeMap::from([
            ("ext.beta".into(), 3),
            ("ext.alpha".into(), 1),
        ]))?;
        assert_eq!(jcs, r#"{"ext.alpha":1,"ext.beta":3}"#);
        assert!(matches!(
            encode_module_epochs_jcs(&BTreeMap::from([("ext.z".into(), 0)])),
            Err(PgStoreError::InvalidPrologue(_))
        ));
        let mapped = map_module_epoch_error(
            "ERR_PLG_MODULE_EPOCH_STALE: module=ext.alpha live_gen=2",
            "org_01J00000000000000000000001",
        )
        .ok_or("expected ModuleEpochStale")?;
        assert!(matches!(mapped, PgStoreError::ModuleEpochStale(_)));
        let p = mapped.to_problem_details();
        assert_eq!(
            (p.status, p.code.as_str()),
            (503, "aifina.plugin.incompatible_or_parked")
        );
        Ok(())
    }
}
