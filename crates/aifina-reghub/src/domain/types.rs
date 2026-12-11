//! Domain types for `RegHub` marketplace, 8-axis `CompatGate`, and 4-barrier Kill-Switch.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32};

use aifina_core::{OrgId, PrefixedUlid};

/// Error code when a `third_party` package attempts Module Federation 2.0.
pub const ERR_MF_THIRD_PARTY_FORBIDDEN: &str = "ERR_MF_THIRD_PARTY_FORBIDDEN";
/// Error code when `third_party_isolated_proc` is requested on Windows or macOS.
pub const ERR_SANDBOX_OS_UNSUPPORTED: &str = "ERR_SANDBOX_OS_UNSUPPORTED";
/// DB trigger error code when `axioma.module_epochs` lags `plg_module_epoch`.
pub const ERR_PLG_MODULE_EPOCH_STALE: &str = "ERR_PLG_MODULE_EPOCH_STALE";
/// Shared atomic runtime state: active execution.
pub const FLAG_ACTIVE: u8 = 0;
/// Shared atomic runtime state: graceful drain (`ADMIN_PARK` / `COMPAT_GATE`).
pub const FLAG_DRAINING: u8 = 1;
/// Shared atomic runtime state: immediate hard revocation (`SECURITY_REVOKED`).
pub const FLAG_HARD_REVOKED: u8 = 2;

macro_rules! sql_enum {
    ($doc:literal, $ty:ident { $($vdoc:literal $var:ident => $lit:literal),+ $(,)? }) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $ty { $(#[doc = $vdoc] $var),+ }
        impl $ty {
            /// Canonical SQL enum value.
            #[must_use]
            pub const fn as_str(self) -> &'static str { match self { $(Self::$var => $lit),+ } }
        }
    };
}

sql_enum!("Package provenance tier.", PackageTier {
    "First-party configuration." FirstParty => "first_party",
    "Third-party marketplace package." ThirdParty => "third_party",
});
sql_enum!("Execution sandbox kind.", SandboxKind {
    "Cross-platform Wasmtime WASI 0.2 sandbox." ThirdPartyWasm => "third_party_wasm",
    "Linux-only bwrap isolated process sandbox." ThirdPartyIsolatedProc => "third_party_isolated_proc",
});
sql_enum!("UI isolation boundary.", UiIsolationMode {
    "Managed Forms 2.0 schema." ManagedFormsV2 => "managed_forms_v2",
    "SEP-1865 iframe / WebView slot." Sep1865IframeWebview => "sep1865_iframe_webview",
    "Module Federation 2.0 (1st-party only)." FirstPartyMf2 => "first_party_mf2",
});
sql_enum!("Release lifecycle status.", ReleaseStatus {
    "Submitted awaiting Stage A." Submitted => "SUBMITTED",
    "Passed Stage A awaiting Stage B." StageAPassed => "STAGE_A_PASSED",
    "Published in TUF targets." Published => "PUBLISHED",
    "Permanently revoked." SecurityRevoked => "SECURITY_REVOKED",
});
sql_enum!("Kill-Switch trip reason.", KillReason {
    "Sticky emergency revocation." SecurityRevoked => "SECURITY_REVOKED",
    "Compatibility gate mismatch." CompatGate => "COMPAT_GATE",
    "Administrative park." AdminPark => "ADMIN_PARK",
});
sql_enum!("Authoritative `plg_module_epoch` state.", ModuleEpochState {
    "Active execution allowed." Active => "ACTIVE",
    "Gracefully parked." Parked => "PARKED",
    "Permanently revoked." SecurityRevoked => "SECURITY_REVOKED",
});
sql_enum!("External step state in `work_step_log`.", WorkStepState {
    "Planned, not yet sent." Prepared => "PREPARED",
    "Sent externally, unacked." Sent => "SENT",
    "Externally acknowledged." Acked => "ACKED",
    "Unstarted step parked." ParkedByKillSwitch => "PARKED_BY_KILL_SWITCH",
    "Interrupted SENT awaiting reconciliation." ParkedInDoubt => "PARKED_IN_DOUBT",
});

impl KillReason {
    /// Returns `true` when callers may retry with `Retry-After`.
    #[must_use]
    pub const fn is_retryable(self) -> bool {
        !matches!(self, Self::SecurityRevoked)
    }
    /// Parses a persisted DB `plg_module_epoch.reason` token.
    #[must_use]
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "SECURITY_REVOKED" => Some(Self::SecurityRevoked),
            "COMPAT_GATE" => Some(Self::CompatGate),
            "ADMIN_PARK" => Some(Self::AdminPark),
            _ => None,
        }
    }
}

impl ModuleEpochState {
    /// Parses a persisted DB `plg_module_epoch.state` token.
    #[must_use]
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "ACTIVE" => Self::Active,
            "SECURITY_REVOKED" => Self::SecurityRevoked,
            _ => Self::Parked,
        }
    }
}

/// Target host OS for the 3-OS Sandbox Matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    /// Linux host (`third_party_wasm` and `third_party_isolated_proc`).
    Linux,
    /// Windows host (`third_party_wasm` only).
    Windows,
    /// macOS host (`third_party_wasm` only).
    MacOs,
}

/// Exact 8 compatibility axes enforced by Stage A/B moderation (`CompatGate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatGateAxes {
    /// Axis 1: Core SDK SemVer requirement.
    pub sdk_semver_req: String,
    /// Axis 2: WIT world contract version (`aifina:<pkg>@<ver>`).
    pub wit_world_version: String,
    /// Axis 3: WASI ABI version (strictly `"0.2"`).
    pub wasi_version: String,
    /// Axis 4: Build toolchain (`componentize-js` / `componentize-py` banned).
    pub toolchain: String,
    /// Axis 5: Target host OS.
    pub target_os: TargetOs,
    /// Axis 6: Linear memory ceiling in bytes (`<= 64 MiB`).
    pub max_linear_memory_bytes: u64,
    /// Axis 7: Deterministic fuel ceiling (`1..=200_000_000`).
    pub max_fuel_budget: u64,
    /// Axis 8: Narrow capability scopes (`1..=32`).
    pub declared_scopes: Vec<String>,
}

/// Per-module Kill-Switch slot inside the `ArcSwap` snapshot.
#[derive(Debug, Clone)]
pub enum PluginSlotState {
    /// Active module slot serving requests.
    Active {
        /// Monotonic per-module `plg_module_epoch.generation`.
        generation: u64,
        /// Verified SHA-256 digest of `.afpkg`.
        artifact_sha256: [u8; 32],
        /// Shared Barrier-3 runtime flag.
        runtime_flag: Arc<AtomicU8>,
        /// Active in-flight invocation counter.
        in_flight: Arc<AtomicU32>,
    },
    /// Parked or revoked slot preserving `runtime_flag` and `in_flight`.
    ParkedByKillSwitch {
        /// Monotonic per-module generation after `trip()`.
        generation: u64,
        /// Effective non-downgradeable kill reason.
        reason: KillReason,
        /// Shared Barrier-3 runtime flag.
        runtime_flag: Arc<AtomicU8>,
        /// Active in-flight counter.
        in_flight: Arc<AtomicU32>,
    },
}

/// Outcome returned by `FourBarrierKillSwitchCoordinator::trip`.
#[derive(Debug, Clone)]
pub struct TripOutcome {
    /// New monotonic per-module `plg_module_epoch.generation`.
    pub generation: u64,
    /// Effective kill reason (`SecurityRevoked` is sticky).
    pub effective_reason: KillReason,
    /// Shared in-flight counter polled by `is_drained`.
    pub in_flight: Arc<AtomicU32>,
}

/// Persisted `reghub_package_release` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageReleaseRecord {
    /// Release ULID.
    pub release_id: PrefixedUlid,
    /// Catalog package ULID.
    pub package_id: PrefixedUlid,
    /// SemVer string.
    pub version: String,
    /// Package tier.
    pub tier: PackageTier,
    /// Sandbox kind.
    pub sandbox_kind: SandboxKind,
    /// UI isolation mode.
    pub ui_isolation_mode: UiIsolationMode,
    /// Release lifecycle status.
    pub status: ReleaseStatus,
    /// 64-char hex SHA-256.
    pub afpkg_sha256: String,
    /// Creation timestamp (Unix ms).
    pub created_at_ms: i64,
}

/// Persisted `plg_module_epoch` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleEpochRecord {
    /// Module identifier.
    pub module_id: String,
    /// Monotonic generation (`>= 1`).
    pub generation: u64,
    /// Lifecycle state.
    pub state: ModuleEpochState,
    /// Last kill reason.
    pub reason: Option<KillReason>,
    /// Update timestamp (Unix ms).
    pub updated_at_ms: i64,
}

/// Persisted `work_step_log` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkStepRecord {
    /// Job ULID.
    pub job_id: PrefixedUlid,
    /// Step sequence number.
    pub step_no: i64,
    /// Organization ULID.
    pub org_id: OrgId,
    /// Module identifier.
    pub module_id: String,
    /// Per-org outbound idempotency key.
    pub outbound_idem_key: String,
    /// 64-char origin release SHA-256.
    pub payload_origin_release_sha: String,
    /// Step state.
    pub state: WorkStepState,
    /// Attempt count (frozen while parked).
    pub attempt_count: i64,
    /// Last update timestamp (Unix ms).
    pub updated_at_ms: i64,
}

/// Counts of steps parked during a Barrier-4 sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkStepParkSummary {
    /// `PREPARED -> PARKED_BY_KILL_SWITCH`.
    pub parked_prepared: u64,
    /// `SENT -> PARKED_IN_DOUBT`.
    pub parked_in_doubt: u64,
}
