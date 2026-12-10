//! Persistent sibling host used by the HTTP and admission tests.
use super::ApiState;
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::flexcrm::Placement;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, flexcrm::replay_schema};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use std::sync::Arc;
use zeroize::Zeroizing;
pub(super) async fn configure(
    state: &mut ApiState,
) -> Result<(tempfile::TempDir, Arc<SqliteLifecycleHost>), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let host = Arc::new(SqliteLifecycleHost::open(
        dir.path().join("local.db"),
        &Zeroizing::new([7; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?);
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for spec in baseline_table_specs().into_iter().filter(|s| {
        matches!(
            s.name,
            "core_organization" | "ext_identity_link" | "ext_identity_alias"
        )
    }) {
        db.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    db.execute_batch(&replay_schema(false)?)?;
    db.execute_batch(include_str!("../fixtures/flexcrm/identities.sql"))?;
    tx.commit()?;
    let placements: Vec<Placement> =
        serde_json::from_str(include_str!("../fixtures/flexcrm/placements.json"))?;
    for scope in &placements {
        state.authz.grant_role(
            UserRoleAssignment {
                id: format!("sibling-{}", scope.org_id),
                org_id: scope.org_id.clone(),
                user_id: scope.principals[0].actor_id.to_string(),
                role_id: "builtin.chief_accountant".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "owner".into(),
                grant_reason: "sibling".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )?;
    }
    state
        .configure_sibling_sqlite(host.clone(), placements)
        .await?;
    Ok((dir, host))
}
