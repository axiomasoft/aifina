use super::LocalCommand;
use aifina_core::{JournalEntryId, ProblemDetails};
use aifina_store_sqlite::engines::bfo;
use aifina_store_sqlite::{
    adapters::{archive, journal, month_close, periods, ru_regimes, ru_vat, settlement, tax},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    rusqlite::Connection,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Posted {
    entry_id: JournalEntryId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settled {
    #[serde(default)]
    entry_id: Option<JournalEntryId>,
}

fn invalid_ledger_receipt(error: serde_json::Error) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.invalid_receipt", error.to_string())
}

impl LocalCommand<'_> {
    pub(super) fn ledger_aggregate(
        &self,
        conn: &Connection,
    ) -> Result<Option<String>, ProblemDetails> {
        let Self {
            ctx,
            cmd,
            payload,
            now_ms,
        } = *self;
        let key = &cmd.command_key;
        let idem = &cmd.idempotency_key;
        if let Some(result) = journal::dispatch(conn, ctx, key, payload, idem, now_ms)? {
            let posted: Posted = serde_json::from_str(&result).map_err(invalid_ledger_receipt)?;
            return Ok(Some(posted.entry_id.to_string()));
        }
        if let Some(result) = settlement::dispatch(conn, ctx, key, payload, idem, now_ms)? {
            let settled: Settled = serde_json::from_str(&result).map_err(invalid_ledger_receipt)?;
            return Ok(Some(
                settled
                    .entry_id
                    .map_or_else(|| ctx.org_id.to_string(), |id| id.to_string()),
            ));
        }
        periods::dispatch(conn, ctx, key, payload, idem, now_ms)?
            .map(|result| {
                self.ledger_result_id(
                    &result,
                    &["entryId", "consentId", "cancellationId", "linkId", "lotId"],
                )
            })
            .transpose()
    }

    pub(super) fn tax_receipt(
        &self,
        conn: &Connection,
        cas: &LocalVaultCasAdapter,
        dispatch_payload: &Value,
        artifacts: Option<bfo::Prepared>,
    ) -> Result<Option<(String, String)>, ProblemDetails> {
        let Self {
            ctx,
            cmd,
            payload,
            now_ms,
        } = *self;
        let key = cmd.command_key.as_str();
        let idem = &cmd.idempotency_key;
        if tax::command_ability(key).is_some() {
            let body = if key == aifina_store_sqlite::engines::ocr::INTAKE {
                dispatch_payload
            } else {
                payload
            };
            let result = bfo::with_local_artifacts(artifacts, || {
                tax::command(conn, ctx, key, body, idem, now_ms)
            })?;
            let id = crate::core::bfo::aggregate_id(&result)?;
            if key == aifina_store_sqlite::engines::archive::SEAL {
                archive::retain_files(conn, cas, &ctx.org_id, &id)?;
            }
            return Ok(Some((id, result)));
        }
        for handler in [ru_vat::command, ru_regimes::command] {
            if let Some(result) = handler(conn, ctx, key, payload, idem, now_ms)? {
                let value: Value = serde_json::from_str(&result).map_err(|e| {
                    ProblemDetails::from_code("aifina.tax.invalid_receipt", e.to_string())
                })?;
                let id = value["aggregateId"].as_str().unwrap_or(ctx.org_id.as_str());
                return Ok(Some((id.to_owned(), result)));
            }
        }
        Ok(None)
    }

    pub(super) fn close_or_payroll_result(
        &self,
        conn: &Connection,
        dispatch_payload: &Value,
        host_secret: Option<&[u8; 32]>,
        license_epoch: Option<i64>,
    ) -> Result<Option<(String, Option<String>)>, ProblemDetails> {
        let keep_result = self.cmd.command_key == "ledger.month_close.run";
        month_close::dispatch_or_payroll(
            host_secret
                .map(crate::adapters::build_payroll_handler)
                .as_deref(),
            conn,
            self.ctx,
            &self.cmd.command_key,
            dispatch_payload,
            &self.cmd.idempotency_key,
            self.now_ms,
            license_epoch,
        )?
        .map(|result| {
            let id = self.ledger_result_id(
                &result,
                &[
                    "closeRunId",
                    "registerRowId",
                    "confirmationId",
                    "employmentId",
                    "staffingSlotId",
                    "efs1OutboxId",
                    "importKey",
                ],
            )?;
            Ok((id, keep_result.then_some(result)))
        })
        .transpose()
    }

    fn ledger_result_id(&self, result: &str, fields: &[&str]) -> Result<String, ProblemDetails> {
        let parsed: Value = serde_json::from_str(result).map_err(invalid_ledger_receipt)?;
        Ok(fields
            .iter()
            .find_map(|field| parsed.get(*field))
            .and_then(Value::as_str)
            .unwrap_or(self.ctx.org_id.as_str())
            .to_owned())
    }
}
