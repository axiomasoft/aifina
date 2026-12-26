//! Host-agnostic specification and builder for registered FinBridge subscriptions.
use super::{FinBridgeTransport, Subscription, denied, invalid};
use aifina_bridges::finbridge::{
    CheckpointRoute, FinBridgeProducerProfile, TrustedSource, billium::BilliumRouteProfile,
};
use aifina_core::{
    ActorId, BusinessDate, CurrencyCode, OrgId, ProblemDetails, TenantCtx, TenantId,
};
use aifina_ports::EgressPort;
use aifina_store_sqlite::adapters::finbridge::service::{Admission, Service, SubscriptionSource};
use ed25519_dalek::{SigningKey, VerifyingKey};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Explicit producer wire contract schema fields (defaults to the standard generic contract).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProducerContractSpec {
    /// Egress connector key.
    pub connector_key: String,
    /// External identity namespace.
    pub external_system: String,
    /// Signed request schema.
    pub request_schema: String,
    /// Signed ack schema.
    pub ack_schema: String,
    /// Signed ack receipt schema.
    pub ack_receipt_schema: String,
    /// Signed wakeup schema.
    pub wakeup_schema: String,
    /// Signed page schema.
    pub page_schema: String,
    /// Signed archive schema.
    pub archive_schema: String,
    /// Versioned fact schema prefix.
    pub fact_schema_prefix: String,
    /// Reconciliation checkpoint schema.
    pub recon_schema: String,
    /// Legal document field in the producer's economic hash projection.
    pub legal_doc_digest_field: String,
}

impl ProducerContractSpec {
    fn into_profile(self) -> Result<FinBridgeProducerProfile, ProblemDetails> {
        let fields = [
            &self.connector_key,
            &self.external_system,
            &self.request_schema,
            &self.ack_schema,
            &self.ack_receipt_schema,
            &self.wakeup_schema,
            &self.page_schema,
            &self.archive_schema,
            &self.fact_schema_prefix,
            &self.recon_schema,
            &self.legal_doc_digest_field,
        ];
        if fields.iter().any(|f| f.trim().is_empty()) {
            return Err(invalid("producer contract contains an empty field"));
        }
        Ok(FinBridgeProducerProfile {
            connector_key: self.connector_key,
            external_system: self.external_system,
            request_schema: self.request_schema,
            ack_schema: self.ack_schema,
            ack_receipt_schema: self.ack_receipt_schema,
            wakeup_schema: self.wakeup_schema,
            page_schema: self.page_schema,
            archive_schema: self.archive_schema,
            fact_schema_prefix: self.fact_schema_prefix,
            recon_schema: self.recon_schema,
            legal_doc_digest_field: self.legal_doc_digest_field,
        })
    }
}

/// Complete host-provisioned specification used to build one [`Subscription`].
pub struct SubscriptionSpec {
    /// Local tenant ID owning this subscription.
    pub tenant_id: TenantId,
    /// Local organization ID owning this subscription.
    pub org_id: OrgId,
    /// Service principal actor ID executing delivery.
    pub actor_id: ActorId,
    /// Provisioned role ID for the service principal.
    pub role: String,
    /// Producer tenant reference.
    pub tenant_ref: String,
    /// Producer subscriber reference.
    pub subscriber_ref: String,
    /// Producer installation reference.
    pub installation_ref: String,
    /// Producer environment identifier.
    pub environment: String,
    /// Producer seller reference.
    pub seller_ref: String,
    /// Optional explicit producer contract; defaults to [`FinBridgeProducerProfile::generic`].
    pub producer_contract: Option<ProducerContractSpec>,
    /// Route profile identifier; live polling accepts `legacy_aifina_v1` until cutover.
    pub route_profile: Option<String>,
    /// Trusted donor Ed25519 verifying keys indexed by `kid`.
    pub donor_keys: BTreeMap<String, VerifyingKey>,
    /// Allowlisted HTTPS producer origin.
    pub origin: String,
    /// Expected 64-hex SHA-256 TLS certificate pin.
    pub tls_pin_sha256: String,
    /// Subscriber Ed25519 signing key identifier.
    pub subscriber_kid: String,
    /// Subscriber Ed25519 signing key loaded from a protected file.
    pub subscriber_key: SigningKey,
    /// Independently configured checkpoint currencies.
    pub currencies: BTreeSet<CurrencyCode>,
    /// First supported posting date.
    pub earliest_date: BusinessDate,
    /// Optional signed opening `(cursor, version)`.
    pub opening: Option<(i64, i64)>,
    /// Page pull limit (`1..=100`).
    pub limit: u8,
    /// Whether bank-date cash-basis income registration is required.
    pub simplified_tax: bool,
    /// Dated VAT candidate rules per donor class.
    pub vat_rules: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

/// Build one validated [`Subscription`] and return its donor verifying keys for `ApiState`.
pub fn build_subscription(
    spec: SubscriptionSpec,
    egress: Arc<dyn EgressPort>,
) -> Result<(Arc<Subscription>, BTreeMap<String, VerifyingKey>), ProblemDetails> {
    if [
        &spec.role,
        &spec.tenant_ref,
        &spec.subscriber_ref,
        &spec.installation_ref,
        &spec.environment,
        &spec.seller_ref,
    ]
    .iter()
    .any(|v| v.trim().is_empty())
    {
        return Err(invalid("subscription scope contains an empty field"));
    }
    if spec.donor_keys.is_empty() {
        return Err(invalid("subscription requires at least one donor key"));
    }
    if spec.currencies.is_empty() {
        return Err(invalid("subscription requires at least one currency"));
    }
    if spec.vat_rules.is_empty() {
        return Err(invalid("subscription requires dated VAT rule mappings"));
    }
    let route_profile = match spec.route_profile.as_deref() {
        None => BilliumRouteProfile::LegacyAifinaV1,
        Some(raw) => BilliumRouteProfile::parse(raw.trim()).map_err(invalid)?,
    };
    if route_profile != BilliumRouteProfile::LegacyAifinaV1 {
        return Err(invalid(
            "active polling supports only legacy_aifina_v1 until cutover",
        ));
    }
    let profile = match spec.producer_contract {
        Some(contract) => contract.into_profile()?,
        None => FinBridgeProducerProfile::generic(),
    };
    let subscriber_verifying = spec.subscriber_key.verifying_key();
    let pin = spec.tls_pin_sha256.to_ascii_lowercase();
    let transport = FinBridgeTransport::new(
        &spec.origin,
        pin.clone(),
        spec.subscriber_kid.clone(),
        spec.subscriber_key,
        egress,
    )?;
    let origin = transport.origin.clone();
    let route = CheckpointRoute {
        opening: spec.opening,
        earliest_date: spec.earliest_date,
        currencies: spec.currencies,
        origin,
        pin,
        kid: spec.subscriber_kid,
        key: subscriber_verifying,
    };
    let donor_keys = spec.donor_keys;
    let source = SubscriptionSource {
        profile,
        tenant_id: spec.tenant_id.clone(),
        tenant_ref: spec.tenant_ref,
        subscriber_ref: spec.subscriber_ref,
        source: TrustedSource {
            org_id: spec.org_id.clone(),
            installation_ref: spec.installation_ref,
            environment: spec.environment,
            seller_ref: spec.seller_ref,
            keys: donor_keys.clone(),
        },
    };
    let service = Arc::new(Service {
        admission: Admission::default(),
        checkpoint_route: Some(route),
        awaiting_storage: Default::default(),
        vat_rules: spec.vat_rules,
        simplified_tax: spec.simplified_tax,
        actor: spec.actor_id.clone(),
        role: spec.role.clone(),
        source,
    });
    if service.source.source.keys.is_empty() {
        return Err(denied());
    }
    let ctx = TenantCtx {
        tenant_id: spec.tenant_id,
        org_id: spec.org_id,
        actor_id: spec.actor_id,
        actor_kind: aifina_core::ActorKind::Service,
        session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: spec.role,
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let mut subscription = Subscription::new(service, ctx, transport, spec.limit)?;
    subscription.route_profile = route_profile;
    Ok((Arc::new(subscription), donor_keys))
}
