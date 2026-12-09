//! Ledger effects and saga receipts on the routed tenant connection.
use super::tax::transaction::Transaction;
use crate::{PgStoreError, TenantTx};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_store_sqlite::adapters::scenario::{self, ScenarioJournal};
use serde_json::Value;

impl ScenarioJournal for Transaction<'_> {
    const PG: bool = true;
    async fn journal(
        &mut self,
        ctx: &TenantCtx,
        command: &str,
        payload: &Value,
        key: &str,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        super::journal::dispatch(self.0, ctx, command, payload, key, now)
            .await?
            .ok_or_else(|| aifina_store_sqlite::adapters::hitl::invalid("missing journal handler"))
    }
}
pub(crate) async fn write(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    cmd: &str,
    payload: &Value,
    key: &str,
    now: i64,
) -> Result<String, PgStoreError> {
    let raw = canonicalize_jcs_string(payload).map_err(|e| PgStoreError::Backend(e.to_string()))?;
    scenario::apply(&mut Transaction(tx.conn()), ctx, cmd, &raw, key, now, true)
        .await
        .map_err(PgStoreError::Metadata)
}
pub(crate) async fn read(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<aifina_ports::QueryPage, PgStoreError> {
    scenario::digest(&mut Transaction(tx.conn()), ctx, raw, true)
        .await
        .map_err(PgStoreError::Metadata)
}
#[test]
fn scenario_runner_pg_registration_and_rls() {
    for spec in aifina_schema_gen::scenario_tables::tables() {
        assert!(crate::MIGRATION_TABLE_DAG.contains(&spec.name));
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&spec).expect("scenario DDL");
        assert!(crate::PG19_SDK_BASELINE_TABLES_RLS_SQL.contains(&ddl));
        assert!(ddl.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
            spec.name
        )));
    }
}

#[tokio::test]
async fn scenario_runner_pg_dispatch_checks_abilities_before_routing() {
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
    use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
    use std::sync::Arc;
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "unassigned".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
    };
    let router = Arc::new(crate::PlacementRouter::new_empty());
    let bus = crate::PgCommandBus::new(router.clone(), Arc::default());
    for cmd in [scenario::START, scenario::EXECUTE, scenario::RESUME] {
        let error = bus
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: cmd.into(),
                    idempotency_key: "scenario-contract".into(),
                    payload: Value::Null,
                },
            )
            .await
            .expect_err("scenario command requires ability");
        assert_eq!(error.status, 403);
    }
    let error = crate::PgSemanticQuery::new(router)
        .execute(
            &ctx,
            QueryRequest {
                view_key: scenario::DIGEST.into(),
                filters: Value::Null,
                limit: 1,
                cursor: None,
            },
        )
        .await
        .expect_err("review requires read ability");
    assert_eq!(error.status, 403);
}
