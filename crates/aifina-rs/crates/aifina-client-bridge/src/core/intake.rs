use super::SqliteLocalCommandBus;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_migration::ingest::staging::{self, Prepared};
use aifina_pack_ru_connector::ocr;
use serde_json::Value;

pub(super) fn open_keyring(
    seal_dir: &std::path::Path,
    db_dir: &std::path::Path,
) -> Result<
    aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring,
    super::ProblemDetailsDto,
> {
    use aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring;
    FileExternalRetentionKeyring::open_outside_db_dir(
        seal_dir.join("pii-retention-keyring.json"),
        db_dir,
    )
    .map_err(|error| {
        super::problem_from_core(ProblemDetails::from_code(
            "aifina.storage.keyring_error",
            error.to_string(),
        ))
    })
}

impl SqliteLocalCommandBus {
    pub(super) async fn prepare_intake(
        &self,
        ctx: &TenantCtx,
        key: &str,
        payload: &str,
        prepared: Option<Value>,
    ) -> Result<(Option<Value>, Option<Prepared>), ProblemDetails> {
        match key {
            staging::INGEST => {
                staging::authorize(ctx, true)?;
                let data = aifina_parser_sandbox::migration_ingest::prepare(
                    self.cas.as_ref(),
                    ctx,
                    payload,
                )
                .await?;
                Ok((prepared, Some(data)))
            }
            ocr::INTAKE => {
                let facts =
                    ocr::prepare(self.cas.as_ref(), &ocr::receipt_root()?, ctx, payload).await?;
                let data = serde_json::to_value(facts).map_err(|e| {
                    ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string())
                })?;
                Ok((Some(data), None))
            }
            _ => Ok((prepared, None)),
        }
    }
}

pub(super) fn built_in_screen(id: &str) -> Option<&'static str> {
    match id {
        "migration.wizard" => Some(aifina_migration::opening::WIZARD),
        "ledger.manual_memo" => Some(aifina_studio::adapters::ACCOUNT_CARD_SCHEMA),
        _ => None,
    }
}
impl SqliteLocalCommandBus {
    pub(super) fn write_intake(
        &self,
        tx: &aifina_store_sqlite::standalone_db_opener::LocalImmediateTx,
        ctx: &TenantCtx,
        key: &str,
        raw: &str,
        data: Option<&Prepared>,
        now: i64,
    ) -> Result<Option<String>, ProblemDetails> {
        if key == aifina_store_sqlite::adapters::agent_events::RECORD {
            return aifina_store_sqlite::adapters::agent_events::append(tx, ctx, now).map(Some);
        }
        if let Some(d) = data {
            return aifina_store_sqlite::adapters::migration_ingest::write(
                tx,
                ctx,
                d,
                &self.migration_keyring,
                now,
            )
            .map(Some);
        }
        if aifina_migration::opening::command(key) {
            return aifina_store_sqlite::adapters::onec_import::write(
                tx,
                &self.migration_keyring,
                self.cas.as_ref(),
                ctx,
                key,
                raw,
                now,
            )
            .map(Some);
        }
        Ok(None)
    }
}

pub(super) fn authorize_command(ctx: &TenantCtx, key: &str) -> Result<(), ProblemDetails> {
    use aifina_store_sqlite::adapters::agent_events;
    if key == agent_events::RECORD {
        agent_events::Evidence::current(|_| ())?;
    }
    if aifina_migration::opening::command(key) {
        aifina_migration::opening::admit(ctx, key, true)?;
    }
    aifina_pack_ru_connector::assets_repo::check_register_scope(ctx, key)
}
