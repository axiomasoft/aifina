//! Verified collection ingestion and committed-prefix reads shared by native and server delivery.
use super::{Result, invalid, service::*};
use aifina_bridges::finbridge::cursor_wire;
use aifina_core::{CommandReceiptId, TenantCtx};
use aifina_ports::{CommandBus, SemanticQuery};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AckEvidence {
    #[serde(with = "cursor_wire")]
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

/// Pins the exact authenticated input in the running service until the store accepts it.
#[derive(Default)]
pub struct AwaitingStorage(tokio::sync::Mutex<Option<(String, SignedCollection)>>);

impl AwaitingStorage {
    pub(super) async fn check(&self) -> Result<()> {
        if self.0.lock().await.is_some() {
            return Err(invalid("authenticated collection awaiting storage").with_status(503));
        }
        Ok(())
    }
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

    /// Resume durable evidence or retry an authenticated selection held under backpressure.
    pub async fn resume(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        query: &dyn SemanticQuery,
        ctx: &TenantCtx,
    ) -> Result<Option<(SignedCollection, i64)>> {
        self.authorize_delivery(ctx)?;
        let data = self
            .inspect(query, ctx, json!({"retained":true}))
            .await?
            .data;
        if !data.is_null() {
            let collection = serde_json::from_value(data["collection"].clone()).map_err(invalid)?;
            let through = if let Some(index) = data.get("index") {
                // A failed/lost command reply can follow a successful durable retain.
                // The scoped row is authoritative once it is visible to this grant.
                {
                    let mut awaiting = self.awaiting_storage.0.lock().await;
                    if awaiting.as_ref().is_some_and(|(_, c)| c == &collection) {
                        awaiting.take();
                    }
                }
                self.apply_from(
                    bus,
                    ctx,
                    &collection,
                    serde_json::from_value(index.clone()).map_err(invalid)?,
                )
                .await?
            } else {
                self.ingest_collection(bus, ctx, &collection).await?
            };
            return Ok(Some((collection, through)));
        }
        let pending = self.awaiting_storage.0.lock().await.clone();
        if let Some((owner, collection)) = pending {
            if owner != grant(ctx)? {
                return Err(denied());
            }
            let through = self.ingest_collection(bus, ctx, &collection).await?;
            return Ok(Some((collection, through)));
        }
        Ok(None)
    }

    /// Retain the complete authenticated selection before dispatching its first member.
    pub async fn ingest_collection(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        collection: &SignedCollection,
    ) -> Result<i64> {
        self.authorize_delivery(ctx)?;
        let members = super::retained::inspect(self, collection)?;
        let owner = grant(ctx)?;
        let mut pending = self.awaiting_storage.0.lock().await;
        if let Some((g, c)) = pending.as_ref()
            && (g != &owner || c != collection)
        {
            return Err(invalid("retry the selection awaiting storage").with_status(409));
        }
        if members.is_empty() {
            return Ok(collection.after);
        }
        *pending = Some((owner.clone(), collection.clone()));
        let mut request = ctx.clone();
        request.correlation_id = CommandReceiptId::generate();
        let digest = aifina_core::jcs_sha256_hex(collection).map_err(invalid)?;
        let payload = json!({"selection":digest,"grant":owner,"attempt":request.correlation_id});
        let retained = SELECTION
            .scope(
                collection.clone(),
                self.send(bus, &request, RETAIN, payload),
            )
            .await;
        if retained.is_ok()
            || retained
                .as_ref()
                .is_err_and(|e| e.status == 403 || e.code == "aifina.finbridge.retained_conflict")
        {
            *pending = None;
        }
        drop(pending);
        let index = serde_json::from_value(retained?.data["index"].clone()).map_err(invalid)?;
        self.apply_from(bus, ctx, collection, index).await
    }

    async fn apply_from(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        collection: &SignedCollection,
        index: usize,
    ) -> Result<i64> {
        self.authorize_delivery(ctx)?;
        let members = super::retained::inspect(self, collection)?;
        let through = members.last().map_or(collection.after, |m| m.cursor);
        if index > members.len() {
            return Err(invalid("invalid retained index"));
        }
        for index in index..members.len() {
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
                Some("POSTED" | "QUARANTINED" | "DUPLICATE") => (),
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
            json!({"cursor":cursor.to_string(),"body":body,"signature":signature}),
        )
        .await?;
        Ok(())
    }
}
