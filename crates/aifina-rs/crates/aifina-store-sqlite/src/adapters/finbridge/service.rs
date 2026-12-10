//! Internal service binding kept outside all serialized command and query payloads.
use super::{Result, StreamBinding, invalid};
use aifina_bridges::finbridge::{AdmittedDelivery, FactError, FactValidator};
pub use aifina_bridges::finbridge::{SignedCollection, SubscriptionSource, TrustedSource};
use aifina_core::{ActorId, ActorKind, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Internal service operations. No ingress is registered for these keys.
pub const INGEST: &str = "finbridge.ingest";
/// Re-evaluate the exact stored opening.
pub const REPLAY: &str = "finbridge.replay";
/// Post one due installment from the stored invoice schedule.
pub const RECOGNIZE: &str = "finbridge.recognize";
/// Scoped point-in-time effects and stream progress.
pub const LOOKUP: &str = "finbridge.effects";

/// Internal confirmation from a verified remote ACK receipt.
pub const CONFIRM: &str = "finbridge.confirm_ack";
/// Durable asynchronous wakeup hint carried by the command outbox.
pub const WAKEUP: &str = "seams.finbridge.wakeup";

/// Commands requiring the service binding on both transactional buses.
pub fn mutation(key: &str) -> bool {
    matches!(key, INGEST | REPLAY | RECOGNIZE | CONFIRM | WAKEUP)
}

/// Original signature and the precise bytes it covered. Page positions are zero-based.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SignedDelivery {
    /// Individually signed envelope.
    Single {
        /// Previous delivered prefix.
        after: i64,
        /// Original bytes, including lexical whitespace.
        body: String,
        /// Signature header.
        signature: String,
    },
    /// Member of a complete signed collection, with its requested range.
    Collection {
        /// Full signed bytes for later replay.
        collection: SignedCollection,
        /// Dispatcher-bound disclosure scope, included in the persisted command fingerprint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<String>,
        /// Position in the authenticated order.
        index: usize,
    },
    /// One member in an authenticated ordered page.
    Page {
        /// Exclusive starting position.
        after: i64,
        /// Original signed page.
        body: String,
        /// Signature over the whole page.
        signature: String,
        /// Index of the selected record.
        index: usize,
    },
}

impl SignedDelivery {
    pub(super) fn admit(&self, source: &SubscriptionSource) -> Result<AdmittedDelivery> {
        let v = FactValidator::new().map_err(invalid)?;
        match self {
            Self::Single {
                after,
                body,
                signature,
            } => v.admit_single(&source.source, *after, body.as_bytes(), signature),
            Self::Collection {
                collection, index, ..
            } => v.admit_collection(source, collection).and_then(|members| {
                members
                    .into_iter()
                    .nth(*index)
                    .ok_or_else(|| FactError::Contract("index outside signed collection".into()))
            }),
            Self::Page {
                after,
                body,
                signature,
                index,
            } => v
                .admit_page(source, *after, body.as_bytes(), signature)
                .and_then(|members| {
                    members
                        .into_iter()
                        .nth(*index)
                        .ok_or_else(|| FactError::Contract("index outside signed page".into()))
                }),
        }
        .map_err(|e| {
            let code = match e {
                FactError::Signature | FactError::Header => "aifina.finbridge.signature",
                FactError::Untrusted => "aifina.finbridge.untrusted_source",
                FactError::Digest => "aifina.finbridge.digest_mismatch",
                FactError::Identity => "aifina.finbridge.identity_mismatch",
                _ => "aifina.finbridge.invalid_contract",
            };
            ProblemDetails::from_code(code, e.to_string()).with_status(422)
        })
    }
}

/// Independently provisioned binding passed by the native/server composition root.
pub struct Service {
    /// Exact candidate rule codes per donor class, with hints specific to each dated rule.
    pub vat_rules: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// Whether bank-date cash-basis income registration is required.
    pub simplified_tax: bool,
    /// Authenticated service principal.
    pub actor: ActorId,
    /// Role provisioned for that principal.
    pub role: String,
    /// Registered local owner, subscriber, donor route and trusted keys.
    pub source: SubscriptionSource,
}

tokio::task_local! { static ACTIVE: Arc<Service>; }
tokio::task_local! { static VERIFIED_WAKEUP: Arc<Service>; }

fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "FinBridge requires its registered service principal and owner",
    )
    .with_status(403)
}

impl Service {
    fn check(&self, ctx: &TenantCtx, key: &str) -> Result<()> {
        if self.source.tenant_id != ctx.tenant_id
            || self.source.source.org_id != ctx.org_id
            || self.actor != ctx.actor_id
            || ctx.actor_kind != ActorKind::Service
            || self.role != ctx.active_role_id
            || self.source.subscriber_ref.is_empty()
            || self.source.tenant_ref.is_empty()
            || self.source.source.keys.is_empty()
        {
            return Err(denied());
        }
        if key == RECOGNIZE {
            aifina_tax::adapters::dispatch::authorize(ctx, Some("ledger.entry.post"), false)?;
        }
        let ability = if key == LOOKUP {
            "seams.finbridge.read"
        } else {
            "seams.finbridge.manage"
        };
        aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)
    }

    /// Check the current principal and manage ability before HTTP idempotency admission.
    pub fn authorize_delivery(&self, ctx: &TenantCtx) -> Result<()> {
        self.check(ctx, WAKEUP)
    }

    /// Carry the verified binding through the HTTP Tx2 command dispatch.
    pub async fn with_wakeup<F: Future>(self: &Arc<Self>, future: F) -> F::Output {
        VERIFIED_WAKEUP.scope(self.clone(), future).await
    }

    /// The stable binding used for every subscription read/write.
    pub(super) fn binding(&self) -> StreamBinding<'_> {
        StreamBinding {
            tenant_ref: &self.source.tenant_ref,
            subscriber: &self.source.subscriber_ref,
            installation: &self.source.source.installation_ref,
            environment: &self.source.source.environment,
            seller: &self.source.source.seller_ref,
        }
    }

    /// Dispatch with the trusted binding and a body/stream-specific receipt key.
    pub async fn dispatch(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        key: &str,
        mut payload: Value,
    ) -> Result<CommandReceipt> {
        if !matches!(key, INGEST | REPLAY | RECOGNIZE | CONFIRM) {
            return Err(denied());
        }
        self.check(ctx, key)?;
        if key == CONFIRM {
            super::delivery::AckEvidence::decode(&self.source, &payload)?;
        }
        let mut previous = None;
        if key == INGEST {
            let proof: SignedDelivery = serde_json::from_value(payload.clone()).map_err(invalid)?;
            match proof.admit(&self.source) {
                Ok(delivery) => {
                    if matches!(proof, SignedDelivery::Collection { .. }) {
                        previous = Some(delivery.previous());
                        payload["grant"] = jcs_sha256_hex(&(
                            &ctx.actor_id,
                            &ctx.active_role_id,
                            &ctx.visible_direction_ids,
                            ctx.read_sensitive,
                        ))
                        .map_err(invalid)?
                        .into();
                    }
                    if let aifina_bridges::finbridge::DeliveryRecord::Known(f) = delivery.record() {
                        super::exposure::authorize(ctx, f.details().fact_type)?;
                    }
                }
                Err(e) if !authenticated_refusal(&e) => return Err(e),
                Err(_) => {}
            }
        }
        let b = self.binding();
        // One authenticated successor per committed prefix. A refusal keeps its slot,
        // even if a later signed selection omits the refused member or changes its range.
        let slot = previous.map(|cursor| json!({"previous":cursor}));
        let fingerprint = jcs_sha256_hex(&(
            key,
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            b.tenant_ref,
            b.installation,
            b.environment,
            b.seller,
            b.subscriber,
            slot.as_ref().unwrap_or(&payload),
        ))
        .map_err(invalid)?;
        // A receipt issued with broader visibility must not bypass the source checks on retry.
        let fingerprint = if previous.is_none()
            && (key == REPLAY || ctx.visible_direction_ids != "*" || !ctx.read_sensitive)
        {
            jcs_sha256_hex(&(
                fingerprint,
                &ctx.actor_id,
                &ctx.active_role_id,
                &ctx.visible_direction_ids,
                ctx.read_sensitive,
            ))
            .map_err(invalid)?
        } else {
            fingerprint
        };
        let cmd = CommandEnvelope {
            command_key: key.into(),
            idempotency_key: fingerprint,
            payload,
        };
        ACTIVE.scope(self.clone(), bus.dispatch(ctx, cmd)).await
    }

    /// Read progress and historical evidence via the installed query adapter.
    pub async fn inspect(
        self: &Arc<Self>,
        query: &dyn SemanticQuery,
        ctx: &TenantCtx,
        filters: Value,
    ) -> Result<QueryPage> {
        self.check(ctx, LOOKUP)?;
        ACTIVE
            .scope(
                self.clone(),
                query.execute(
                    ctx,
                    QueryRequest {
                        view_key: LOOKUP.into(),
                        filters,
                        cursor: None,
                        limit: 1,
                    },
                ),
            )
            .await
    }
}

/// Establish the capability before command receipt lookup (also on replay).
pub fn authorize(ctx: &TenantCtx, key: &str) -> Result<()> {
    if mutation(key) || key == LOOKUP {
        current(ctx, key)?;
    }
    Ok(())
}

pub(super) fn current(ctx: &TenantCtx, key: &str) -> Result<Arc<Service>> {
    let binding = if key == WAKEUP {
        &VERIFIED_WAKEUP
    } else {
        &ACTIVE
    };
    let source = binding.try_with(Arc::clone).map_err(|_| denied())?;
    source.check(ctx, key)?;
    Ok(source)
}

pub(super) fn outcome(id: &str, state: &str) -> Result<String> {
    aifina_core::canonicalize_jcs_string(&json!({"aggregateId":id,"outcome":state}))
        .map_err(invalid)
}

pub(super) fn authenticated_refusal(error: &ProblemDetails) -> bool {
    matches!(
        error.code.as_str(),
        "aifina.finbridge.digest_mismatch" | "aifina.finbridge.identity_mismatch"
    )
}
