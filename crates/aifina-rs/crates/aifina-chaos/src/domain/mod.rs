//! Domain contracts for `aifina-chaos` (`F01..F15`, integer SLOs, RFC 8785 JCS reports).

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Canonical chaos scenario identifier (`F01..F15`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ChaosScenarioId {
    /// F01: 20 concurrent shipments vs 1 advance via `ContractAdvisoryLock`.
    F01,
    /// F02: 10 full + 10 partial stornos vs `fin_storno_ceiling` (`I3`).
    F02,
    /// F03: Backdated entry vs `Hard Close` and `LateDocumentRouter`.
    F03,
    /// F04: Encrypted SQLite3MC WAL rollback of 8-leg entry.
    F04,
    /// F05: Corrupt `.atcp` / invalid CEL fail-closed guard.
    F05,
    /// F06: `LocalAuthorityAnchor` PITR rollback + DR promotion + idempotency key.
    F06,
    /// F07: `StorageSafetyGate` SMB/NFS/cloud-sync block + clone read-only mode.
    F07,
    /// F08: `PartnerStaffEpochCache` + `StaffEpochRevoker` `< 1000 ms` across 20 orgs.
    F08,
    /// F09: `IdempotencyCoordinator` + `StatementDedupEngine` on gateway TCP drop.
    F09,
    /// F10: `KillSwitchSnapshot` `< 5 ms`, completed replay preserved, in-doubt parked.
    F10,
    /// F11: Live Wasmtime `=51.0.1` trap `<= 15 ms` + `assert_bwrap_argv_hardened`.
    F11,
    /// F12: Migration checkpoint resume without dupes to 3-Gate `000.* === 0`.
    F12,
    /// F13: `TableMerkleVerifier` + `PlacementRouter` epoch CAS `<= 4000 ms`.
    F13,
    /// F14: Generic FinBridge `v2` quarantine + `Hard Close` block.
    F14,
    /// F15: `SpotlightingEncoder` + `FrozenPlanBounds` XPIA + `.xlsx` Zip-bomb `128 MiB`.
    F15,
}

const CODES: [&str; 15] = [
    "F01", "F02", "F03", "F04", "F05", "F06", "F07", "F08", "F09", "F10", "F11", "F12", "F13",
    "F14", "F15",
];

impl ChaosScenarioId {
    /// All 15 chaos scenarios in canonical order.
    pub const ALL: [Self; 15] = [
        Self::F01,
        Self::F02,
        Self::F03,
        Self::F04,
        Self::F05,
        Self::F06,
        Self::F07,
        Self::F08,
        Self::F09,
        Self::F10,
        Self::F11,
        Self::F12,
        Self::F13,
        Self::F14,
        Self::F15,
    ];

    /// Canonical scenario code (`"F01"`..`"F15"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        CODES[self as usize]
    }

    /// Parses a single scenario code (`F01`..`F15`).
    pub fn parse(raw: &str) -> Result<Self, ChaosError> {
        let up = raw.trim().to_ascii_uppercase();
        Self::ALL
            .into_iter()
            .find(|id| id.code() == up)
            .ok_or_else(|| ChaosError::InvalidScenario(raw.to_owned()))
    }

    /// Parses `"all"`, `"F01..F15"`, `"F01..=F15"`, or comma-separated codes.
    pub fn parse_selector(spec: &str) -> Result<Vec<Self>, ChaosError> {
        let s = spec.trim();
        if s.eq_ignore_ascii_case("all") {
            return Ok(Self::ALL.to_vec());
        }
        if let Some((a, b)) = s.split_once("..=").or_else(|| s.split_once("..")) {
            let (start, end) = (Self::parse(a)?, Self::parse(b)?);
            if start > end {
                return Err(ChaosError::InvalidScenario(spec.to_owned()));
            }
            return Ok(Self::ALL
                .into_iter()
                .filter(|&id| id >= start && id <= end)
                .collect());
        }
        let mut out = Vec::new();
        for part in s.split(',') {
            let id = Self::parse(part)?;
            if !out.contains(&id) {
                out.push(id);
            }
        }
        (!out.is_empty())
            .then_some(out)
            .ok_or_else(|| ChaosError::InvalidScenario(spec.to_owned()))
    }
}

/// Execution profile for chaos runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChaosRunMode {
    /// Fast in-process workspace-primitive run (`< 5 s`, no Docker).
    FastCore,
    /// Full qualification mode.
    FullQualification,
}

/// Strict integer SLO metrics (`0` floats).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChaosSloMetrics {
    /// Total elapsed wall time in ms.
    pub elapsed_ms: u64,
    /// Online cutover duration in ms (`<= 4000`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutover_ms: Option<u64>,
    /// Kill-switch activation latency in ms (`< 5`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub killswitch_ms: Option<u64>,
    /// Partner staff epoch revocation latency in ms (`< 1000`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staff_revoke_ms: Option<u64>,
    /// Malicious WASM trap duration in ms (`<= 15`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wasm_trap_ms: Option<u64>,
}

/// Single scenario verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChaosScenarioReport {
    /// Scenario code (`F01`..`F15`).
    pub scenario: String,
    /// Functional verdict.
    pub passed: bool,
    /// Integer SLO verdict.
    pub slo_ok: bool,
    /// Integer timing metrics.
    pub metrics: ChaosSloMetrics,
    /// Concise summary.
    pub detail: String,
}

/// Suite report canonicalizable to RFC 8785 JCS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChaosSuiteReport {
    /// Run mode.
    pub mode: ChaosRunMode,
    /// True iff all scenarios passed.
    pub passed: bool,
    /// Total scenarios executed.
    pub scenarios_run: usize,
    /// Total scenarios passed.
    pub scenarios_passed: usize,
    /// Ordered per-scenario reports.
    pub reports: Vec<ChaosScenarioReport>,
}

impl ChaosSuiteReport {
    /// Serializes this report as canonical RFC 8785 JCS JSON.
    pub fn to_jcs_string(&self) -> Result<String, ChaosError> {
        aifina_core::canonicalize_jcs_string(self)
            .map_err(|e| ChaosError::Serialization(e.to_string()))
    }
}

/// Structured chaos harness error.
#[derive(Debug, Error)]
pub enum ChaosError {
    /// Invalid CLI or scenario selector.
    #[error("invalid chaos scenario selector `{0}`")]
    InvalidScenario(String),
    /// Scenario assertion failed.
    #[error("chaos scenario {scenario} failed: {detail}")]
    ScenarioFailed {
        /// Scenario code.
        scenario: &'static str,
        /// Diagnostic detail.
        detail: String,
    },
    /// Integer SLO budget exceeded.
    #[error("chaos scenario {scenario} violated SLO {metric}: {observed_ms} ms > {limit_ms} ms")]
    SloViolated {
        /// Scenario code.
        scenario: &'static str,
        /// SLO metric name.
        metric: &'static str,
        /// Observed ms.
        observed_ms: u64,
        /// Limit ms.
        limit_ms: u64,
    },
    /// JCS serialization error.
    #[error("chaos JCS serialization error: {0}")]
    Serialization(String),
}
