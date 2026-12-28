//! Annual statement mutations inside the already admitted writer.
use crate::adapters::{periods::locks, tax::transaction::Transaction};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_store_sqlite::engines::bfo;
pub(crate) async fn command(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    if crate::current_pg_sandbox_mode() {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "annual statements require a live organization",
        )
        .with_status(403));
    }
    if key == bfo::GENERATE {
        return bfo::persist(&mut Transaction(conn), ctx, raw, now).await;
    }
    let (id, commands) = bfo::seal_commands(&mut Transaction(conn), ctx, raw).await?;
    for command in commands {
        locks::apply(conn, ctx, "ledger.period.seal_bfo", &command, now).await?;
    }
    canonicalize_jcs_string(&serde_json::json!({"aggregateId":id,"status":"BFO_APPROVED_SEALED"}))
        .map_err(aifina_tax::adapters::storage::failure)
}

#[cfg(test)]
mod tests {
    #[test]
    fn bfo_pg_registers_scoped_operations() {
        use crate::adapters::tax::{command_ability, query_ability};
        use aifina_store_sqlite::engines::bfo;
        assert_eq!(command_ability(bfo::GENERATE), Some("tax.calculation.run"));
        assert_eq!(command_ability(bfo::SEAL), Some("ledger.period.hard_seal"));
        assert_eq!(query_ability(bfo::VIEW), Some("tax.calculation.run"));
    }
}
