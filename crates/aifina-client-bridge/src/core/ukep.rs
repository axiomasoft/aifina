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
        let factors =
            super::tks_approval::verify_factor(ctx, env, body, ability, "AIFINA_UKEP_HUMAN_KEYS")?;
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
