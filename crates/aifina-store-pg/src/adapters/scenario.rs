//! Ledger effects and saga receipts on the routed tenant connection.
use super::tax::transaction::Transaction;
use crate::{PgStoreError, TenantTx};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_store_sqlite::adapters::scenario::{self, ScenarioJournal};
use serde_json::Value;

mod memory;

impl ScenarioJournal for Transaction<'_> {
    const PG: bool = true;
    const SIMILARITY: &'static str = memory::SIMILARITY;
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
            .ok_or_else(|| aifina_docs::adapters::hitl::invalid("missing journal handler"))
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
pub(crate) async fn saga(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    cmd: &aifina_ports::CommandEnvelope,
) -> Result<aifina_ports::CommandReceipt, PgStoreError> {
    use crate::outbox::{
        IdempotentClaimOutcome as Claim, claim_idempotency_lease_pg19,
        complete_cmd_receipt_cas_pg19,
    };
    let now = jiff::Timestamp::now().as_millisecond();
    let kind = cmd.command_key.as_str();
    let raw =
        canonicalize_jcs_string(&cmd.payload).map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let key = cmd.idempotency_key.as_str();
    let mut db = Transaction(tx.conn());
    let saved = scenario::sibling::replay(&mut db, ctx, kind, &raw, key, now).await;
    if let Some(r) = saved.map_err(PgStoreError::Metadata)? {
        return Ok(r);
    }
    let hash = aifina_core::jcs_sha256_hex(&(kind, &raw))
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let org = ctx.org_id.as_str();
    let claim =
        claim_idempotency_lease_pg19(tx.conn(), org, kind, key, &hash, now / 1000, 30).await?;
    let lease = match claim {
        Claim::ClaimedFresh { lease_token, .. } | Claim::StolenExpired { lease_token, .. } => {
            lease_token
        }
        _ => return Err(PgStoreError::IdempotencyRevisionMismatch(key.into())),
    };
    let raw = write(tx, ctx, &cmd.command_key, &cmd.payload, key, now).await?;
    let id = complete_cmd_receipt_cas_pg19(tx.conn(), org, key, &lease, 200, &raw).await?;
    Ok(aifina_ports::CommandReceipt {
        cmd_receipt_id: aifina_core::CommandReceiptId::parse(&id)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        idempotency_replayed: false,
        status_code: 200,
        data: serde_json::from_str(&raw).map_err(|e| PgStoreError::Backend(e.to_string()))?,
    })
}
pub(crate) async fn read(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
) -> Result<aifina_ports::QueryPage, PgStoreError> {
    let mut db = Transaction(tx.conn());
    let now = jiff::Timestamp::now().as_millisecond();
    scenario::sibling::query(&mut db, ctx, key, raw, true, now)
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
        operational_unit_id: None,
        scope_attrs: Default::default(),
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
