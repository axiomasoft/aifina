//! PostgreSQL 19 (`TenantTx` 8-GUC + Paired FORCE RLS) and SQLite writers for construction commands.

use super::tax::transaction::Transaction;
use crate::{PlacementRouter, TenantPrologueCtx, begin_write_tx, with_pg_custody_context};
use aifina_bridges::sibling::{deal::invalid, denied, unavailable};
use aifina_config_construction::RuConstructionPolicy;
use aifina_core::{BusinessDate, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_sqlite::{
    adapters::construction::{Admission, apply_command, local_tx},
    standalone_db_opener::SqliteLifecycleHost,
};
use aifina_tax::{domain::pack::PackData, ports::TaxStorePort};

async fn load_active_pack(
    store: &mut impl TaxStorePort,
    org_id: &str,
) -> Result<PackData, ProblemDetails> {
    let rows = store
        .rows(
            "SELECT pack_data_jcs FROM tax_pack_install WHERE org_id=$1 AND status='ACTIVE' ORDER BY installed_at_ms DESC, id DESC LIMIT 1",
            vec![org_id.into()],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| invalid("missing active installed tax pack"))?;
    serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)
}

fn policy_date(now_ms: i64) -> Result<BusinessDate, ProblemDetails> {
    let ts = jiff::Timestamp::from_millisecond(now_ms).map_err(invalid)?;
    let d = ts.to_zoned(jiff::tz::TimeZone::UTC).date();
    BusinessDate::parse(&format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()))
        .map_err(invalid)
}

/// PostgreSQL 19 construction writer routed through the 8-GUC [`TenantTx`] prologue.
pub struct Writer<'a>(
    pub &'a PlacementRouter,
    pub &'a Admission,
    pub i64,
    pub bool,
);

impl CommandBus for Writer<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if crate::current_pg_sandbox_mode() {
                return Err(denied());
            }
            let route = self
                .0
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let prologue = TenantPrologueCtx::from_tenant_ctx(
                ctx,
                route.placement_epoch,
                &ctx.visible_direction_ids,
                ctx.read_sensitive,
                false,
            )
            .map_err(|e| e.to_problem_details())?;
            let (ctx, admit, now, permit) = (ctx.clone(), self.1.clone(), self.2, self.3);
            let runtime = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                runtime.block_on(with_pg_custody_context(ctx.clone(), permit, async move {
                    let mut tx = begin_write_tx(&route.rw_pool, &prologue)
                        .await
                        .map_err(|e| e.to_problem_details())?;
                    let mut store = Transaction(tx.conn());
                    let pack = load_active_pack(&mut store, ctx.org_id.as_str()).await?;
                    let pol = RuConstructionPolicy::from_pack(&pack, policy_date(now)?)?;
                    let receipt = apply_command(&mut store, &pol, &admit, &cmd, now).await?;
                    tx.commit().await.map_err(|e| e.to_problem_details())?;
                    Ok(receipt)
                }))
            })
            .await
            .map_err(unavailable)?
        })
    }
}

/// Standalone SQLite immediate-transaction writer for construction commands.
pub struct LocalWriter<'a>(pub &'a SqliteLifecycleHost, pub &'a Admission, pub i64);

impl CommandBus for LocalWriter<'_> {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
            let (admit, now) = (self.1.clone(), self.2);
            let rt = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                let mut store = local_tx(&tx)?;
                let receipt = rt.block_on(async {
                    let pack = load_active_pack(&mut store, admit.ctx.org_id.as_str()).await?;
                    let pol = RuConstructionPolicy::from_pack(&pack, policy_date(now)?)?;
                    apply_command(&mut store, &pol, &admit, &cmd, now).await
                })?;
                drop(store);
                tx.commit().map_err(unavailable)?;
                Ok(receipt)
            })
            .await
            .map_err(unavailable)?
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::control_plane::migrations::data_plane_registers;
    use aifina_licensing::op_registry::{
        OperationLicenseClass, classify_command_operation, classify_http_operation,
    };
    use aifina_schema_gen::{DualDbDdlCompiler, construction_tables::TABLE_NAMES};

    #[test]
    fn pg_register_rls_and_slot_entitlement() -> Result<(), Box<dyn std::error::Error>> {
        let regs: Vec<_> = data_plane_registers().collect();
        for name in TABLE_NAMES {
            let spec = regs
                .iter()
                .find(|t| t.name == name)
                .ok_or_else(|| format!("missing {name} in data_plane_registers()"))?;
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            assert!(
                pg.contains(&format!(
                    "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
                )),
                "{name} missing paired FORCE RLS installer call"
            );
        }
        let expected = OperationLicenseClass::SlotScopedMutation {
            required_slot: "conf:construction",
        };
        for path in [
            "/api/v1/seams/construction/ks-packages",
            "/api/v1/seams/construction/m15-reports",
        ] {
            assert_eq!(classify_http_operation("POST", path), expected);
        }
        for cmd in [
            "construction.progress.close",
            "seams.construction.ks_package.apply",
            "seams.construction.m15_report.apply",
        ] {
            assert_eq!(classify_command_operation(cmd), expected);
        }
        Ok(())
    }
}
