//! Schema-versioned RFC 8785 JCS canonical cross-product fact contracts (`urn:axioma:fact:*@v1`)
//! and transactional outbox bus over `sys_outbox` + [`aifina_ports::DualDbSqlTx`].

mod bus;
mod payloads;

use aifina_core::{
    OrgId, PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes, canonicalize_jcs_string,
    jcs_sha256_hex, scan_json_strict,
};
use serde::{Deserialize, Serialize};

pub use bus::{
    FactPublishReceipt, FactSubscription, FactSubscriptionStatus, SYS_OUTBOX_TABLE,
    advance_subscription_watermark, list_active_subscriptions, publish_fact_to_outbox,
    register_fact_subscription,
};
pub use payloads::{
    BankAcquiringReconciledFact, BankStatementSettledFact, BillingCaptureAdmittedFact,
    CanonicalFactPayload, CommerceSettlementReportIngestedFact, CrmDealMilestoneReachedFact,
    EdoDocumentReceivedFact, HrAttendanceApprovedFact, InventoryConsumptionCommittedFact,
    InventoryConsumptionLine, OperationalShiftClosedFact,
};

/// Canonical cross-product fact topic registry (`urn:axioma:fact:<domain>.<event>@v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FactTopic {
    /// `urn:axioma:fact:operational.shift.closed@v1`
    #[serde(rename = "urn:axioma:fact:operational.shift.closed@v1")]
    OperationalShiftClosed,
    /// `urn:axioma:fact:inventory.consumption.committed@v1`
    #[serde(rename = "urn:axioma:fact:inventory.consumption.committed@v1")]
    InventoryConsumptionCommitted,
    /// `urn:axioma:fact:edo.document.received@v1`
    #[serde(rename = "urn:axioma:fact:edo.document.received@v1")]
    EdoDocumentReceived,
    /// `urn:axioma:fact:bank.statement.settled@v1`
    #[serde(rename = "urn:axioma:fact:bank.statement.settled@v1")]
    BankStatementSettled,
    /// `urn:axioma:fact:bank.acquiring.reconciled@v1`
    #[serde(rename = "urn:axioma:fact:bank.acquiring.reconciled@v1")]
    BankAcquiringReconciled,
    /// `urn:axioma:fact:commerce.settlement_report.ingested@v1`
    #[serde(rename = "urn:axioma:fact:commerce.settlement_report.ingested@v1")]
    CommerceSettlementReportIngested,
    /// `urn:axioma:fact:billing.capture.admitted@v1`
    #[serde(rename = "urn:axioma:fact:billing.capture.admitted@v1")]
    BillingCaptureAdmitted,
    /// `urn:axioma:fact:hr.attendance.approved@v1`
    #[serde(rename = "urn:axioma:fact:hr.attendance.approved@v1")]
    HrAttendanceApproved,
    /// `urn:axioma:fact:crm.deal.milestone_reached@v1`
    #[serde(rename = "urn:axioma:fact:crm.deal.milestone_reached@v1")]
    CrmDealMilestoneReached,
}

impl FactTopic {
    /// All 9 canonical v1 fact topics.
    pub const ALL: [Self; 9] = [
        Self::OperationalShiftClosed,
        Self::InventoryConsumptionCommitted,
        Self::EdoDocumentReceived,
        Self::BankStatementSettled,
        Self::BankAcquiringReconciled,
        Self::CommerceSettlementReportIngested,
        Self::BillingCaptureAdmitted,
        Self::HrAttendanceApproved,
        Self::CrmDealMilestoneReached,
    ];

    /// Returns the exact versioned URN (`urn:axioma:fact:<domain>.<event>@v1`).
    #[must_use]
    pub const fn urn(self) -> &'static str {
        match self {
            Self::OperationalShiftClosed => "urn:axioma:fact:operational.shift.closed@v1",
            Self::InventoryConsumptionCommitted => {
                "urn:axioma:fact:inventory.consumption.committed@v1"
            }
            Self::EdoDocumentReceived => "urn:axioma:fact:edo.document.received@v1",
            Self::BankStatementSettled => "urn:axioma:fact:bank.statement.settled@v1",
            Self::BankAcquiringReconciled => "urn:axioma:fact:bank.acquiring.reconciled@v1",
            Self::CommerceSettlementReportIngested => {
                "urn:axioma:fact:commerce.settlement_report.ingested@v1"
            }
            Self::BillingCaptureAdmitted => "urn:axioma:fact:billing.capture.admitted@v1",
            Self::HrAttendanceApproved => "urn:axioma:fact:hr.attendance.approved@v1",
            Self::CrmDealMilestoneReached => "urn:axioma:fact:crm.deal.milestone_reached@v1",
        }
    }

    /// Parses a versioned canonical fact URN.
    pub fn parse_urn(raw: &str) -> Result<Self, ProblemDetails> {
        Self::ALL
            .into_iter()
            .find(|topic| topic.urn() == raw)
            .ok_or_else(|| invalid_fact(format!("unsupported canonical fact topic `{raw}`")))
    }
}

/// Cross-product external identity correlation reference (mirrors `ExtIdentityLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalIdentityRef {
    /// Provisioned external system namespace (open uppercase/ASCII identifier).
    pub external_system: String,
    /// Stable external entity/event identifier.
    pub external_id: String,
}

/// Schema-versioned RFC 8785 JCS canonical cross-product fact envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CanonicalFactEnvelope {
    /// Versioned fact schema URN (`urn:axioma:fact:*@v1`).
    pub schema: FactTopic,
    /// Monotonic fact identifier (`evt_...` / prefixed ULID).
    pub fact_id: PrefixedUlid,
    /// Owning organization identifier (`org_...`).
    pub org_id: OrgId,
    /// Optional venue/branch/cost-center `RefDirection` identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction_id: Option<PrefixedUlid>,
    /// Open producer key (e.g. `"pos_register"`, `"edo_sync"`, `"subledger"`).
    pub producer_key: String,
    /// Stable aggregate/stream key inside the producer domain.
    pub aggregate_id: String,
    /// Optional external identity correlation reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_link: Option<ExternalIdentityRef>,
    /// Event occurrence timestamp in Unix epoch milliseconds.
    pub occurred_at_utc_ms: i64,
    /// Strictly typed, zero-float canonical fact payload.
    pub payload: CanonicalFactPayload,
}

impl CanonicalFactEnvelope {
    /// Constructs and validates a canonical fact envelope whose `schema` automatically
    /// matches `payload.topic()`.
    pub fn new(
        fact_id: PrefixedUlid,
        org_id: OrgId,
        producer_key: impl Into<String>,
        aggregate_id: impl Into<String>,
        occurred_at_utc_ms: i64,
        payload: CanonicalFactPayload,
    ) -> Result<Self, ProblemDetails> {
        let env = Self {
            schema: payload.topic(),
            fact_id,
            org_id,
            direction_id: None,
            producer_key: producer_key.into(),
            aggregate_id: aggregate_id.into(),
            external_link: None,
            occurred_at_utc_ms,
            payload,
        };
        env.validate()?;
        Ok(env)
    }

    /// Attaches an optional venue/branch/cost-center `RefDirection` identifier.
    #[must_use]
    pub fn with_direction(mut self, direction_id: Option<PrefixedUlid>) -> Self {
        self.direction_id = direction_id;
        self
    }

    /// Attaches and validates an optional [`ExternalIdentityRef`].
    pub fn with_external_link(
        mut self,
        external_link: Option<ExternalIdentityRef>,
    ) -> Result<Self, ProblemDetails> {
        self.external_link = external_link;
        self.validate()?;
        Ok(self)
    }

    /// Validates envelope metadata, schema-to-payload parity, and domain payload invariants.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        if self.schema != self.payload.topic() {
            return Err(invalid_fact(
                "canonical fact envelope schema does not match payload variant",
            ));
        }
        if self.producer_key.trim().is_empty() || self.producer_key.len() > 128 {
            return Err(invalid_fact("producer_key must be 1..=128 non-blank chars"));
        }
        if self.aggregate_id.trim().is_empty() || self.aggregate_id.len() > 256 {
            return Err(invalid_fact("aggregate_id must be 1..=256 non-blank chars"));
        }
        if let Some(link) = &self.external_link
            && (link.external_system.trim().is_empty() || link.external_id.trim().is_empty())
        {
            return Err(invalid_fact(
                "external_link requires non-empty system and id",
            ));
        }
        self.payload.validate()
    }

    /// Serializes the envelope into a deterministic RFC 8785 JCS JSON string.
    pub fn to_jcs_string(&self) -> Result<String, ProblemDetails> {
        self.validate()?;
        canonicalize_jcs_string(self).map_err(invalid_fact)
    }

    /// Serializes the envelope into canonical RFC 8785 JCS UTF-8 bytes.
    pub fn to_jcs_bytes(&self) -> Result<Vec<u8>, ProblemDetails> {
        self.validate()?;
        canonicalize_jcs_bytes(self).map_err(invalid_fact)
    }

    /// Computes the lowercase hex SHA-256 digest of the canonical RFC 8785 JCS form.
    pub fn jcs_sha256_hex(&self) -> Result<String, ProblemDetails> {
        self.validate()?;
        jcs_sha256_hex(self).map_err(invalid_fact)
    }

    /// Parses and validates a strict I-JSON / RFC 8785 JCS canonical fact envelope.
    pub fn from_jcs_bytes(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(invalid_fact)?;
        let env: Self = serde_json::from_slice(bytes).map_err(invalid_fact)?;
        env.validate()?;
        Ok(env)
    }
}

pub(crate) fn invalid_fact(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

pub(crate) fn require_sha256_hex(field: &str, value: &str) -> Result<(), ProblemDetails> {
    if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(());
    }
    Err(invalid_fact(format!("{field} must be 64-char hex SHA-256")))
}
