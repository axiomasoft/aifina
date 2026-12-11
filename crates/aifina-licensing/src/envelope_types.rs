//! Schema types for `AxiomaEntitlementEnvelope v1` (`.axlic`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Five canonical Plane A deployment contours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceContour {
    /// Local encrypted SQLite workstation.
    StandaloneSolo,
    /// Cloud Shared PG Pod or small On-Prem server.
    SmbTeam,
    /// Dedicated PG 19 database for holding.
    CorpHolding,
    /// B2B2C accounting firm partner wholesale pool.
    PartnerB2b2c,
    /// Customer On-Prem PostgreSQL cluster (including Air-Gap).
    OnpremEnterprise,
}

/// Plane A lease mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseMode {
    /// Perpetual license.
    Perpetual,
    /// Annual subscription.
    AnnualSubscription,
    /// Monthly cloud slice.
    MonthlyCloudSlice,
    /// Partner wholesale pool.
    PartnerWholesalePool,
}

/// Canonical open delivery channel identifier for offline XML + PDF417 export only.
pub const DELIVERY_CHANNEL_OFFLINE_ONLY: &str = "offline_xml_pdf417_only";

/// Legacy Plane B TKS submission provider enum retained for backwards compatibility with
/// existing `.axlic` issuers; [`PlaneBRegcontentV1::delivery_channel`] accepts any open string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TksSubmissionProvider {
    /// Astral OEM primary TKS gateway.
    AstralOemPrimary,
    /// Kontur.Extern failover TKS gateway.
    KonturExternFailover,
    /// Offline XML + PDF417 export only.
    OfflineXmlPdf417Only,
}

impl TksSubmissionProvider {
    /// Maps this legacy provider enum to its canonical open `delivery_channel` string.
    #[must_use]
    pub const fn as_delivery_channel(self) -> &'static str {
        match self {
            Self::AstralOemPrimary => "astral_oem_primary",
            Self::KonturExternFailover => "kontur_extern_failover",
            Self::OfflineXmlPdf417Only => DELIVERY_CHANNEL_OFFLINE_ONLY,
        }
    }
}

/// Plane C funding mode (`Tariffler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FundingMode {
    /// Direct customer or L0 partner funding.
    Direct,
    /// Client self-pay.
    SelfPay,
    /// Hybrid L0 partner + L1 client add-on sponsorship.
    HybridPartnerSponsored,
}

/// Plane A hardware binding (`3-of-5` salted trait digests).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HwBindingV1 {
    /// 16-byte lowercase hex salt.
    pub install_salt_hex: String,
    /// Required quorum threshold (`3`).
    pub threshold_k: u8,
    /// Total hardware traits (`5`).
    pub total_n: u8,
    /// Five `<trait>:sha256:<64hex>` entries.
    pub trait_digests: Vec<String>,
}

/// Plane A instance descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaneAInstanceV1 {
    /// Deployment contour.
    pub contour: InstanceContour,
    /// Instance ULID (`inst_...`) when bound to a physical installation.
    pub instance_id: Option<String>,
    /// Lease mode.
    pub lease_mode: LeaseMode,
    /// Optional RFC 3339 expiration timestamp (`null` for perpetual).
    pub expires_at: Option<String>,
    /// Optional `YYYY-MM` statutory completion horizon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_through_period: Option<String>,
    /// Grace window length in days (`14..=30`).
    pub grace_days: u32,
    /// Expiring banner window in days (`7..=30`).
    pub warn_before_days: u32,
    /// Signed monotonic clock anchor (Unix epoch seconds).
    pub monotonic_clock_anchor_epoch_sec: i64,
    /// Optional `3-of-5` hardware binding.
    pub hw_binding: Option<HwBindingV1>,
}

/// Plane B regulatory cloud subscription descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaneBRegcontentV1 {
    /// Subscribed TUF channels.
    pub channels: Vec<String>,
    /// RFC 3339 subscription cutoff for downloading new `.atcp` packs and paid TKS egress.
    pub updates_until: String,
    /// Whether Law Watch operational deltas are enabled.
    pub law_watch_deltas_enabled: bool,
    /// Open delivery channel identifier (wire-compatible with legacy `tksSubmissionProvider`,
    /// also accepts `deliveryChannel` alias and arbitrary country/partner channels).
    #[serde(rename = "tksSubmissionProvider", alias = "deliveryChannel")]
    pub delivery_channel: String,
    /// Quota of TKS-enabled organizations.
    pub tks_submission_orgs_quota: u32,
    /// `INV-REGC-9`: installed `.atcp` packs operate indefinitely after `updatesUntil`.
    pub stale_pack_read_write_allowed: bool,
}

/// Plane C commercial quotas (`Tariffler`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaneCQuotasV1 {
    /// Maximum active organizations in account.
    pub max_active_orgs: u32,
    /// Maximum concurrent user seats.
    pub max_concurrent_seats: u32,
    /// Maximum storage bytes encoded strictly as decimal string.
    pub max_storage_bytes: String,
    /// Monthly AI credits in minor units encoded strictly as decimal string.
    pub monthly_ai_credits_minor: String,
}

/// Plane C commercial slot & quota snapshot (`Tariffler`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaneCTarifflerV1 {
    /// Tariffler assignment revision ULID (`trf_rev_...`).
    pub assignment_revision_id: String,
    /// Monotonic commercial policy epoch from `Tariffler`.
    pub tariffler_policy_epoch: i64,
    /// Funding mode.
    pub funding_mode: FundingMode,
    /// Active orthogonal module slots (`app:accounting`, `conf:*`, `addon:*`, `reghub:plg_*`).
    pub active_slots: BTreeSet<String>,
    /// Per-slot `YYYY-MM` statutory completion horizon for deactivated slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_paid_through: Option<BTreeMap<String, String>>,
    /// Optional Air-Gap local AI Ed25519 verifying key in standard Base64.
    pub airgap_local_ai_ed25519_pub: Option<String>,
    /// Account commercial quotas.
    pub quotas: PlaneCQuotasV1,
}

/// Signed `.axlic` payload object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvelopePayloadV1 {
    /// Schema marker (`"axioma.entitlement.envelope.v1"`).
    pub schema: String,
    /// Envelope ULID.
    pub envelope_id: String,
    /// Strictly monotonic revision per `(accountId, planeAInstance.instanceId)`.
    pub envelope_seq: i64,
    /// Account ULID.
    pub account_id: String,
    /// RFC 3339 issue timestamp.
    pub issued_at: String,
    /// Plane A descriptor.
    pub plane_a_instance: PlaneAInstanceV1,
    /// Plane B descriptor.
    pub plane_b_regcontent: PlaneBRegcontentV1,
    /// Plane C descriptor.
    pub plane_c_tariffler: PlaneCTarifflerV1,
}

/// Complete `AxiomaEntitlementEnvelope v1` (`.axlic`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AxiomaEntitlementEnvelopeV1 {
    /// Envelope format version (`1`).
    pub envelope_version: u64,
    /// Signing key identifier (`axioma-lic-ed25519-YYYY-qN`).
    pub key_id: String,
    /// Signed 3-plane payload.
    pub payload: EnvelopePayloadV1,
    /// Detached Base64 `PureEdDSA Ed25519` signature over RFC 8785 JCS of `payload`.
    pub signature_ed25519: String,
}

/// Verified `.axlic` envelope with its canonical RFC 8785 JCS bytes and SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAxlicEnvelope {
    /// Parsed and schema-validated envelope.
    pub envelope: AxiomaEntitlementEnvelopeV1,
    /// Exact UTF-8 RFC 8785 JCS bytes of `payload` verified under Ed25519.
    pub payload_jcs_bytes: Vec<u8>,
    /// Lowercase hex SHA-256 of `payload_jcs_bytes`.
    pub payload_sha256_hex: String,
    /// Canonical RFC 8785 JCS string of the full envelope.
    pub envelope_jcs: String,
}
