//! Storage tier state machine, promotion descriptor, and synchronous `DualWriteStorageRouter`.

use aifina_core::{CurrencyCode, PrefixedUlid, ProblemDetails, canonicalize_jcs_string};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::application::custom_report_compiler::{CustomReport, ReportStorageRoute};
use crate::promote::PromoteStoragePort;
use crate::promote::cutover_verifier::bad_req;

/// Active storage tier (`zero_ddl_cst -> dual_write_promoting -> plugin_physical`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageTier {
    /// Zero-DDL `cst_*` storage.
    ZeroDdlCst,
    /// Online Phase 1/2 dual-write (`read_from = cst`).
    DualWritePromoting,
    /// Promoted physical `plg_<short>_<uid8>` table.
    PluginPhysical,
}
impl StorageTier {
    /// Canonical SQL label matching `ext_physical_name_map.storage_tier`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroDdlCst => "zero_ddl_cst",
            Self::DualWritePromoting => "dual_write_promoting",
            Self::PluginPhysical => "plugin_physical",
        }
    }
}

/// Active read source (`cst` before cutover, `plg` after Phase 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadFrom {
    /// Read from `cst_*`.
    Cst,
    /// Read from `plg_<short>_<uid8>`.
    Plg,
}
impl ReadFrom {
    /// Canonical SQL label matching `studio_promote_run.read_from`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cst => "cst",
            Self::Plg => "plg",
        }
    }
}

/// Lifecycle state persisted in `studio_promote_run.state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PromotionPhase {
    /// Phase 1: expand `plg_*`, dual-write on, reads stay on `cst`.
    Phase1ExpandDualWrite,
    /// Phase 2: cursor backfill finished to watermark.
    Phase2BackfillVerified,
    /// Phase 3: triple parity verified, reads switched to `plg`.
    Phase3CutoverComplete,
    /// Emergency `< 10 ms` rollback to `zero_ddl_cst`.
    RolledBack,
}
impl PromotionPhase {
    /// Canonical SQL label matching `studio_promote_run.state`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Phase1ExpandDualWrite => "PHASE1_EXPAND_DUAL_WRITE",
            Self::Phase2BackfillVerified => "PHASE2_BACKFILL_VERIFIED",
            Self::Phase3CutoverComplete => "PHASE3_CUTOVER_COMPLETE",
            Self::RolledBack => "ROLLED_BACK",
        }
    }
}

/// Operational descriptor stored in `studio_promote_run` (keeps `axioma.ir.keys.v2` schema pure).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionDescriptor {
    /// Run ULID (`cst_01J...`).
    pub run_id: String,
    /// Tenant organization ULID (`org_01J...`).
    pub org_id: String,
    /// Studio sandbox branch flag.
    pub is_sandbox: bool,
    /// Owning module key.
    pub module_key: String,
    /// Fully qualified entity key (`<module_key>.<logical_key>`).
    pub entity_key: String,
    /// Immutable UUIDv7 IR identity.
    pub ir_uid: String,
    /// Deterministic promoted physical table name (`plg_<short>_<uid8>`).
    pub physical_table_name: String,
    /// Strictly positive module epoch enforced by `plg_module_epoch`.
    pub promotion_epoch: i64,
    /// Current phase.
    pub phase: PromotionPhase,
    /// Source tier.
    pub from_tier: StorageTier,
    /// Target tier.
    pub to_tier: StorageTier,
    /// Active read source (`cst` vs `plg`).
    pub read_from: ReadFrom,
    /// Last backfilled `PrefixedUlid` watermark.
    pub backfill_watermark_id: Option<String>,
    /// 32-byte `XOR-SHA256` digest of `cst_*`.
    pub xor_sha256_cst: [u8; 32],
    /// 32-byte `XOR-SHA256` digest of `plg_*`.
    pub xor_sha256_plg: [u8; 32],
    /// Pre-cutover digest snapshot.
    pub pre_cutover_xor_sha256: Option<[u8; 32]>,
    /// Post-cutover digest snapshot.
    pub post_cutover_xor_sha256: Option<[u8; 32]>,
    /// Start timestamp (Unix epoch ms).
    pub started_at_ms: i64,
    /// Cutover timestamp (Unix epoch ms).
    pub cutover_at_ms: Option<i64>,
}

/// Canonical row transferred 1:1 preserving its `PrefixedUlid` (`INV-PROMOTE-ULID`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotedRowPayload {
    /// Original immutable `PrefixedUlid`, preserved byte-for-byte.
    pub id: String,
    /// Fully qualified entity key (`<module>.<entity>`).
    pub entity_key: String,
    /// Exact integer monetary minor units (`i64`, `0` float).
    pub amount_minor: i64,
    /// ISO 4217 uppercase currency code.
    pub currency: String,
    /// Canonical RFC 8785 JCS JSON payload.
    pub data_jcs: String,
    /// Last mutation timestamp (Unix epoch ms).
    pub updated_at_ms: i64,
}

/// Synchronous Dual-Write and transparent read router for Phase 1..3 promotion.
#[derive(Clone, Copy, Debug, Default)]
pub struct DualWriteStorageRouter;
impl DualWriteStorageRouter {
    /// Resolves active read route (`ZeroDdlCst` until Phase 3 switches `read_from = Plg`).
    #[must_use]
    pub fn route_read(desc: &PromotionDescriptor) -> ReportStorageRoute {
        let plg =
            desc.phase == PromotionPhase::Phase3CutoverComplete && desc.read_from == ReadFrom::Plg;
        CustomReport::route_for_state(
            &desc.entity_key,
            Some(&desc.physical_table_name),
            plg,
            desc.promotion_epoch,
        )
    }
    /// Validates `PrefixedUlid`, currency, and RFC 8785 JCS before synchronous Dual-Write.
    pub fn write_record<S: PromoteStoragePort>(
        &self,
        store: &mut S,
        desc: &PromotionDescriptor,
        row: &PromotedRowPayload,
    ) -> Result<(), ProblemDetails> {
        PrefixedUlid::parse(&row.id).map_err(|e| {
            bad_req(
                "aifina.promote.invalid_prefixed_ulid",
                e,
                "Preserve canonical PrefixedUlid.",
            )
        })?;
        CurrencyCode::parse(&row.currency).map_err(|e| {
            bad_req(
                "aifina.promote.invalid_currency",
                e,
                "Use ISO 4217 currency.",
            )
        })?;
        let val: Value = serde_json::from_str(&row.data_jcs)
            .map_err(|e| bad_req("aifina.promote.invalid_row_json", e, "Valid JSON required."))?;
        let data_jcs = canonicalize_jcs_string(&val).map_err(|e| {
            bad_req(
                "aifina.promote.jcs_canonicalization_failed",
                e,
                "Use valid JCS without floats.",
            )
        })?;
        store.dual_write_record(
            desc,
            &PromotedRowPayload {
                data_jcs,
                ..row.clone()
            },
        )
    }
}
