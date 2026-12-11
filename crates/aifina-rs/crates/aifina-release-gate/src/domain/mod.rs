//! Pure domain model for GA release qualification evidence and integer performance gates.

use std::collections::BTreeMap;

use aifina_core::{canonicalize_jcs_bytes, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

use crate::ReleaseGateError;

/// Canonical evidence manifest schema version.
pub const EVIDENCE_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Execution stage of the GA acceptance pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseStage {
    /// Local or CI candidate build qualification.
    Candidate,
    /// Pre-merge release gate with read-only supervisor receipts.
    Premerge,
    /// Post-merge release qualification after fast-forward integration.
    Postmerge,
}

/// Supported AiFina 2.0 deployment contours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployContour {
    /// Offline-first Desktop & Mobile (SQLite3MC + native FRB v2).
    StandaloneDesktopMobile,
    /// Customer-hosted on-premise server (PG 19 + React 19 Web).
    LocalServerOnPrem,
    /// Multi-tenant Cloud SaaS (Odyssey + PG 19 FORCE RLS + React 19 Web).
    CloudSaas,
}

impl DeployContour {
    /// All three supported GA deployment contours.
    pub const ALL: [Self; 3] = [
        Self::StandaloneDesktopMobile,
        Self::LocalServerOnPrem,
        Self::CloudSaas,
    ];
}

/// Distribution target OS/ABI matrix covering all 5 OSes plus Linux glibc variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOs {
    /// Windows 10/11 `x86_64-pc-windows-msvc`.
    WindowsX64,
    /// macOS 12+ Universal (`arm64` + `x86_64`).
    MacOsUniversal,
    /// Linux `x86_64` baseline `GLIBC <= 2.28`.
    LinuxX64Glibc228,
    /// Linux `x86_64` modern `GLIBC <= 2.36`.
    LinuxX64Glibc236,
    /// iOS 15+ / iPadOS 16.2+ (`aarch64-apple-ios`).
    IosArm64,
    /// Android API 29+ (`arm64-v8a` / `x86_64`, 16 KiB ELF alignment).
    AndroidArm64,
}

/// Canonical six qualification blocks of the GA release acceptance harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum QualificationBlockId {
    /// Block 1: Anti-decay CI, Clean Core, boundaries, fmt/clippy/deny, Thin UI.
    B1,
    /// Block 2: 3-contour E2E-01..E2E-24, UiSchemaV2 parity, FORCE RLS, 3-OS sandbox.
    B2,
    /// Block 3: Corpus lock, 324 Golden, packs/ru+ae parity, L3 MCP, 440 JCS.
    B3,
    /// Block 4: VOPR 10k, Chaos F01..F15, H10 coverage >= 90%, Zero-Skip.
    B4,
    /// Block 5: Reproducible double-build, 5-OS ABI, SBOM/auditable, SLSA, TUF.
    B5,
    /// Block 6: 13-phase Git ancestor lineage (EXIT 62) + Double Review (EXIT 64).
    B6,
}

impl QualificationBlockId {
    /// All six qualification blocks in canonical order.
    pub const ALL: [Self; 6] = [Self::B1, Self::B2, Self::B3, Self::B4, Self::B5, Self::B6];
}

/// Pass/fail status summary for a single qualification block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QualificationBlockStatus {
    /// Block identifier (`B1..B6`).
    pub block: QualificationBlockId,
    /// Stable block label.
    pub name: String,
    /// Whether every check inside the block passed.
    pub passed: bool,
    /// Number of executed checks inside this block.
    pub check_count: u32,
    /// Concise status summary.
    pub summary: String,
}

/// Pure integer GA performance and quality gate thresholds (and observed samples).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GaPerfGateThresholds {
    /// Client cold start p95 strict upper bound in microseconds (`< 400_000`).
    pub cold_start_us: u64,
    /// 120 Hz grid frame time p99 inclusive upper bound in microseconds (`<= 8_330`).
    pub grid_120hz_us: u64,
    /// Synchronous `FormSession` T0 recompute strict upper bound in microseconds (`< 1_000`).
    pub form_t0_us: u64,
    /// 7-stage `PublishGatekeeper` strict upper bound in microseconds (`< 100_000`).
    pub publish_gate_us: u64,
    /// Online `ModeMigration` inclusive upper bound in milliseconds (`<= 4_000`).
    pub mode_migration_ms: u64,
    /// 4-barrier Kill-Switch strict upper bound in milliseconds (`< 5`).
    pub killswitch_ms: u64,
    /// Streaming 200k+ row XLSX peak RAM strict upper bound in MiB (`< 32`).
    pub xlsx_ram_mib: u32,
    /// Minimum H10 statutory coverage in basis points (`>= 9_000`).
    pub h10_min_bps: u32,
}

impl GaPerfGateThresholds {
    /// Normative M4 GA integer performance thresholds.
    #[must_use]
    pub const fn ga_defaults() -> Self {
        Self {
            cold_start_us: 400_000,
            grid_120hz_us: 8_330,
            form_t0_us: 1_000,
            publish_gate_us: 100_000,
            mode_migration_ms: 4_000,
            killswitch_ms: 5,
            xlsx_ram_mib: 32,
            h10_min_bps: 9_000,
        }
    }

    /// Evaluates observed integer GA measurements against `self` thresholds.
    pub fn evaluate(&self, m: &Self) -> Result<(), ReleaseGateError> {
        let ok = m.cold_start_us < self.cold_start_us
            && m.grid_120hz_us <= self.grid_120hz_us
            && m.form_t0_us < self.form_t0_us
            && m.publish_gate_us < self.publish_gate_us
            && m.mode_migration_ms <= self.mode_migration_ms
            && m.killswitch_ms < self.killswitch_ms
            && m.xlsx_ram_mib < self.xlsx_ram_mib
            && m.h10_min_bps >= self.h10_min_bps;
        if !ok {
            return Err(ReleaseGateError::EvidenceInvalid(
                "perf gate violated".into(),
            ));
        }
        Ok(())
    }
}

/// Audit result for a target OS binary ABI or signing gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinaryAbiAudit {
    /// Target OS/ABI evaluated.
    pub target_os: TargetOs,
    /// Audited binary or package identifier.
    pub artifact: String,
    /// Whether the ABI/signing gate passed.
    pub passed: bool,
    /// Diagnostic detail or verified invariant summary.
    pub detail: String,
}

/// Canonical RFC 8785 JCS release evidence manifest emitted by the GA acceptance gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GaEvidenceManifest {
    /// Manifest format version (`1`).
    pub schema_version: u32,
    /// Qualification stage (`candidate` | `premerge` | `postmerge`).
    pub stage: ReleaseStage,
    /// Lowercase 40-hex Git commit SHA of the qualified candidate.
    pub candidate_sha: String,
    /// Reproducible build timestamp (`SOURCE_DATE_EPOCH`).
    pub source_date_epoch: i64,
    /// Deterministic map of all six qualification blocks (`B1..B6`).
    pub blocks: BTreeMap<QualificationBlockId, QualificationBlockStatus>,
    /// Applied integer performance thresholds.
    pub perf_thresholds: GaPerfGateThresholds,
    /// Evaluated 5-OS ABI and signing audits.
    pub abi_audits: Vec<BinaryAbiAudit>,
    /// Deterministic map of artifact name -> lowercase SHA-256 hex digest.
    pub artifact_digests: BTreeMap<String, String>,
}

impl GaEvidenceManifest {
    /// Verifies that all six blocks `B1..B6` are present and marked `passed == true`.
    pub fn validate_complete_blocks(&self) -> Result<(), ReleaseGateError> {
        if self.schema_version != EVIDENCE_MANIFEST_SCHEMA_VERSION
            || !is_valid_git_sha40(&self.candidate_sha)
        {
            return Err(ReleaseGateError::EvidenceInvalid(
                "bad manifest header".into(),
            ));
        }
        for id in QualificationBlockId::ALL {
            if !self.blocks.get(&id).is_some_and(|s| s.passed) {
                return Err(ReleaseGateError::EvidenceInvalid(format!("{id:?} failed")));
            }
        }
        Ok(())
    }

    /// Serializes this manifest to canonical RFC 8785 JCS UTF-8 bytes via `aifina_core`.
    pub fn canonical_jcs_bytes(&self) -> Result<Vec<u8>, ReleaseGateError> {
        canonicalize_jcs_bytes(self).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))
    }

    /// Computes the canonical RFC 8785 JCS SHA-256 hex digest (`evidence_digest`).
    pub fn evidence_digest_sha256(&self) -> Result<String, ReleaseGateError> {
        jcs_sha256_hex(self).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))
    }
}

/// Returns `true` when `sha` is exactly 40 lowercase ASCII hex characters.
#[must_use]
pub fn is_valid_git_sha40(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EXIT_ANCESTOR_BROKEN, EXIT_AUTHOR_HISTORY_COLLISION, EXIT_CANARY_SILENT_FAILURE,
        EXIT_GATE_FAILED, EXIT_ZERO_SKIP_VIOLATION,
    };

    fn mk_block(block: QualificationBlockId) -> (QualificationBlockId, QualificationBlockStatus) {
        let s = QualificationBlockStatus {
            block,
            name: format!("b_{block:?}"),
            passed: true,
            check_count: 4,
            summary: "ok".into(),
        };
        (block, s)
    }

    #[test]
    fn ga_manifest_jcs_perf_thresholds_and_exit_codes() -> Result<(), ReleaseGateError> {
        let mut m = GaEvidenceManifest {
            schema_version: EVIDENCE_MANIFEST_SCHEMA_VERSION,
            stage: ReleaseStage::Candidate,
            candidate_sha: "0123456789abcdef0123456789abcdef01234567".into(),
            source_date_epoch: 1_765_000_000,
            blocks: QualificationBlockId::ALL
                .into_iter()
                .map(mk_block)
                .collect(),
            perf_thresholds: GaPerfGateThresholds::ga_defaults(),
            abi_audits: vec![],
            artifact_digests: BTreeMap::from([("aifina-server".into(), "a".repeat(64))]),
        };
        m.validate_complete_blocks()?;
        assert!(!m.canonical_jcs_bytes()?.is_empty());
        let d1 = m.evidence_digest_sha256()?;
        m.source_date_epoch += 1;
        assert_ne!(d1, m.evidence_digest_sha256()?);
        m.blocks.remove(&QualificationBlockId::B6);
        assert!(m.validate_complete_blocks().is_err());

        let t = GaPerfGateThresholds::ga_defaults();
        let mut ok = t;
        (ok.cold_start_us, ok.form_t0_us, ok.publish_gate_us) = (399_999, 999, 99_999);
        (ok.killswitch_ms, ok.xlsx_ram_mib) = (4, 31);
        t.evaluate(&ok)?;
        for mut bad in [ok, ok, ok] {
            if bad.cold_start_us < 400_000 {
                bad.cold_start_us = 400_000;
            }
            assert!(t.evaluate(&bad).is_err());
        }
        let mut b2 = ok;
        b2.killswitch_ms = 5;
        assert!(t.evaluate(&b2).is_err());
        b2.killswitch_ms = 4;
        b2.h10_min_bps = 8_999;
        assert!(t.evaluate(&b2).is_err());

        assert_eq!(EXIT_CANARY_SILENT_FAILURE, 11);
        assert_eq!(EXIT_ZERO_SKIP_VIOLATION, 12);
        assert_eq!(EXIT_ANCESTOR_BROKEN, 62);
        assert_eq!(EXIT_AUTHOR_HISTORY_COLLISION, 64);
        assert_eq!(EXIT_GATE_FAILED, 1);
        use ReleaseGateError as E;
        let repro = E::ReproMismatch {
            artifact: "a".into(),
            sha_a: "0".repeat(64),
            sha_b: "1".repeat(64),
        };
        let cases = [
            (E::CanaryFailed("x".into()), 11, "canary_failed"),
            (E::ZeroSkipViolated("x".into()), 12, "zero_skip_violated"),
            (E::AncestorBroken("x".into()), 62, "ancestor_broken"),
            (
                E::AuthorHistoryCollision("x".into()),
                64,
                "author_history_collision",
            ),
            (repro, 1, "repro_mismatch"),
        ];
        for (err, code, slug) in cases {
            let urn = format!("urn:aifina:problem:release:{slug}");
            assert_eq!((err.exit_code(), err.problem_type()), (code, urn.clone()));
            assert_eq!(err.to_problem_details().problem_type, urn);
        }
        Ok(())
    }
}
