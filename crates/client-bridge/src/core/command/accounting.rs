use super::LocalCommand;
use aifina_core::{JournalEntryId, ProblemDetails};
use serde::Deserialize;
use serde_json::Value;
use aifina_store_sqlite::engines::bfo;
use aifina_store_sqlite::{
    adapters::{archive, journal, month_close, periods, ru_regimes, ru_vat, settlement, tax},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    rusqlite::Connection,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Posted {
    #[serde(alias = "stornoEntryId")]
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
        if self.cmd.command_key == "ledger.month_close.run"
            && dispatch_payload.get("schemaVersion").is_some()
        {
            return self
                .dispatch_confirmed_v2(conn, dispatch_payload, license_epoch)
                .map(|(id, result)| Some((id, Some(result))));
        }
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

    fn dispatch_confirmed_v2(
        &self,
        conn: &Connection,
        payload: &Value,
        license_epoch: Option<i64>,
    ) -> Result<(String, String), ProblemDetails> {
        use aifina_ledger::adapters::month_close::MonthCloseQuery;
        use aifina_ledger::application::month_close_admission::CloseIntakeGate;
        use aifina_ledger::domain::month_close::consent::{
            CloseConfirmationV2, reject_incompatible_write_version,
        };
        use aifina_ledger::domain::month_close::period_end_date;
        use aifina_ledger::domain::month_close::precheck::PrecheckReport;
        use aifina_ledger::domain::month_close::readiness::{
            MandatorySourcePorts, ReadinessAggregationInput, ReadinessPermissions,
        };
        use aifina_store_sqlite::rusqlite::{OptionalExtension, params};

        let schema_ver = payload
            .get("schemaVersion")
            .and_then(Value::as_str)
            .unwrap_or("");
        reject_incompatible_write_version(schema_ver)?;

        let confirmation: CloseConfirmationV2 =
            serde_json::from_value(payload.clone()).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("invalid v2 close confirmation: {e}"),
                )
                .with_status(422)
            })?;
        if confirmation.intent_key.is_empty() || confirmation.intent_key != self.cmd.idempotency_key
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.intent_key_mismatch",
                "v2 confirmation intentKey must match Idempotency-Key",
            )
            .with_status(422));
        }

        let persona = self
            .ctx
            .active_role_id
            .strip_prefix("builtin.")
            .unwrap_or(self.ctx.active_role_id.as_str());
        let full_scope = self.ctx.visible_direction_ids == "*" && self.ctx.read_sensitive;
        let can_close = full_scope
            && matches!(
                persona,
                "standalone_owner" | "owner" | "cfo" | "chief_accountant"
            );
        let permissions = ReadinessPermissions {
            can_view: full_scope,
            can_acknowledge_warning: can_close,
            can_run_close: can_close,
        };

        let org = self.ctx.org_id.as_str();
        let expected_period_epoch: i64 = conn
            .query_row(
                "SELECT lock_epoch FROM fin_period_lock \
                 WHERE org_id = ?1 AND book_code = ?2 AND period_id = ?3",
                params![
                    org,
                    confirmation.book_code.as_str(),
                    &confirmation.posting_period
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| {
                ProblemDetails::from_code("aifina.ledger.storage_error", e.to_string())
                    .with_status(500)
            })?
            .unwrap_or(1);

        let load_setting = |key: &str| -> Result<Option<String>, ProblemDetails> {
            conn.query_row(
                "SELECT value FROM org_setting WHERE org_id = ?1 AND key = ?2",
                params![org, key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| {
                ProblemDetails::from_code("aifina.ledger.storage_error", e.to_string())
                    .with_status(500)
            })
        };
        let current_policy_version = load_setting("ledger.month_close.policy_version")?
            .unwrap_or_else(|| confirmation.expected_policy_version.clone());
        let snapshot_version =
            load_setting("ledger.month_close.snapshot_version")?.unwrap_or_else(|| "S1".to_owned());

        let preflight_json = month_close::query(
            conn,
            self.ctx,
            MonthCloseQuery::Preflight {
                book_code: confirmation.book_code,
                posting_period: confirmation.posting_period.clone(),
            },
        )?;
        let ledger_precheck: PrecheckReport =
            serde_json::from_value(preflight_json).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.ledger.storage_error",
                    format!("invalid preflight report: {e}"),
                )
                .with_status(500)
            })?;
        let as_of_date = period_end_date(&confirmation.posting_period)?.to_string();
        let warning_acks = confirmation.warning_acknowledgements.clone();
        let book_code = confirmation.book_code;
        let posting_period = confirmation.posting_period.clone();

        let res = month_close::execute_confirmed_month_close_sqlite(
            conn,
            self.ctx,
            month_close::SqliteConfirmedCloseRequest {
                intake_gate: CloseIntakeGate::Open,
                confirmation,
                current_policy_version: &current_policy_version,
                permissions,
                expected_period_epoch,
                confirmed_import_boundary: None,
                readiness_input: ReadinessAggregationInput {
                    org_id: org,
                    book_code,
                    posting_period: &posting_period,
                    policy_version: &current_policy_version,
                    snapshot_version: &snapshot_version,
                    as_of_date: &as_of_date,
                    ledger_precheck,
                    include_copilot_translation: false,
                    copilot_findings: Vec::new(),
                    copilot_source_error: None,
                    legacy_unversioned_findings: Vec::new(),
                    sources: MandatorySourcePorts {
                        required_external_providers: &[],
                        max_pages: 4,
                        evaluated_at_ms: self.now_ms,
                        max_receipt_age_secs: 3600,
                        ..Default::default()
                    },
                    acknowledgements: warning_acks,
                    extra_exceptions: Vec::new(),
                    permissions,
                },
                budget_binding: None,
                license_admission_epoch: license_epoch,
                permission_epoch: i64::try_from(self.ctx.policy_epoch).unwrap_or(1).max(1),
                now_ms: self.now_ms,
            },
        )
        .map_err(|e| e.problem)?;

        let result_jcs = res.outcome.receipt().to_jcs()?;
        let id = res.outcome.receipt().close_run_id.to_string();
        Ok((id, result_jcs))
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
