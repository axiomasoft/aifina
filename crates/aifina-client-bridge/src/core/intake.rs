use super::SqliteLocalCommandBus;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_migration::ingest::staging::{self, Prepared};
use aifina_store_sqlite::engines::ocr;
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
                let data = aifina_parser_worker::migration_ingest::prepare(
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
        cmd: &aifina_ports::CommandEnvelope,
        raw: &str,
        data: Option<&Prepared>,
        now: i64,
    ) -> Result<Option<String>, ProblemDetails> {
        let key = cmd.command_key.as_str();
        use aifina_store_sqlite::adapters::finbridge::{self, service};
        use aifina_store_sqlite::adapters::hitl;
        if service::mutation(key) {
            return finbridge::write_local(tx, ctx, key, raw, now).map(Some);
        }
        if aifina_store_sqlite::adapters::scenario::command(key) {
            return aifina_store_sqlite::adapters::scenario::sqlite(
                tx,
                ctx,
                key,
                raw,
                &cmd.idempotency_key,
                now,
            )
            .map(Some);
        }
        if key == aifina_store_sqlite::adapters::assistant_metering::WRITE {
            return aifina_store_sqlite::adapters::assistant_metering::sqlite(
                tx,
                ctx,
                now,
                self.entitlement_store.as_deref(),
            )
            .map(Some);
        }
        if key == hitl::COMMAND {
            let action = hitl::Action::current()?;
            hitl::sqlite(
                tx.conn().map_err(super::write_problem)?,
                ctx,
                &action,
                &cmd.idempotency_key,
                jiff::Timestamp::now().as_millisecond(),
            )
            .map_err(|error| {
                // SQLite's BEFORE INSERT guard runs even on ON CONFLICT DO NOTHING.
                // Reusing a tainted or foreign session is an authorization failure.
                if error.code == "aifina.tax.storage_error"
                    && error.detail == "ERR_SESSION_IMMUTABLE"
                {
                    hitl::denied()
                } else {
                    error
                }
            })?;
            return action.receipt().map(Some);
        }
        if key == aifina_store_sqlite::adapters::agent_events::RECORD {
            let receipt = aifina_store_sqlite::adapters::agent_events::append(tx, ctx, now)?;
            // Match the hosted bus. Only the request fingerprint leaves the evidence journal.
            tx.conn().map_err(super::write_problem)?.execute(
                "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
                 VALUES(?1,?2,?3,?4,'PENDING',?5,?5)",
                (ctx.correlation_id.as_str(), ctx.org_id.as_str(), key, raw, now),
            ).map_err(super::write_problem)?;
            return Ok(Some(receipt));
        }
        if let Some(d) = data {
            return aifina_store_sqlite::adapters::migration_ingest::write(
                tx,
                ctx,
                d,
                self.migration_keyring.as_ref(),
                now,
            )
            .map(Some);
        }
        if aifina_migration::opening::command(key) {
            return aifina_store_sqlite::adapters::onec_import::write(
                tx,
                self.migration_keyring.as_ref(),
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
    aifina_store_sqlite::adapters::sibling::admit_unsigned_command(key)?;
    aifina_store_sqlite::adapters::finbridge::service::authorize(ctx, key)?;
    if let Some(ability) = aifina_store_sqlite::adapters::scenario::ability(key)
        .or_else(|| (key == "coa.profile.bootstrap").then_some("ledger.coa.manage"))
        .or_else(|| aifina_store_sqlite::adapters::legal_evidence::command_ability(key))
        .or_else(|| aifina_store_sqlite::adapters::tax::command_ability(key))
        .or_else(|| aifina_store_sqlite::adapters::ru_vat::command_ability(key))
        .or_else(|| aifina_store_sqlite::adapters::ru_regimes::command_ability(key))
    {
        aifina_store_sqlite::adapters::tax::authorize(ctx, Some(ability), true)?;
    }
    use aifina_store_sqlite::adapters::agent_events;
    if key == aifina_store_sqlite::adapters::assistant_metering::WRITE {
        aifina_store_sqlite::adapters::assistant_metering::authorize()?;
    }
    if key == agent_events::RECORD {
        agent_events::Evidence::current(|_| ())?;
    }
    if aifina_migration::opening::command(key) {
        aifina_migration::opening::admit(ctx, key, true)?;
    }
    aifina_store_sqlite::engines::check_register_scope(ctx, key)
}

pub(super) async fn claim_confirmation(
    bus: &SqliteLocalCommandBus,
    ctx: &TenantCtx,
    cmd: &aifina_ports::CommandEnvelope,
) -> Result<Option<String>, ProblemDetails> {
    use aifina_store_sqlite::adapters::hitl;
    if cmd.command_key != hitl::COMMAND {
        return Ok(None);
    }
    hitl::Action::current()?;
    let tx = bus
        .host
        .begin_immediate_write()
        .await
        .map_err(super::write_problem)?;
    let lease = hitl::lease::claim(
        tx.conn().map_err(super::write_problem)?,
        ctx,
        cmd,
        jiff::Timestamp::now().as_millisecond(),
    )?;
    tx.commit().map_err(super::write_problem)?;
    Ok(Some(lease))
}
