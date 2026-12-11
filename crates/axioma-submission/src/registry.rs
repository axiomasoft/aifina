//! Jurisdiction-agnostic registry for external statutory submission gateways.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, EgressPort};
use serde::{Deserialize, Serialize};

/// Canonical outbound request handed to a registered [`SubmissionGatewayPlugin`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmissionGatewayRequest {
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Local submission outbox identifier.
    pub submission_id: PrefixedUlid,
    /// Registered gateway code (`gateway_code()`).
    pub gateway_code: String,
    /// Statutory form or declaration code.
    pub form_code: String,
    /// Destination receiving authority code.
    pub authority_code: String,
    /// Canonical RFC 8785 JCS submission envelope payload.
    pub payload_jcs: String,
    /// Idempotency / effect key bound to this submission.
    pub idempotency_key: String,
}

/// Durable operator acknowledgement returned by a [`SubmissionGatewayPlugin`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmissionGatewayReceipt {
    /// Gateway code that acknowledged the envelope.
    pub gateway_code: String,
    /// Local submission identifier echoed by the gateway.
    pub submission_id: PrefixedUlid,
    /// Remote gateway docflow / tracking identifier.
    pub external_docflow_id: String,
    /// HTTP status code returned by the gateway.
    pub status_code: u16,
    /// Acceptance timestamp in Unix epoch seconds.
    pub accepted_at_epoch_seconds: i64,
    /// Raw immutable receipt bytes for WORM custody archival.
    pub receipt_bytes: Vec<u8>,
}

/// Pluggable external submission gateway SPI implemented by country transport packs.
pub trait SubmissionGatewayPlugin: Send + Sync {
    /// Unique lowercase gateway code registered in [`SubmissionGatewayRegistry`].
    fn gateway_code(&self) -> &str;

    /// Protocol family descriptor (for routing and diagnostics).
    fn protocol_family(&self) -> &str;

    /// Statutory form or document classes supported by this gateway.
    fn supported_forms(&self) -> &[&str];

    /// Submits a previously human-approved, signed envelope over [`EgressPort`].
    fn submit_signed_envelope<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: &'a SubmissionGatewayRequest,
        egress: &'a dyn EgressPort,
    ) -> BoxFuture<'a, Result<SubmissionGatewayReceipt, ProblemDetails>>;

    /// Reconciles an uncertain prior send by querying the gateway for an existing receipt.
    fn lookup_receipt<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        submission_id: &'a PrefixedUlid,
        egress: &'a dyn EgressPort,
    ) -> BoxFuture<'a, Result<Option<SubmissionGatewayReceipt>, ProblemDetails>>;
}

/// Composition-root registry mapping lowercase gateway codes to [`SubmissionGatewayPlugin`]s.
#[derive(Default, Clone)]
pub struct SubmissionGatewayRegistry {
    plugins: BTreeMap<String, Arc<dyn SubmissionGatewayPlugin>>,
}

impl SubmissionGatewayRegistry {
    /// Creates an empty jurisdiction-agnostic gateway registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a gateway plugin under its normalized lowercase [`SubmissionGatewayPlugin::gateway_code`].
    pub fn register(&mut self, plugin: Arc<dyn SubmissionGatewayPlugin>) -> &mut Self {
        let code = plugin.gateway_code().trim().to_ascii_lowercase();
        self.plugins.insert(code, plugin);
        self
    }

    /// Looks up a registered gateway plugin by code (case-insensitive).
    #[must_use]
    pub fn get(&self, gateway_code: &str) -> Option<Arc<dyn SubmissionGatewayPlugin>> {
        let code = gateway_code.trim().to_ascii_lowercase();
        self.plugins.get(&code).map(Arc::clone)
    }

    /// Returns all registered gateway codes in deterministic sorted order.
    #[must_use]
    pub fn codes(&self) -> Vec<&str> {
        self.plugins.keys().map(String::as_str).collect()
    }

    /// Returns the number of registered gateway plugins.
    #[must_use]
    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    /// Returns `true` when no submission gateway plugins are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }
}

impl std::fmt::Debug for SubmissionGatewayRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubmissionGatewayRegistry")
            .field("codes", &self.codes())
            .finish()
    }
}
