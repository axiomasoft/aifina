//! Two-short-transaction EDO sync worker (`INV-NO-IO-IN-TX`) and runtime dispatcher.
//!
//! Protocol:
//! 1. **TX 1 (`Load`)**: Load pending delivery work item & mailbox cursor, release DB lock.
//! 2. **Async I/O (`0` DB lock held)**: Resolve [`EdoOperatorPlugin`], verify [`HumanActorProof`]
//!    on signed outbound legal dispatch, perform TLS-pinned egress, replicate blobs to WORM custody.
//! 3. **TX 2 (`Finish`)**: CAS-verify cursor, upsert custody-backed envelopes, emit canonical facts.

use std::sync::Arc;

use aifina_authz::human_actor_proof::{
    HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence,
};
use aifina_core::{ActorKind, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{EgressPort, FileCustodyPort, HumanActorProof, XsdValidator};

use crate::application::work_store::EdoWorkStore;
use crate::domain::{
    EdoCursor, EnvelopeRef, MailboxConfig, OperatorDispatchReceipt, OutboundDocumentPackage,
    RoutingPreflight, TechAckKind, TechAckPayload, invalid, upstream,
};
use crate::ports::{
    DefaultStandardReceiptCutoff, EdoOperatorPlugin, EdoOperatorRegistry, EdoTransportCtx,
    EdoWorkChange, EdoWorkItem, ReceiptCutoffPolicy,
};

/// Default pull page limit passed to operator plugins.
pub const DEFAULT_PULL_LIMIT: u32 = 250;
/// Default lossless cursor overlap window in seconds.
pub const DEFAULT_OVERLAP_WINDOW_SECONDS: u32 = 60;
/// Required ability key bound to interactive human MFA evidence for signed document dispatch.
pub const SIGN_DISPATCH_ABILITY: &str = "edo.document.sign_dispatch";

/// Single-invocation EDO sync worker executing external I/O strictly outside DB transactions.
pub struct EdoSyncWorker<'a> {
    /// Authenticated tenant and actor context.
    pub ctx: &'a TenantCtx,
    /// Controlled SSRF-safe, TLS-pinned egress gateway.
    pub egress: &'a dyn EgressPort,
    /// Immutable WORM custody store.
    pub custody: &'a dyn FileCustodyPort,
    /// Offline XML/schema validator.
    pub validator: &'a dyn XsdValidator,
    /// Selected mailbox configuration.
    pub config: &'a MailboxConfig,
    /// Pluggable operator implementation.
    pub plugin: &'a dyn EdoOperatorPlugin,
    /// Pluggable technological receipt cutoff policy.
    pub cutoff_policy: &'a dyn ReceiptCutoffPolicy,
    /// Trusted execution timestamp.
    pub now: jiff::Timestamp,
    /// Independent MFA evidence required for `send_signed_document`.
    pub mfa_evidence: Option<&'a TrustedMfaEvidence>,
}

impl<'a> EdoSyncWorker<'a> {
    /// Builds the [`EdoTransportCtx`] passed to [`EdoOperatorPlugin`] methods.
    #[must_use]
    pub fn transport_ctx(&self) -> EdoTransportCtx<'_> {
        EdoTransportCtx {
            ctx: self.ctx,
            egress: self.egress,
            custody: self.custody,
            validator: self.validator,
            config: self.config,
            cutoff_policy: self.cutoff_policy,
            now: self.now,
        }
    }

    /// Runs counterparty routing preflight through the active operator plugin.
    pub async fn preflight_routing(
        &self,
        counterparty_participant_id: &str,
    ) -> Result<RoutingPreflight, ProblemDetails> {
        let tctx = self.transport_ctx();
        tctx.verify_org_and_box(&self.ctx.org_id, &self.config.mailbox.box_id)?;
        self.plugin
            .preflight_routing(
                &tctx,
                &self.config.mailbox.box_id,
                counterparty_participant_id,
            )
            .await
    }

    /// Dispatches a human-approved signed outbound document (`ai_forbidden = true`).
    pub async fn send_signed_document(
        &self,
        idempotency_id: &PrefixedUlid,
        proof: &HumanActorProof,
        package: &OutboundDocumentPackage,
    ) -> Result<OperatorDispatchReceipt, ProblemDetails> {
        let tctx = self.transport_ctx();
        tctx.verify_org_and_box(&self.ctx.org_id, &package.sender_box_id)?;
        if idempotency_id.prefix() != "cmd" {
            return Err(invalid("outbound dispatch requires a `cmd_` prefixed ULID"));
        }
        if self.ctx.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "axioma.auth.ai_execution_forbidden",
                "interactive human approval required for signed EDO dispatch",
            )
            .with_status(403));
        }
        let bound_op = self
            .mfa_evidence
            .and_then(|ev| ev.bound_operation.as_deref());
        if bound_op != Some(SIGN_DISPATCH_ABILITY) {
            return Err(ProblemDetails::from_code(
                "axioma.auth.ai_execution_forbidden",
                "MFA evidence must bind edo.document.sign_dispatch",
            )
            .with_status(403));
        }
        let binding = OperationProofBinding {
            payment_scope: None,
            ability_key: SIGN_DISPATCH_ABILITY.to_owned(),
            amount_minor: None,
            account: None,
        };
        HumanActorProofVerifier::verify(
            Some(proof),
            self.mfa_evidence,
            &self.ctx.actor_id,
            &self.ctx.session_id,
            Some(&binding),
            self.now.as_second(),
        )?;
        if package.payload_bytes.is_empty() || package.detached_signature_bytes.is_empty() {
            return Err(invalid(
                "outbound package requires non-empty payload and detached signature",
            ));
        }
        self.plugin
            .preflight_routing(
                &tctx,
                &package.sender_box_id,
                &package.counterparty_participant_id,
            )
            .await?;
        self.plugin
            .send_signed_document(&tctx, idempotency_id, proof, package)
            .await
    }

    /// Sends a technological acknowledgement via the configured operator plugin.
    pub async fn send_tech_ack(
        &self,
        idempotency_id: &PrefixedUlid,
        target: &EnvelopeRef,
        kind: TechAckKind,
        payload: &TechAckPayload,
    ) -> Result<OperatorDispatchReceipt, ProblemDetails> {
        let tctx = self.transport_ctx();
        tctx.verify_org_and_box(&self.ctx.org_id, &target.box_id)?;
        self.plugin
            .send_tech_ack(&tctx, idempotency_id, target, kind, payload)
            .await
    }

    /// Executes the async external I/O phase for one work item loaded during TX 1.
    pub async fn process_work(&self, work: EdoWorkItem) -> Result<EdoWorkChange, ProblemDetails> {
        let tctx = self.transport_ctx();
        tctx.verify_org_and_box(&self.ctx.org_id, &self.config.mailbox.box_id)?;

        let (next_cursor, envelopes, has_more) = if let Some(ack) = work.effect.ack {
            self.plugin
                .send_tech_ack(&tctx, &work.id, &ack.target, ack.kind, &ack.payload)
                .await?;
            (None, Vec::new(), false)
        } else {
            let cursor = EdoCursor {
                cursor_token: work
                    .cursor
                    .clone()
                    .unwrap_or_else(|| self.config.initial_cursor.clone()),
                overlap_window_seconds: DEFAULT_OVERLAP_WINDOW_SECONDS,
            };
            let batch = self
                .plugin
                .pull_events(
                    &tctx,
                    &self.config.mailbox.box_id,
                    &cursor,
                    DEFAULT_PULL_LIMIT,
                )
                .await?;
            if batch.has_more && batch.next_cursor.cursor_token == cursor.cursor_token {
                return Err(upstream(
                    "operator cursor stalled while reporting more pages",
                ));
            }
            (
                Some(batch.next_cursor.cursor_token),
                batch.envelopes,
                batch.has_more,
            )
        };

        Ok(EdoWorkChange::Finish {
            expected_cursor: work.cursor,
            next_cursor,
            envelopes,
            has_more,
            now_ms: self.now.as_millisecond(),
        })
    }
}

/// Composition-root EDO runtime coordinating 2-short-TX delivery across registered operator plugins.
pub struct EdoRuntime {
    /// Deployment-owned mailboxes.
    pub mailboxes: Vec<MailboxConfig>,
    /// Registered operator plugins (`offline_zip` + country plugins).
    pub registry: EdoOperatorRegistry,
    /// Controlled egress gateway.
    pub egress: Arc<dyn EgressPort>,
    /// Offline XSD validator.
    pub validator: Arc<dyn XsdValidator>,
    /// Receipt cutoff policy (defaults to [`DefaultStandardReceiptCutoff`]).
    pub cutoff_policy: Arc<dyn ReceiptCutoffPolicy>,
}

impl EdoRuntime {
    /// Constructs a runtime with the default [`DefaultStandardReceiptCutoff`] policy.
    #[must_use]
    pub fn new(
        mailboxes: Vec<MailboxConfig>,
        registry: EdoOperatorRegistry,
        egress: Arc<dyn EgressPort>,
        validator: Arc<dyn XsdValidator>,
    ) -> Self {
        Self {
            mailboxes,
            registry,
            egress,
            validator,
            cutoff_policy: Arc::new(DefaultStandardReceiptCutoff),
        }
    }

    /// Overrides the active [`ReceiptCutoffPolicy`].
    #[must_use]
    pub fn with_cutoff_policy(mut self, policy: Arc<dyn ReceiptCutoffPolicy>) -> Self {
        self.cutoff_policy = policy;
        self
    }

    /// Runs the 2-short-TX (`Load` -> async I/O + WORM custody -> `Finish`) loop until complete.
    pub async fn deliver(
        &self,
        ctx: &TenantCtx,
        delivery_key: &str,
        store: &dyn EdoWorkStore,
        custody: &dyn FileCustodyPort,
        now: jiff::Timestamp,
    ) -> Result<u32, ProblemDetails> {
        let mut pages = 0_u32;
        while let Some(work) = store.apply(ctx, delivery_key, EdoWorkChange::Load).await? {
            let config = self
                .mailboxes
                .iter()
                .find(|m| {
                    m.org_id == ctx.org_id
                        && m.mailbox.operator_code.normalized()
                            == work.effect.mailbox.operator_code.normalized()
                        && m.mailbox.box_id == work.effect.mailbox.box_id
                })
                .ok_or_else(|| invalid("organization mailbox is not configured"))?;
            let plugin = self.registry.resolve(&config.mailbox.operator_code)?;
            let worker = EdoSyncWorker {
                ctx,
                egress: self.egress.as_ref(),
                custody,
                validator: self.validator.as_ref(),
                config,
                plugin: plugin.as_ref(),
                cutoff_policy: self.cutoff_policy.as_ref(),
                now,
                mfa_evidence: None,
            };
            let finish = worker.process_work(work).await?;
            let done = matches!(
                finish,
                EdoWorkChange::Finish {
                    has_more: false,
                    ..
                }
            );
            store.apply(ctx, delivery_key, finish).await?;
            pages = pages.saturating_add(1);
            if done {
                break;
            }
        }
        Ok(pages)
    }
}
