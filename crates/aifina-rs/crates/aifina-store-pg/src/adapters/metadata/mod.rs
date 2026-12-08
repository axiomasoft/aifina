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
pub(super) fn db(e: sqlx::Error) -> ProblemDetails {
    let detail = e.to_string();
    if detail.contains("ERR_TEMPORAL_OVERLAP") || detail.contains("active_slice") {
        return ProblemDetails::from_code(
            "aifina.metadata.temporal_overlap",
            "Overlapping version",
        )
        .with_status(409);
    }
    if detail.contains("ERR_IMMUTABLE_POSTED_DOC") {
        return ProblemDetails::from_code(
            "aifina.ledger.immutable_posted_doc",
            "Posted document is immutable",
        )
        .with_status(409);
    }
    ProblemDetails::from_code("aifina.metadata.storage_error", detail)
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
    let node = "MAIN".to_string();
    let config = DocumentConfig::new(9000, &node)?;
    let payload_json = aifina_core::canonicalize_jcs_string(v).map_err(invalid)?;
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
                allowed_entity_namespaces: &["custom", "cst"],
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
        "studio.record.create" | "studio.link.create" => Some(if sandbox {
            "studio.package.edit_sandbox"
        } else {
            "studio.package.publish_prod"
        }),
        "info.version.supersede" | "calc.accrual.record" => Some("ledger.entry.post"),
        _ => crate::adapters::coa::command_ability(key)
            .or_else(|| aifina_ledger::adapters::ability(key))
            .or_else(|| aifina_ledger::adapters::month_close::ability(key))
            .or_else(|| crate::adapters::payroll::command_ability(key))
            .or_else(|| crate::adapters::tax::command_ability(key))
            .or_else(|| crate::adapters::ru_vat::command_ability(key))
            .or_else(|| crate::adapters::ru_regimes::command_ability(key)),
    }
}
