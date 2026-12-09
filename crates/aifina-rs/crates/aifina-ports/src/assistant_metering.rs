//! Metering journal terms shared between assistant hosts and transactional adapters.
use aifina_core::PrefixedUlid;

/// Immutable terms committed before dispatching a window.
#[derive(Clone, serde::Serialize)]
pub struct MeteringIntent {
    /// Agent run owning this window.
    pub run: PrefixedUlid,
    /// Stable plan identifier for the operation UUID.
    pub plan: PrefixedUlid,
    /// Zero-based first round.
    pub step: u32,
    /// SHA-256 of the authorized request and billing terms.
    pub fingerprint: String,
    /// Chosen execution mode.
    pub decision: ProviderDecision,
    /// Maximum microcredits held for the window.
    pub reserve: i64,
    /// Digest of the provisioned provider and tariff for recovery.
    pub provider_terms: Option<String>,
    /// Final time for starting the operation.
    #[serde(skip)]
    pub expires_at_ms: i64,
}

/// Provider selected by trusted admission.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDecision {
    /// Metered remote model.
    Cloud,
    /// Licensed local inference.
    Local,
    /// Deterministic command or projection.
    Deterministic,
}
impl ProviderDecision {
    /// Durable SQL representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Local => "local",
            Self::Deterministic => "deterministic",
        }
    }
}
