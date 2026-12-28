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
mod posting_hooks;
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
    pub(super) conn: &'a mut sqlx::PgConnection,
    pub(super) ctx: &'a TenantCtx,
    pub(super) now: i64,
    pub(super) sandbox: bool,
}
pub(super) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
}
pub(super) use aifina_ledger::adapters::storage_errors::metadata as db;

/// Generic host-registered extension dispatcher decoupled from concrete solution crates.
pub trait PgMetadataExtensionHook: Send + Sync {
    /// Returns the required ability if this hook owns `key`.
    fn command_ability(&self, key: &str) -> Option<&'static str>;
    /// Dispatches `key` inside the admitted PostgreSQL transaction.
    fn dispatch<'a>(
        &'a self,
        conn: &'a mut sqlx::PgConnection,
        ctx: &'a TenantCtx,
        key: &'a str,
        value: &'a Value,
        now: i64,
        sandbox: bool,
    ) -> aifina_ports::BoxFuture<'a, Result<(), ProblemDetails>>;
}

fn extension_hooks() -> &'static std::sync::RwLock<Vec<std::sync::Arc<dyn PgMetadataExtensionHook>>>
{
    static HOOKS: std::sync::OnceLock<
        std::sync::RwLock<Vec<std::sync::Arc<dyn PgMetadataExtensionHook>>>,
    > = std::sync::OnceLock::new();
    HOOKS.get_or_init(|| std::sync::RwLock::new(Vec::new()))
}

/// Registers a [`PgMetadataExtensionHook`] for dynamic metadata command routing.
pub fn register_metadata_extension_hook(hook: std::sync::Arc<dyn PgMetadataExtensionHook>) {
    if let Ok(mut guard) = extension_hooks().write() {
        guard.push(hook);
    }
}

fn find_extension_hook(
    key: &str,
) -> Option<(std::sync::Arc<dyn PgMetadataExtensionHook>, &'static str)> {
    let guard = extension_hooks().read().ok()?;
    for hook in guard.iter() {
        if let Some(ability) = hook.command_ability(key) {
            return Some((std::sync::Arc::clone(hook), ability));
        }
    }
    None
}

/// Execute metadata inside an admitted receipt transaction.
pub async fn dispatch(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    v: &Value,
    idempotency: &str,
    now: i64,
    sandbox: bool,
) -> Result<(), ProblemDetails> {
    if let Some((hook, ability)) = find_extension_hook(key) {
        if sandbox {
            return Err(aifina_docs::adapters::hitl::denied());
        }
        aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)?;
        return hook.dispatch(conn, ctx, key, v, now, sandbox).await;
    }
    if aifina_ledger::adapters::periods::lock_ability(key).is_some() {
        return crate::adapters::periods::locks::apply(
            conn,
            ctx,
            key,
            &aifina_core::canonicalize_jcs_string(v).map_err(invalid)?,
            now,
        )
        .await;
    }
    let mut repo = Repository {
        conn,
        ctx,
        now,
        sandbox,
    };
    let payload_json = aifina_core::canonicalize_jcs_string(v).map_err(invalid)?;
    let ns = aifina_docs::adapters::studio_revision::namespaces(
        &mut crate::adapters::tax::transaction::Transaction(repo.conn),
        ctx,
        sandbox,
        key,
        &payload_json,
    )
    .await?;
    let allowed: Vec<_> = ns.iter().map(String::as_str).collect();
    let node = "MAIN".to_string();
    let config = DocumentConfig::new(9000, &node)?;
    if aifina_ledger::adapters::dispatch(&mut repo, &config, key, &payload_json, idempotency)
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
        || aifina_org::adapters::dispatch(&mut repo, ctx, key, &payload_json, now).await?
    {
        return Ok(());
    }
    repo.register_command(key, v).await?;
    Ok(())
}

/// Capability required by a registered metadata command.
pub fn command_ability(key: &str, sandbox: bool) -> Option<&'static str> {
    match key {
        "org.article.create" => Some("org.article.manage"),
        "register.period.open" | "accum.checkpoint" => Some("ledger.period.soft_close"),
        "org.identity.register"
        | "org.identity.alias"
        | "org.direction.create"
        | "org.direction.archive" => Some("org.direction.manage"),
        "party.contract.create"
        | "party.identifier.register"
        | "party.create"
        | "party.archive"
        | "party.version.supersede" => Some("org.party.upsert"),
        "studio.schema.preview"
        | "studio.schema.publish"
        | "studio.schema.rollback"
        | "studio.record.create"
        | "studio.link.create" => Some(if sandbox {
            "studio.package.edit_sandbox"
        } else {
            "studio.package.publish_prod"
        }),
        "info.version.supersede" | "calc.accrual.record" => Some("ledger.entry.post"),
        _ => find_extension_hook(key)
            .map(|(_, a)| a)
            .or_else(|| crate::adapters::coa::command_ability(key))
            .or_else(|| aifina_ledger::adapters::ability(key))
            .or_else(|| aifina_ledger::adapters::month_close::ability(key))
            .or_else(|| crate::adapters::payroll::command_ability(key))
            .or_else(|| crate::adapters::tax::command_ability(key))
            .or_else(|| crate::adapters::ru_vat::command_ability(key))
            .or_else(|| crate::adapters::ru_regimes::command_ability(key)),
    }
}
pub mod studio_index;
pub mod studio_promote;
pub(crate) mod studio_revision;
