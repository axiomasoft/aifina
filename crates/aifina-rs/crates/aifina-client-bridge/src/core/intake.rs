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
