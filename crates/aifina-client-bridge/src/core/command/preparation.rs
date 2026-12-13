use super::{LocalCommand, SqliteLocalCommandBus, write_problem};
use aifina_core::ProblemDetails;
use aifina_migration::ingest::staging;
use aifina_store_sqlite::engines::{art54_1_ru_registries::dossier, bfo};
use aifina_store_sqlite::{
    adapters::{hitl, legal_evidence, metadata::pre_enrich},
    standalone_db_opener::LocalImmediateTx,
};
use serde_json::Value;

pub(super) struct PreparedInputs {
    diligence: Option<dossier::Completed>,
    pub(super) payload: Option<Value>,
    migration: Option<staging::Prepared>,
    pub(super) bfo: Option<bfo::Prepared>,
    confirmation: Option<String>,
}

impl LocalCommand<'_> {
    /// Finish all external preparation before reserving the command's SQLite writer.
    pub(super) async fn prepare(
        &self,
        bus: &SqliteLocalCommandBus,
        payload_jcs: &str,
        host_secret: Option<&[u8; 32]>,
    ) -> Result<PreparedInputs, ProblemDetails> {
        use aifina_api::copilots::legal_registry as service;
        let Self {
            ctx,
            cmd,
            payload,
            now_ms,
        } = *self;
        pre_enrich::prepare(ctx, true, &cmd.command_key, &cmd.idempotency_key, payload).await?;
        use aifina_store_sqlite::rusqlite::{OptionalExtension, params};
        use service::seal;
        let diligence = if cmd.command_key == legal_evidence::REFRESH {
            let request = aifina_ports::CommandEnvelope {
                command_key: cmd.command_key.clone(),
                idempotency_key: cmd.idempotency_key.clone(),
                payload: payload.clone(),
            };
            seal::prepare(
                &crate::adapters::NativeSemanticQuery(bus.host.clone()),
                bus.cas.as_ref(),
                ctx,
                &request,
                || {
                    service::configured(crate::adapters::current_local_egress())?
                        .ok_or_else(service::unavailable)
                },
                now_ms,
                |id, record| async move {
                    let mut tx = bus
                        .host
                        .begin_immediate_write()
                        .await
                        .map_err(write_problem)?;
                    aifina_ports::DualDbSqlTx::verify_org(&mut tx, ctx).await?;
                    let db = tx.conn().map_err(write_problem)?;
                    let org = ctx.org_id.as_str();
                    let pin = record.is_some();
                    if let Some((check, row)) = record {
                        let kind = aifina_core::canonicalize_jcs_string(&ctx.actor_kind)
                            .map_err(write_problem)?;
                        db.execute(
                            seal::PIN,
                            params![
                                org,
                                id,
                                now_ms,
                                kind.trim_matches('"'),
                                ctx.actor_id.as_str(),
                                check,
                                row,
                                ctx.correlation_id.as_str()
                            ],
                        )
                        .map_err(write_problem)?;
                    }
                    let row = db
                        .query_row(seal::LOAD, params![org, id], |r| r.get(0))
                        .optional()
                        .map_err(write_problem)?;
                    if pin {
                        bus.commit_with_seal(tx)?;
                    } else {
                        tx.commit().map_err(write_problem)?;
                    }
                    Ok(row)
                },
            )
            .await?
        } else {
            None
        };
        let payroll = crate::adapters::pre_tx_prepare_payroll(
            &bus.host,
            bus.entitlement_store.as_deref(),
            host_secret,
            ctx,
            &cmd.command_key,
            &cmd.idempotency_key,
            payload,
            payload_jcs,
            now_ms,
        )
        .await?;
        let (payload, migration) = bus
            .prepare_intake(ctx, &cmd.command_key, payload_jcs, payroll)
            .await?;
        let bfo = bus.prepare_bfo(ctx, &cmd.command_key, payload_jcs).await?;
        let confirmation = crate::core::intake::claim_confirmation(bus, ctx, cmd).await?;
        Ok(PreparedInputs {
            diligence,
            payload,
            migration,
            bfo,
            confirmation,
        })
    }
}

impl PreparedInputs {
    pub(super) fn apply_intake(
        &self,
        command: &LocalCommand<'_>,
        bus: &SqliteLocalCommandBus,
        tx: &LocalImmediateTx,
        payload_jcs: &str,
    ) -> Result<Option<String>, ProblemDetails> {
        let LocalCommand {
            ctx,
            cmd,
            payload,
            now_ms,
        } = *command;
        if legal_evidence::command_ability(&cmd.command_key).is_some() {
            return legal_evidence::sqlite(
                tx,
                ctx,
                &cmd.command_key,
                payload,
                &cmd.idempotency_key,
                self.diligence.as_ref(),
            )
            .map(Some);
        }
        let result =
            bus.write_intake(tx, ctx, cmd, payload_jcs, self.migration.as_ref(), now_ms)?;
        if let (Some(token), Some(result)) = (self.confirmation.as_ref(), result.as_ref()) {
            hitl::lease::finish(
                tx.conn().map_err(write_problem)?,
                ctx,
                &cmd.idempotency_key,
                token,
                result,
                jiff::Timestamp::now().as_millisecond(),
            )?;
        }
        Ok(result)
    }
}
