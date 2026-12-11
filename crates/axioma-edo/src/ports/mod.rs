//! Hexagonal SPI traits (`EdoOperatorPlugin`, `ReceiptCutoffPolicy`), registry, and transport ctx.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse,
    FileCustodyPort, HumanActorProof, XsdValidator,
};
use serde_json::Value;
use url::Url;

use crate::domain::{
    EdoCursor, EdoDeliveryEffect, EdoPullBatch, EnvelopeRef, MailboxConfig, MailboxId,
    OperatorCode, OperatorDispatchReceipt, OutboundDocumentPackage, PulledEnvelope, ReceiptMode,
    RoutingPreflight, TechAckKind, TechAckPayload, invalid, upstream,
};

/// Pluggable jurisdiction/operator technological receipt cutoff policy.
pub trait ReceiptCutoffPolicy: Send + Sync {
    /// Returns the applicable [`ReceiptMode`] for `operator` on `date`.
    fn receipt_mode_on(&self, operator: &OperatorCode, date: BusinessDate) -> ReceiptMode;
}

/// Default jurisdiction-neutral policy always using [`ReceiptMode::StandardOnly`].
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultStandardReceiptCutoff;

impl ReceiptCutoffPolicy for DefaultStandardReceiptCutoff {
    fn receipt_mode_on(&self, _operator: &OperatorCode, _date: BusinessDate) -> ReceiptMode {
        ReceiptMode::StandardOnly
    }
}

/// Transport, custody, validation, and policy context passed to [`EdoOperatorPlugin`] methods.
pub struct EdoTransportCtx<'a> {
    /// Admitted tenant and session context.
    pub ctx: &'a TenantCtx,
    /// Controlled SSRF-safe, TLS-pinned egress gateway.
    pub egress: &'a dyn EgressPort,
    /// Immutable WORM custody store.
    pub custody: &'a dyn FileCustodyPort,
    /// Offline schema validator.
    pub validator: &'a dyn XsdValidator,
    /// Selected mailbox configuration.
    pub config: &'a MailboxConfig,
    /// Jurisdiction/operator receipt cutoff policy.
    pub cutoff_policy: &'a dyn ReceiptCutoffPolicy,
    /// Injected execution timestamp (no wall-clock reads inside domain logic).
    pub now: jiff::Timestamp,
}

impl EdoTransportCtx<'_> {
    /// Enforces that `org_id` and `box_id` match the authenticated mailbox scope.
    pub fn verify_org_and_box(
        &self,
        org_id: &OrgId,
        box_id: &MailboxId,
    ) -> Result<(), ProblemDetails> {
        if self.ctx.org_id != *org_id
            || self.config.org_id != *org_id
            || self.config.mailbox.box_id != *box_id
        {
            return Err(ProblemDetails::from_code(
                "axioma.authz.access_denied",
                "mailbox outside authenticated organization scope",
            )
            .with_status(403));
        }
        Ok(())
    }

    /// Builds an HTTPS URL locked to `config.endpoint`'s origin with a valid 64-hex SPKI pin.
    pub fn build_pinned_url(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Url, ProblemDetails> {
        let base = Url::parse(&self.config.endpoint).map_err(invalid)?;
        let mut target = base.join(path).map_err(invalid)?;
        if target.scheme() != "https"
            || target.origin() != base.origin()
            || !target.username().is_empty()
            || target.password().is_some()
            || target.fragment().is_some()
            || self.config.tls_pin_sha256.len() != 64
            || !self
                .config
                .tls_pin_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("unconfigured EDO destination or certificate pin"));
        }
        if !params.is_empty() {
            target.query_pairs_mut().extend_pairs(params);
        }
        Ok(target)
    }

    /// Sends a TLS-pinned GET or canonical JCS POST request through controlled [`EgressPort`].
    pub async fn send_request(
        &self,
        url: Url,
        body: Option<&Value>,
    ) -> Result<EgressResponse, ProblemDetails> {
        let method = if body.is_some() {
            EgressHttpMethod::Post
        } else {
            EgressHttpMethod::Get
        };
        let body_bytes = body
            .map(canonicalize_jcs_bytes)
            .transpose()
            .map_err(invalid)?;
        self.egress
            .send_signed_or_pinned_request(&EgressRequest {
                org_id: self.ctx.org_id.clone(),
                connector_key: self.config.mailbox.operator_code.normalized(),
                method,
                target_uri: url.into(),
                headers: BTreeMap::from([
                    ("Accept".to_owned(), "application/json".to_owned()),
                    ("Content-Type".to_owned(), "application/json".to_owned()),
                ]),
                body_bytes,
                enforce_draft_only_payload_guard: false,
                tls_pin_sha256: Some(self.config.tls_pin_sha256.clone()),
            })
            .await
    }

    /// Sends a pinned request and parses a `2xx` JSON response body.
    pub async fn send_json(&self, url: Url, body: Option<&Value>) -> Result<Value, ProblemDetails> {
        let response = self.send_request(url, body).await?;
        let bytes = require_success(response)?;
        serde_json::from_slice(&bytes).map_err(upstream)
    }

    /// Replicates a non-empty artifact into WORM [`FileCustodyPort`].
    pub async fn put_custody_blob(
        &self,
        bytes: &[u8],
        content_type: &str,
        idempotency_key: &str,
    ) -> Result<CustodyBlobRef, ProblemDetails> {
        if bytes.is_empty() {
            return Err(upstream("operator returned an empty artifact"));
        }
        let receipt = self
            .custody
            .put_immutable_blob(&self.ctx.org_id, bytes, content_type, idempotency_key)
            .await?;
        Ok(receipt.blob_ref)
    }

    /// Resolves the [`ReceiptMode`] for the current mailbox operator and UTC business date.
    pub fn receipt_mode(&self) -> Result<ReceiptMode, ProblemDetails> {
        let date = BusinessDate::from_utc_ms(self.now.as_millisecond()).map_err(invalid)?;
        Ok(self
            .cutoff_policy
            .receipt_mode_on(&self.config.mailbox.operator_code, date))
    }

    /// Builds a normalized [`OperatorDispatchReceipt`] stamped with `self.now`.
    #[must_use]
    pub fn make_dispatch_receipt(
        &self,
        message_id: impl Into<String>,
        entity_id: impl Into<String>,
        dual_applied: bool,
    ) -> OperatorDispatchReceipt {
        OperatorDispatchReceipt {
            message_id: message_id.into(),
            entity_id: entity_id.into(),
            dispatched_at_epoch_seconds: self.now.as_second(),
            dual_receipt_policy_applied: dual_applied,
        }
    }
}

/// Checks for an HTTP `2xx` response body, returning a 502 upstream error otherwise.
pub fn require_success(response: EgressResponse) -> Result<Vec<u8>, ProblemDetails> {
    if (200..300).contains(&response.status_code) {
        Ok(response.body_bytes)
    } else {
        Err(upstream(format!("operator HTTP {}", response.status_code)))
    }
}

/// SPI implemented by each country/network EDO operator plugin.
pub trait EdoOperatorPlugin: Send + Sync {
    /// Stable lowercase operator code (e.g. `"offline_zip"`).
    fn operator_code(&self) -> &str;

    /// Checks counterparty routing and roaming constraints before envelope splitting.
    fn preflight_routing<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        mailbox: &'a MailboxId,
        counterparty_participant_id: &'a str,
    ) -> BoxFuture<'a, Result<RoutingPreflight, ProblemDetails>>;

    /// Lossless cursor-based pull. Implementations MUST replicate every payload blob
    /// into `ctx.custody` BEFORE returning [`EdoPullBatch`] so cursor advancement is atomic.
    fn pull_events<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        mailbox: &'a MailboxId,
        cursor: &'a EdoCursor,
        limit: u32,
    ) -> BoxFuture<'a, Result<EdoPullBatch, ProblemDetails>>;

    /// Dispatches a human-approved signed outbound legal document (`ai_forbidden = true`).
    fn send_signed_document<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        idempotency_id: &'a PrefixedUlid,
        human_proof: &'a HumanActorProof,
        package: &'a OutboundDocumentPackage,
    ) -> BoxFuture<'a, Result<OperatorDispatchReceipt, ProblemDetails>>;

    /// Sends a technological receipt or acknowledgement for an existing envelope.
    fn send_tech_ack<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        idempotency_id: &'a PrefixedUlid,
        target: &'a EnvelopeRef,
        kind: TechAckKind,
        payload: &'a TechAckPayload,
    ) -> BoxFuture<'a, Result<OperatorDispatchReceipt, ProblemDetails>>;
}

/// Dynamic composition-root registry of [`EdoOperatorPlugin`] implementations.
#[derive(Default, Clone)]
pub struct EdoOperatorRegistry {
    plugins: BTreeMap<String, Arc<dyn EdoOperatorPlugin>>,
}

impl EdoOperatorRegistry {
    /// Creates an empty plugin registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a registry pre-populated with built-in universal plugins (`offline_zip`).
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(crate::adapters::offline_zip::OfflineZipPlugin));
        reg
    }

    /// Registers an [`EdoOperatorPlugin`] under its normalized lowercase `operator_code()`.
    pub fn register(&mut self, plugin: Arc<dyn EdoOperatorPlugin>) -> &mut Self {
        let key = plugin.operator_code().trim().to_ascii_lowercase();
        self.plugins.insert(key, plugin);
        self
    }

    /// Resolves a registered plugin by [`OperatorCode`].
    pub fn resolve(
        &self,
        operator: &OperatorCode,
    ) -> Result<Arc<dyn EdoOperatorPlugin>, ProblemDetails> {
        let key = operator.normalized();
        self.plugins.get(&key).cloned().ok_or_else(|| {
            ProblemDetails::from_code(
                "axioma.edo.operator_unregistered",
                format!("EDO operator `{key}` is not registered"),
            )
            .with_status(404)
        })
    }

    /// Lists all registered operator codes in deterministic order.
    #[must_use]
    pub fn registered_codes(&self) -> Vec<&str> {
        self.plugins.keys().map(String::as_str).collect()
    }
}

/// Pending work item loaded in TX 1 before any external I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdoWorkItem {
    /// Command identifier bound to this delivery.
    pub id: PrefixedUlid,
    /// Queued delivery effect (pull or technical acknowledgement).
    pub effect: EdoDeliveryEffect,
    /// Last committed mailbox cursor read in TX 1.
    pub cursor: Option<String>,
}

/// Two-short-transaction boundary between [`crate::EdoRuntime`] and [`crate::EdoWorkStore`].
#[derive(Clone, Debug)]
pub enum EdoWorkChange {
    /// TX 1: load committed work item and mailbox cursor, then release DB lock.
    Load,
    /// TX 2: CAS-verify cursor, upsert custody-backed envelopes, advance cursor, emit facts.
    Finish {
        /// Cursor observed during TX 1.
        expected_cursor: Option<String>,
        /// Next cursor returned after custody replication succeeded.
        next_cursor: Option<String>,
        /// Inbound envelopes whose artifacts are already durable in WORM custody.
        envelopes: Vec<PulledEnvelope>,
        /// Keep work pending if the operator reported additional pages.
        has_more: bool,
        /// Commit timestamp in Unix epoch milliseconds.
        now_ms: i64,
    },
}
