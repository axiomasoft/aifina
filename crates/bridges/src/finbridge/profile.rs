pub(super) const FACT_SCHEMA_PREFIX: &str = "finbridge.accounting.fact.v";

/// Wire contract and identity namespace for a provisioned FinBridge producer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinBridgeProducerProfile {
    /// Egress connector key.
    pub connector_key: String,
    /// External identity namespace.
    pub external_system: String,
    /// Signed request schema.
    pub request_schema: String,
    /// Remote authority for cursor confirmation, independent of the local writer.
    pub ack_owner: Option<super::AckOwner>,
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
impl FinBridgeProducerProfile {
    /// Standard product-independent subledger contract.
    pub fn generic() -> Self {
        Self {
            connector_key: "subledger".into(),
            external_system: "SUBLEDGER".into(),
            request_schema: "finbridge.accounting.request.v1".into(),
            ack_owner: None,
            ack_schema: "finbridge.accounting.ack.v1".into(),
            ack_receipt_schema: "finbridge.accounting.ack_receipt.v1".into(),
            wakeup_schema: "finbridge.accounting.wakeup.v1".into(),
            page_schema: "finbridge.accounting.page.v1".into(),
            archive_schema: "finbridge.accounting.archive.v1".into(),
            fact_schema_prefix: FACT_SCHEMA_PREFIX.into(),
            recon_schema: "finbridge.reconciliation.subledger_balance.v1".into(),
            legal_doc_digest_field: "externalLegalDocId".into(),
        }
    }
}

impl super::SubscriptionSource {
    /// Provisioned request envelope.
    pub fn request_envelope(&self) -> std::collections::BTreeMap<&'static str, &str> {
        self.envelope(&self.profile.request_schema)
    }
    /// Provisioned ack envelope.
    pub fn ack_envelope(&self) -> std::collections::BTreeMap<&'static str, &str> {
        self.envelope(&self.profile.ack_schema)
    }
    /// Provisioned ack receipt envelope.
    pub fn ack_receipt_envelope(&self) -> std::collections::BTreeMap<&'static str, &str> {
        self.envelope(&self.profile.ack_receipt_schema)
    }
    /// Provisioned connector key.
    pub fn connector_key(&self) -> &str {
        &self.profile.connector_key
    }
    /// Provisioned external system.
    pub fn external_system(&self) -> &str {
        &self.profile.external_system
    }
    /// Provisioned wakeup schema.
    pub fn wakeup_schema(&self) -> &str {
        &self.profile.wakeup_schema
    }
}
