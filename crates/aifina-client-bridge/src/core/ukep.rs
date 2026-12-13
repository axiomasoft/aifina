//! Native signing preflight runs before the bus reserves the SQLite writer.
use super::LocalCoreEngine;
use crate::{adapters::NativeSemanticQuery, api::CommandEnvelopeDto};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandEnvelope, CommandReceipt};
use aifina_store_sqlite::engines::ukep;
use serde_json::Value;

impl LocalCoreEngine {
    pub(super) async fn dispatch_with_signing(
        &self,
        ctx: &TenantCtx,
        env: &CommandEnvelopeDto,
        body: &Value,
        payload: Value,
    ) -> Result<CommandReceipt, ProblemDetails> {
        let cmd = CommandEnvelope {
            command_key: env.command_type.clone(),
            idempotency_key: env.idempotency_key.clone(),
            payload,
        };
        let dispatch = self.command_bus.dispatch(ctx, cmd);
        let Some(ability) = ukep::command_ability(&env.command_type) else {
            return dispatch.await;
        };
        let approve = || {
            super::tks_approval::verify_factor(ctx, env, body, ability, "AIFINA_UKEP_HUMAN_KEYS")
        };
        let factors = approve()?;
        if env.command_type == ukep::SUBMIT {
            // The hardware approval covers the exact challenge and detached bytes.
            // Never forward extra provider fields to custody or the command journal.
            let issued = body["challenge"]["issuedAtEpochSeconds"].as_i64();
            if issued.is_none_or(|t| factors.0.issued_at_epoch_seconds < t)
                || body["challenge"].as_object().is_none_or(|m| m.len() != 4)
                || body["signature"].as_object().is_none_or(|m| m.len() != 3)
            {
                return Err(aifina_store_sqlite::adapters::ru_tks::approval::forbidden());
            }
        }
        let runtime = crate::UKEP_CONNECTOR
            .try_with(std::sync::Arc::clone)
            .map_err(|_| ukep::unavailable())?;
        let verified = runtime
            .preflight(
                ctx,
                &env.command_type,
                body,
                (&NativeSemanticQuery(self.host.clone()), self.cas.as_ref()),
                Some(&factors),
                true,
            )
            .await?;
        // A provider can withdraw enrollment while remote checks are pending.
        if env.command_type == ukep::SUBMIT {
            approve()?;
        }
        let receipt = verified.run(dispatch).await?;
        match receipt.data["status"].as_str() {
            Some("IN_PENDING_CPRR_RETRY") => Err(ukep::unavailable()),
            Some("IN_HOLD_MCHD_2007") => {
                let key = format!(
                    "mchd-2007-{}",
                    body["envelopeId"].as_str().unwrap_or_default()
                );
                if let Err(e) = self.deliver_edo(ctx, &key).await {
                    tracing::warn!(org=%ctx.org_id,code=%e.code,"MChD hold receipt pending");
                }
                Ok(receipt)
            }
            _ => Ok(receipt),
        }
    }
}
