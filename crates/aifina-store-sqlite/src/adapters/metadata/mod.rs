//! Transaction-bound Data Plane metadata adapters.
mod accruals;
mod drafts;
mod migration;
pub use migration::apply_metadata_migration;
mod balances;
mod catalogs;
mod checkpoints;
mod contracts;
mod corrections;
mod identity;
mod periods;
pub mod posting_hooks;
pub mod pre_enrich;
mod reads;
mod registers;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::application::DocumentConfig;
use aifina_parties::domain::contracts::IdentifierSchemeConfig;
pub use reads::query_metadata;
use serde_json::Value;

const PARTY_IDENTIFIER_SCHEMES: IdentifierSchemeConfig<'static> = IdentifierSchemeConfig {
    allowed_schemes: &[
        "ru.inn",
        "ru.kpp",
        "ru.ogrn",
        "ru.ogrnip",
        "ru.snils",
        "ru.okpo",
        "1c.guid",
        "edo.participant_id",
    ],
    vault_only_schemes: &["ru.snils"],
};
pub(super) struct Repository<'a> {
    pub(super) conn: &'a rusqlite::Connection,
    pub(super) ctx: &'a TenantCtx,
    pub(super) now: i64,
    pub(super) sandbox: bool,
}
pub(super) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
}
pub(super) use aifina_ledger::adapters::storage_errors::metadata as db;
/// Execute metadata inside an admitted receipt transaction.
pub fn dispatch(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    v: &Value,
    idempotency: &str,
    now: i64,
    sandbox: bool,
) -> Result<(), ProblemDetails> {
    use futures_util::FutureExt;
    crate::tenant_isolation::bind_tenant_context(conn, ctx).map_err(db)?;
    let res = async {
        let mut repo = Repository {
            conn,
            ctx,
            now,
            sandbox,
        };
        let payload_json = aifina_core::canonicalize_jcs_string(v).map_err(invalid)?;
        let ns = studio_revision::namespaces(
            &mut crate::adapters::tax::transaction::Transaction(repo.conn),
            ctx,
            sandbox,
            key,
            &payload_json,
        )
        .await?;
        let allowed: Vec<_> = ns.iter().map(String::as_str).collect();
        let node = if aifina_ledger::adapters::ability(key).is_some() {
            repo.writer_node()?
        } else {
            String::from("MAIN")
        };
        let config = DocumentConfig::new(9000, &node)?;
        let handled = if aifina_ledger::adapters::periods::lock_ability(key).is_some() {
            crate::adapters::periods::locks::apply(conn, ctx, key, &payload_json, now)?;
            true
        } else {
            false
        } || crate::adapters::coa::dispatch(conn, ctx, key, v, now)?.is_some()
            || aifina_ledger::adapters::dispatch(
                &mut repo,
                &config,
                key,
                &payload_json,
                idempotency,
            )
            .await?
            || aifina_parties::adapters::dispatch(
                &mut repo,
                ctx,
                &PARTY_IDENTIFIER_SCHEMES,
                key,
                &payload_json,
                now,
            )
            .await?
            || aifina_studio::adapters::dispatch(
                &mut repo,
                aifina_studio::application::StudioConfig {
                    allowed_entity_namespaces: &allowed,
                },
                key,
                v,
            )
            .await?
            || aifina_org::adapters::dispatch(&mut repo, ctx, key, &payload_json, now).await?;
        if !handled {
            repo.register_command(key, v).await?;
        }
        if handled
            || matches!(
                key,
                "info.version.supersede"
                    | "register.period.open"
                    | "accum.checkpoint"
                    | "calc.accrual.record"
            )
        {
            let aggregate = v
                .get("docId")
                .or_else(|| v.get("partyId"))
                .or_else(|| v.get("id"))
                .and_then(Value::as_str)
                .unwrap_or(ctx.org_id.as_str());
            repo.conn
                .execute(
                    include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
                    rusqlite::params![
                        ctx.org_id.as_str(),
                        ctx.correlation_id.as_str(),
                        now,
                        idempotency,
                        &*aifina_studio::application::overlay_sandbox::effect_topic(key, sandbox),
                        aggregate,
                        aifina_core::canonicalize_jcs_string(v).map_err(invalid)?
                    ],
                )
                .map_err(db)?;
        }
        Ok(())
    }
    .now_or_never()
    .ok_or_else(|| invalid("SQLite operation unexpectedly yielded"))?;
    let _ = crate::tenant_isolation::clear_tenant_context(conn);
    res
}
pub mod studio_index;
pub mod studio_promote;
pub mod studio_revision;
