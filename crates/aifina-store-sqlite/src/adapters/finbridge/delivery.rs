//! Verified collection ingestion and committed-prefix reads shared by native and server delivery.
use super::{Result, invalid, retained::Input, service::*};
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
pub struct AwaitingStorage(tokio::sync::Mutex<Option<(String, Input)>>);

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
        let selection: Input = if data.is_null() {
            let pending = self.awaiting_storage.0.lock().await.clone();
            let Some((owner, input)) = pending else {
                return Ok(None);
            };
            if owner != grant(ctx)? {
                return Err(denied());
            }
            input
        } else {
            serde_json::from_value(data["collection"].clone()).map_err(invalid)?
        };
        let through = if let Some(index) = data.get("index") {
            let owner = grant(ctx)?;
            self.awaiting_storage
                .0
                .lock()
                .await
                .take_if(|(g, c)| *g == owner && c == &selection);
            let index = serde_json::from_value(index.clone()).map_err(invalid)?;
            self.apply_from(bus, ctx, &selection, index).await?
        } else {
            self.ingest(bus, ctx, &selection).await?
        };
        let descriptor = match selection {
            Input::Collection(c) => c,
            Input::Historical(SignedDelivery::Page {
                after,
                body,
                signature,
                ..
            }) => SignedCollection::historical_page(after, body, signature).map_err(invalid)?,
            _ => return Err(invalid("unexpected completed legacy refusal")),
        };
        Ok(Some((descriptor, through)))
    }

    /// Retain the complete authenticated selection before dispatching its first member.
    pub async fn ingest_collection(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        collection: &SignedCollection,
    ) -> Result<i64> {
        self.ingest(bus, ctx, &Input::Collection(collection.clone()))
            .await
    }

    async fn ingest(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        collection: &Input,
    ) -> Result<i64> {
        self.authorize_delivery(ctx)?;
        let members = collection.members(self)?;
        let owner = grant(ctx)?;
        let mut pending = self.awaiting_storage.0.lock().await;
        if let Some((g, c)) = pending.as_ref()
            && (g != &owner || c != collection)
        {
            return Err(invalid("retry the selection awaiting storage").with_status(409));
        }
        if members.is_empty() {
            if let Input::Collection(c) = collection {
                return Ok(c.after);
            }
            return Err(invalid("empty historical proof"));
        }
        *pending = Some((owner.clone(), collection.clone()));
        let mut request = ctx.clone();
        request.correlation_id = CommandReceiptId::generate();
        let digest = aifina_core::jcs_sha256_hex(collection).map_err(invalid)?;
        let payload = json!({"selection":digest,"grant":owner,"attempt":request.correlation_id});
        let retain = self.send(bus, &request, RETAIN, payload);
        let retained = SELECTION.scope(collection.clone(), retain).await;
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
        collection: &Input,
        index: usize,
    ) -> Result<i64> {
        self.authorize_delivery(ctx)?;
        let members = collection.members(self)?;
        let through = members
            .last()
            .ok_or_else(|| invalid("empty retained selection"))?
            .cursor;
        if index > members.len() {
            return Err(invalid("invalid retained index"));
        }
        let digest = aifina_core::jcs_sha256_hex(collection).map_err(invalid)?;
        let owner = grant(ctx)?;
        for (index, member) in members.iter().enumerate().skip(index) {
            let mut command_ctx = ctx.clone();
            command_ctx.correlation_id = CommandReceiptId::generate();
            if let Ok(delivery) = &member.delivery {
                authorize_member(ctx, delivery)?;
            }
            let payload = json!({"selection":&digest,"index":index,"grant":&owner});
            let receipt = SELECTION
                .scope(
                    collection.clone(),
                    self.send(bus, &command_ctx, INGEST, payload),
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
