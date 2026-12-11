//! Stage A/B `.afpkg` moderation enforcing 8-axis `CompatGate`, `ERR_MF_THIRD_PARTY_FORBIDDEN`,
//! WASI 0.2 `p2`-only policy, toolchain bans, and 3-OS Sandbox Matrix (`ERR_SANDBOX_OS_UNSUPPORTED`).

use semver::{Version, VersionReq};
use thiserror::Error;

use crate::domain::types::{
    CompatGateAxes, ERR_MF_THIRD_PARTY_FORBIDDEN, ERR_SANDBOX_OS_UNSUPPORTED, PackageTier,
    ReleaseStatus, SandboxKind, TargetOs, UiIsolationMode,
};

/// Hard linear memory ceiling (`64 MiB`).
pub const MAX_COMPAT_MEMORY_BYTES: u64 = 64 * 1024 * 1024;
/// Hard fuel ceiling (`200M`).
pub const MAX_COMPAT_FUEL_BUDGET: u64 = 200_000_000;
/// Maximum capability scopes declared per release.
pub const MAX_DECLARED_SCOPES: usize = 32;
/// Required SEP-1865 bridge protocol version.
pub const REQUIRED_SEP1865_VERSION: &str = "2026-01-26";

/// Package release submission manifest inspected by Stage A and Stage B moderation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfpkgManifest {
    /// Canonical module identifier.
    pub module_id: String,
    /// Release semantic version string.
    pub version: String,
    /// Package provenance tier.
    pub tier: PackageTier,
    /// Execution sandbox kind.
    pub sandbox_kind: SandboxKind,
    /// UI isolation mode.
    pub ui_isolation_mode: UiIsolationMode,
    /// 8-axis `CompatGate` specification.
    pub compat: CompatGateAxes,
    /// 64-char lowercase hex SHA-256 of `.afpkg`.
    pub afpkg_sha256: String,
    /// Static WASM import list extracted by `wasmparser`.
    pub wasm_imports: Vec<String>,
    /// Declared SEP-1865 protocol version for isolated views.
    pub sep1865_protocol_version: Option<String>,
}

/// Deterministic Stage A scan result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageAReport {
    /// Checked module identifier.
    pub module_id: String,
    /// Parsed release SemVer.
    pub version: Version,
    /// Number of `CompatGate` axes passed (strictly `8`).
    pub compat_axes_passed: u8,
}

/// Fail-closed moderation rejections.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ModerationError {
    /// `third_party` attempted Module Federation 2.0.
    #[error("{ERR_MF_THIRD_PARTY_FORBIDDEN}: third_party cannot use first_party_mf2")]
    ThirdPartyMf2Forbidden,
    /// Unsupported WASI version (WASI 0/1 banned).
    #[error("unsupported WASI version `{0}`")]
    UnsupportedWasiVersion(String),
    /// Banned guest toolchain (`componentize-js` / `componentize-py`).
    #[error("banned toolchain `{0}`")]
    BannedToolchain(String),
    /// `third_party_isolated_proc` requested on Windows or macOS.
    #[error("{ERR_SANDBOX_OS_UNSUPPORTED}: isolated_proc unsupported on {0:?}")]
    SandboxOsUnsupported(TargetOs),
    /// `CompatGate` axis failed validation.
    #[error("compat gate `{axis}` rejected: {detail}")]
    CompatGateViolation {
        /// Axis name.
        axis: &'static str,
        /// Failure detail.
        detail: String,
    },
    /// Forbidden WASM/WASI host import.
    #[error("forbidden WASM import `{0}`")]
    ForbiddenWasmImport(String),
    /// Invalid digest, SemVer, or Stage B metadata.
    #[error("invalid manifest: {0}")]
    InvalidManifest(String),
}

/// Stage A (automated static/compat scan) + Stage B (UI contract & approval) pipeline.
#[derive(Debug, Default, Clone, Copy)]
pub struct AfpkgModerationPipeline;

impl AfpkgModerationPipeline {
    /// Validates provenance, SHA-256, WASI imports, and all 8 `CompatGate` axes.
    pub fn validate_stage_a(
        &self,
        m: &AfpkgManifest,
        sdk: &Version,
    ) -> Result<StageAReport, ModerationError> {
        let cg = |axis, detail: String| ModerationError::CompatGateViolation { axis, detail };
        let inv = |s: &str| ModerationError::InvalidManifest(s.into());
        if m.module_id.trim().is_empty() {
            return Err(inv("empty module_id"));
        }
        let version = Version::parse(&m.version).map_err(|e| inv(&e.to_string()))?;
        if m.afpkg_sha256.len() != 64
            || !m
                .afpkg_sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(inv("bad afpkg_sha256"));
        }
        if m.tier == PackageTier::ThirdParty
            && m.ui_isolation_mode == UiIsolationMode::FirstPartyMf2
        {
            return Err(ModerationError::ThirdPartyMf2Forbidden);
        }
        let c = &m.compat;
        let req = VersionReq::parse(&c.sdk_semver_req)
            .map_err(|e| cg("sdk_semver_req", e.to_string()))?;
        if !req.matches(sdk) {
            return Err(cg("sdk_semver_req", format!("{sdk} fails `{req}`")));
        }
        if !c.wit_world_version.starts_with("aifina:") || !c.wit_world_version.contains('@') {
            return Err(cg("wit_world_version", c.wit_world_version.clone()));
        }
        if !matches!(
            c.wasi_version.trim().to_ascii_lowercase().as_str(),
            "0.2" | "wasi-0.2" | "p2"
        ) {
            return Err(ModerationError::UnsupportedWasiVersion(
                c.wasi_version.clone(),
            ));
        }
        let tc = c.toolchain.trim().to_ascii_lowercase();
        if tc.is_empty() || tc.contains("componentize-js") || tc.contains("componentize-py") {
            return Err(ModerationError::BannedToolchain(c.toolchain.clone()));
        }
        if m.sandbox_kind == SandboxKind::ThirdPartyIsolatedProc && c.target_os != TargetOs::Linux {
            return Err(ModerationError::SandboxOsUnsupported(c.target_os));
        }
        if c.max_linear_memory_bytes == 0 || c.max_linear_memory_bytes > MAX_COMPAT_MEMORY_BYTES {
            return Err(cg(
                "max_linear_memory_bytes",
                c.max_linear_memory_bytes.to_string(),
            ));
        }
        if c.max_fuel_budget == 0 || c.max_fuel_budget > MAX_COMPAT_FUEL_BUDGET {
            return Err(cg("max_fuel_budget", c.max_fuel_budget.to_string()));
        }
        if c.declared_scopes.is_empty()
            || c.declared_scopes.len() > MAX_DECLARED_SCOPES
            || !c.declared_scopes.iter().all(|s| is_valid_scope(s))
        {
            return Err(cg("declared_scopes", "invalid or empty scopes".into()));
        }
        for imp in &m.wasm_imports {
            let l = imp.to_ascii_lowercase();
            if ["wasi_snapshot_preview1", "wasi_unstable"]
                .iter()
                .any(|b| l.contains(b))
                || [
                    "wasi:filesystem/",
                    "wasi:sockets/",
                    "wasi:http/",
                    "wasi:cli/",
                ]
                .iter()
                .any(|p| l.starts_with(p))
            {
                return Err(ModerationError::ForbiddenWasmImport(imp.clone()));
            }
        }
        Ok(StageAReport {
            module_id: m.module_id.clone(),
            version,
            compat_axes_passed: 8,
        })
    }

    /// Validates Stage B UI isolation manifest and reviewer approval.
    pub fn validate_stage_b(
        &self,
        m: &AfpkgManifest,
        sa: &StageAReport,
        ok: bool,
    ) -> Result<ReleaseStatus, ModerationError> {
        if sa.compat_axes_passed != 8 || sa.module_id != m.module_id {
            return Err(ModerationError::InvalidManifest("stage A mismatch".into()));
        }
        if m.ui_isolation_mode == UiIsolationMode::Sep1865IframeWebview
            && m.sep1865_protocol_version.as_deref() != Some(REQUIRED_SEP1865_VERSION)
        {
            return Err(ModerationError::InvalidManifest(
                "SEP-1865 requires 2026-01-26".into(),
            ));
        }
        Ok(if ok {
            ReleaseStatus::Published
        } else {
            ReleaseStatus::StageAPassed
        })
    }
}

fn is_valid_scope(scope: &str) -> bool {
    let mut p = scope.split(':');
    matches!((p.next(), p.next(), p.next(), p.next()),
        (Some(a), Some(b), Some("read" | "write_draft" | "execute"), None)
        if !a.is_empty() && a.bytes().all(|x| x.is_ascii_lowercase())
        && !b.is_empty() && b.bytes().all(|x| x.is_ascii_lowercase() || x == b'_'))
}
