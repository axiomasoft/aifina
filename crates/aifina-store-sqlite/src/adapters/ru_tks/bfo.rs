//! Annual statement mutations inside the already admitted writer.
use crate::adapters::{periods::locks, tax::transaction::Transaction};
use crate::engines::bfo;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use futures_util::FutureExt;
pub(crate) fn command(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    if key == bfo::GENERATE {
        return bfo::persist(&mut Transaction(conn), ctx, raw, now)
            .now_or_never()
            .ok_or_else(|| {
                aifina_tax::adapters::storage::failure("SQLite statement write yielded")
            })?;
    }
    let (id, commands) = bfo::seal_commands(&mut Transaction(conn), ctx, raw)
        .now_or_never()
        .ok_or_else(|| {
            aifina_tax::adapters::storage::failure("SQLite statement write yielded")
        })??;
    for command in commands {
        locks::apply(conn, ctx, "ledger.period.seal_bfo", &command, now)?;
    }
    canonicalize_jcs_string(&serde_json::json!({"aggregateId":id,"status":"BFO_APPROVED_SEALED"}))
        .map_err(aifina_tax::adapters::storage::failure)
}

#[cfg(test)]
mod tests {
    #[test]
    fn bfo_sqlite_blocks_scoped_source_before_read() {
        use aifina_core::*;
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            actor_id: ActorId::generate(),
            session_id: SessionId::generate(),
            active_role_id: "standalone_owner".into(),
            actor_kind: ActorKind::Human,
            policy_epoch: 1,
            staff_epoch: 1,
            read_sensitive: true,
            visible_direction_ids: "dir_01J00000000000000000000001".into(),
            correlation_id: CommandReceiptId::generate(),
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let conn = rusqlite::Connection::open_in_memory().expect("SQLite");
        let err =
            crate::adapters::tax::query(&conn, &ctx, super::bfo::VIEW, &serde_json::json!({}), 0)
                .expect_err("scope refusal");
        assert_eq!(err.status, 403);
        assert_eq!(err.detail, "ERR_SCOPE_PARTIAL_RESTRICTED");
    }
}
