//! Pure banking SPI traits (`BankProviderPlugin`, `StatementParserPort`,
//! `CountryPaymentRulesPort`, `PaymentShieldHook`) enforcing the compile-time Money Execution Ban.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_authz::TrustedMfaEvidence;
use aifina_core::{BusinessDate, DateRange, OrgId, PartyId, ProblemDetails, TenantCtx};
use aifina_ports::{BankConnectionId, BoxFuture, EgressPort, HumanActorProof};

use crate::domain::{
    AcquiringSlipBatch, BankAccountRef, BankDraftReceipt, DynamicQrRequest, DynamicQrTicket,
    NormalizedStatementBatch, UnsignedPaymentDraft, ValidatedPaymentDraft,
};
use crate::draft_only_enforcer::DraftStatus;

/// Transport context supplied to [`BankProviderPlugin`] calls outside any DB transaction.
pub struct BankTransportCtx<'a> {
    /// Authenticated tenant and actor context.
    pub tenant: &'a TenantCtx,
    /// Controlled SSRF-safe, TLS-pinned outbound HTTP egress port.
    pub egress: &'a dyn EgressPort,
    /// Injected wall-clock epoch milliseconds (deterministic in tests).
    pub now_ms: i64,
    /// Trusted MFA evidence required for interactive unsigned draft uploads.
    pub mfa_evidence: Option<&'a TrustedMfaEvidence>,
    /// Vault secret handle for the active bank connection.
    pub secret_ref: &'a str,
    /// Deterministic idempotency key for outbound calls.
    pub idempotency_key: &'a str,
}

/// Pluggable bank / Open Banking / aggregator connector.
///
/// **Compile-Time Money Execution Ban:** This trait intentionally defines ZERO
/// `sign_payment`, `execute_transfer`, or `auto_debit` methods. The only outbound
/// payment mutation is [`Self::push_unsigned_payment_draft`], gated by [`HumanActorProof`].
pub trait BankProviderPlugin: Send + Sync {
    /// Stable opaque provider identifier (e.g. `"openbanking_eu"`, `"iso20022_direct"`).
    fn provider_code(&self) -> &str;

    /// Unsigned draft queue status enforced by this bank's API.
    fn draft_status(&self) -> DraftStatus;

    /// Fetches intraday (`PendingHold`) and final (`PostedSettled`) statement lines.
    fn fetch_statement<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        account: &'a BankAccountRef,
        period: DateRange,
    ) -> BoxFuture<'a, Result<NormalizedStatementBatch, ProblemDetails>>;

    /// Fetches acquiring / instant-pay slip registry for a settlement date.
    fn fetch_acquiring_registry<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        settlement_date: BusinessDate,
    ) -> BoxFuture<'a, Result<AcquiringSlipBatch, ProblemDetails>>;

    /// Strictly uploads an unsigned payment draft (`for-sign` / `CREATED` / `INITIATED`).
    /// Requires interactive [`HumanActorProof`] (`ActorKind::Human`, `ai_forbidden = true`).
    fn push_unsigned_payment_draft<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        human_proof: &'a HumanActorProof,
        draft: &'a ValidatedPaymentDraft,
    ) -> BoxFuture<'a, Result<BankDraftReceipt, ProblemDetails>>;

    /// Optional dynamic instant-pay QR registration (EMVCo QR, instant-pay rails, etc.).
    fn create_dynamic_qr<'a>(
        &'a self,
        _ctx: &'a BankTransportCtx<'_>,
        _connection_id: &'a BankConnectionId,
        _req: &'a DynamicQrRequest,
    ) -> BoxFuture<'a, Result<DynamicQrTicket, ProblemDetails>> {
        Box::pin(async {
            Err(ProblemDetails::from_code(
                "axioma.bank.capability_unsupported",
                "dynamic QR registration is unsupported by this provider",
            )
            .with_status(501))
        })
    }
}

/// Runtime registry mapping provider codes to registered [`BankProviderPlugin`] implementations.
#[derive(Default)]
pub struct BankProviderRegistry {
    plugins: BTreeMap<String, Arc<dyn BankProviderPlugin>>,
}

impl BankProviderRegistry {
    /// Creates an empty provider registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a provider plugin by its [`BankProviderPlugin::provider_code`].
    pub fn register(&mut self, plugin: Arc<dyn BankProviderPlugin>) -> &mut Self {
        self.plugins
            .insert(plugin.provider_code().to_owned(), plugin);
        self
    }

    /// Looks up a registered provider plugin by exact provider code.
    #[must_use]
    pub fn get(&self, provider_code: &str) -> Option<&Arc<dyn BankProviderPlugin>> {
        self.plugins.get(provider_code)
    }

    /// Returns `true` if the provider code is registered.
    #[must_use]
    pub fn contains(&self, provider_code: &str) -> bool {
        self.plugins.contains_key(provider_code)
    }

    /// Lists registered provider codes in deterministic lexicographical order.
    #[must_use]
    pub fn provider_codes(&self) -> Vec<&str> {
        self.plugins.keys().map(String::as_str).collect()
    }
}

/// Pluggable parser for file-based or wire statement formats (ISO 20022 camt.053, MT940, CSV).
pub trait StatementParserPort: Send + Sync {
    /// Stable format identifier (e.g. `"camt.053"`, `"mt940"`, `"csv"`).
    fn format_code(&self) -> &str;

    /// Parses raw statement bytes into a [`NormalizedStatementBatch`].
    fn parse_batch(&self, raw_bytes: &[u8]) -> Result<NormalizedStatementBatch, ProblemDetails>;
}

/// Pluggable country payment rules & destination validator.
pub trait CountryPaymentRulesPort: Send + Sync {
    /// ISO 3166-1 alpha-2 country code served by this rules adapter.
    fn country_code(&self) -> &str;

    /// Validates a polymorphic beneficiary destination and optional tax identifier.
    fn validate_destination(
        &self,
        dest: &BankAccountRef,
        tax_id: Option<&str>,
    ) -> Result<(), ProblemDetails>;

    /// Validates and enriches an [`UnsignedPaymentDraft`] into a canonical [`ValidatedPaymentDraft`].
    fn validate_and_enrich_draft(
        &self,
        draft: &mut UnsignedPaymentDraft,
    ) -> Result<ValidatedPaymentDraft, ProblemDetails>;
}

/// Optional accounting/budget shield hook evaluated before creating or uploading a payment draft.
pub trait PaymentShieldHook: Send + Sync {
    /// Verifies organization-level budget or restricted-account rules before admitting a draft.
    fn check_draft(
        &self,
        org_id: &OrgId,
        payee_party_id: &PartyId,
        draft: &UnsignedPaymentDraft,
    ) -> Result<(), ProblemDetails>;
}
