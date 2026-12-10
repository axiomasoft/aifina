//! Verified collection ingestion and committed-prefix reads shared by native and server delivery.
use super::{Result, invalid, service::*};
use aifina_bridges::finbridge::FactValidator;
use aifina_core::{CommandReceiptId, TenantCtx};
use aifina_ports::{CommandBus, SemanticQuery};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AckEvidence {
    pub(super) cursor: i64,
    body: String,
    signature: String,
}

impl AckEvidence {
    pub(super) fn decode(source: &SubscriptionSource, payload: &Value) -> Result<Self> {
        let proof: Self = serde_json::from_value(payload.clone()).map_err(invalid)?;
        source
            .verify_ack(proof.cursor, proof.body.as_bytes(), &proof.signature)
            .map_err(invalid)?;
        Ok(proof)
    }
}

/// Committed positions as observed through SemanticQuery.
#[derive(Default)]
pub struct DeliveryPrefix {
    /// Last committed collection member.
    pub processed: i64,
    /// Last position eligible for acknowledgement.
    pub pending: i64,
    /// Last locally recorded and verified remote receipt.
    pub confirmed: i64,
}

impl Service {
    /// Read only the three positions required for delivery and retry.
    pub async fn prefix(
        self: &Arc<Self>,
        query: &dyn SemanticQuery,
        ctx: &TenantCtx,
    ) -> Result<DeliveryPrefix> {
        let page = self
            .inspect(query, ctx, json!({"progressOnly":true}))
            .await?;
        if page.data.is_null() {
            return Ok(DeliveryPrefix::default());
        }
        let position = |name: &str| {
            page.data[name]
                .as_str()
                .ok_or_else(|| invalid("missing prefix"))?
                .parse::<i64>()
                .map_err(invalid)
        };
        let prefix = DeliveryPrefix {
            processed: position("processed")?,
            pending: position("pending")?,
            confirmed: position("confirmed")?,
        };
        if !(0..=prefix.pending).contains(&prefix.confirmed) || prefix.pending > prefix.processed {
            return Err(invalid("invalid stored prefix"));
        }
        Ok(prefix)
    }

    /// Verify every member before opening the first per-fact UoW. Each command retains
    /// the complete signed evidence so per-position replay survives process restart.
    pub async fn ingest_collection(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        collection: &SignedCollection,
    ) -> Result<i64> {
        self.authorize_delivery(ctx)?;
        let members = FactValidator::new()
            .map_err(invalid)?
            .admit_collection(&self.source, collection)
            .map_err(invalid)?;
        let mut through = collection.after;
        for (index, member) in members.into_iter().enumerate() {
            let mut command_ctx = ctx.clone();
            command_ctx.correlation_id = CommandReceiptId::generate();
            let receipt = self
                .dispatch(
                    bus,
                    &command_ctx,
                    INGEST,
                    json!({"kind":"collection", "collection":collection, "index":index}),
                )
                .await?;
            match receipt.data["outcome"].as_str() {
                Some("POSTED" | "QUARANTINED" | "DUPLICATE") => through = member.cursor(),
                Some(code) => return Err(invalid(code)),
                None => return Err(invalid("missing ingest outcome")),
            }
        }
        Ok(through)
    }

    /// Retain the original signed receipt and update confirmed in one scoped transaction.
    pub async fn confirm(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        cursor: i64,
        body: String,
        signature: String,
    ) -> Result<()> {
        let mut ctx = ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        self.dispatch(
            bus,
            &ctx,
            CONFIRM,
            json!({"cursor":cursor,"body":body,"signature":signature}),
        )
        .await?;
        Ok(())
    }
}
