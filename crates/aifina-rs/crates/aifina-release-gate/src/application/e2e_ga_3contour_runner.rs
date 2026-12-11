//! 3-contour GA acceptance matrix (`E2E-01..E2E-24`), `UiSchemaV2` parity, 3-OS sandbox matrix,
//! Thin UI structural guards, and `GaEvidenceManifest` assembly.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use aifina_core::{CustomRecordId, jcs_sha256_hex, scan_json_strict};
use aifina_parser_sandbox::bwrap_runner::assert_bwrap_argv_hardened;
use aifina_parser_sandbox::{
    ERR_SANDBOX_OS_UNSUPPORTED, IsolatedProcError, IsolatedProcSpec, TargetOs as HostOs,
    build_isolated_proc_bwrap_argv,
};
use aifina_ports::UiSchemaDocument;
use aifina_studio::domain::catalog_guard::CatalogGuard;
use aifina_studio::domain::schema_builder::{Column, FormSchema};
use aifina_wasm_host::{
    DeploymentProfile, MAX_HOOK_WASM_BYTES, WorkloadClass, validate_wasm_policy,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ReleaseGateError;
use crate::domain::{
    BinaryAbiAudit, DeployContour as C, EVIDENCE_MANIFEST_SCHEMA_VERSION, GaEvidenceManifest,
    GaPerfGateThresholds, QualificationBlockId as B, QualificationBlockStatus, ReleaseStage,
};
use crate::ports::ArtifactHasherPort;

/// Required exact number of canonical GA end-to-end scenarios.
pub const GA_E2E_SCENARIO_COUNT: usize = 24;

/// Single scenario entry in the 3-contour GA qualification matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct E2eScenarioSpec {
    /// Canonical identifier `E2E-01..E2E-24`.
    pub code: &'static str,
    /// Product-agnostic scenario title.
    pub title: &'static str,
    /// Target deployment contour.
    pub contour: C,
    /// Qualification block owning this check.
    pub block: B,
    /// Functional subsystem verified.
    pub area: &'static str,
}

const S: C = C::StandaloneDesktopMobile;
const L: C = C::LocalServerOnPrem;
const CL: C = C::CloudSaas;

const fn e(
    code: &'static str,
    contour: C,
    block: B,
    area: &'static str,
    title: &'static str,
) -> E2eScenarioSpec {
    E2eScenarioSpec {
        code,
        title,
        contour,
        block,
        area,
    }
}

/// Canonical 24-scenario GA qualification matrix spanning all 3 deployment contours.
pub const GA_E2E_MATRIX: [E2eScenarioSpec; GA_E2E_SCENARIO_COUNT] = [
    e("E2E-01", S, B::B2, "sqlite", "SQLite3MC vault"),
    e("E2E-02", S, B::B2, "ledger", "Offline posting"),
    e("E2E-03", S, B::B2, "ledger", "Period lock storno"),
    e("E2E-04", S, B::B2, "sqlite", "Encrypted backup"),
    e("E2E-05", S, B::B2, "studio", "Forms 2.0 T0 sync"),
    e("E2E-06", S, B::B2, "stock", "Docs & stock FIFO"),
    e("E2E-07", S, B::B2, "bridge", "WAL & suspend guard"),
    e("E2E-08", S, B::B3, "tax", "Signed .atcp & WASM"),
    e("E2E-09", L, B::B2, "api", "On-prem 9-barrier"),
    e("E2E-10", L, B::B2, "mig", "ModeMigration <= 4s"),
    e("E2E-11", L, B::B2, "web", "React UiSchemaV2"),
    e("E2E-12", L, B::B2, "bank", "Outbox & HumanProof"),
    e("E2E-13", L, B::B2, "render", "XLSX < 32M & PDF/A"),
    e("E2E-14", L, B::B2, "mig", ".afmig 3-gate recon"),
    e("E2E-15", L, B::B3, "config", "Industry workflows"),
    e("E2E-16", L, B::B5, "tuf", "TUF Slot A/B verify"),
    e("E2E-17", CL, B::B2, "pg", "FORCE RLS & PII"),
    e("E2E-18", CL, B::B2, "pg", "Odyssey & T13 lint"),
    e("E2E-19", CL, B::B2, "studio", "PublishGate < 100ms"),
    e("E2E-20", CL, B::B2, "reghub", "WASI & Kill-Switch"),
    e("E2E-21", CL, B::B2, "box", "3-OS Wasm & bwrap"),
    e("E2E-22", CL, B::B2, "embed", "Embed & bridges"),
    e("E2E-23", CL, B::B3, "mcp", "MCP XPIA & HITL"),
    e("E2E-24", CL, B::B4, "vopr", "VOPR Chaos H10>=90%"),
];

/// Verified coverage report for the 3-contour GA matrix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct E2eMatrixAudit {
    /// Total validated scenarios (`24`).
    pub total_scenarios: usize,
    /// Scenario count grouped by deployment contour.
    pub per_contour_counts: BTreeMap<C, usize>,
}

/// Verified `UiSchemaV2` parity report shared across Flutter Native and React 19 Web.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSchemaParityReport {
    /// Canonical schema identifier verified.
    pub schema_id: String,
    /// Lowercase SHA-256 hex digest of the canonical RFC 8785 JCS UI schema.
    pub schema_sha256: String,
    /// Whether the closed `CatalogGuard` (12 components / 31 edges) passed.
    pub catalog_guard_passed: bool,
}

/// Verified 3-OS Sandbox Matrix report (`Wasmtime =51.0.1` + Linux-only `bwrap --tmpfs /run`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxMatrixReport {
    /// Confirmed Wasmtime policy passed.
    pub wasm_policy_passed: bool,
    /// Confirmed hardened Linux `bwrap` argv passed `assert_bwrap_argv_hardened`.
    pub linux_bwrap_hardened: bool,
    /// Confirmed Windows & macOS fail closed with `ERR_SANDBOX_OS_UNSUPPORTED`.
    pub non_linux_fail_closed: bool,
}

fn e2e_err(msg: impl Into<String>) -> ReleaseGateError {
    ReleaseGateError::E2eMatrixFailed(msg.into())
}

/// Validates that `scenarios` covers exactly `E2E-01..E2E-24` across all 3 contours.
pub fn validate_e2e_matrix(
    scenarios: &[E2eScenarioSpec],
) -> Result<E2eMatrixAudit, ReleaseGateError> {
    if scenarios.len() != GA_E2E_SCENARIO_COUNT {
        return Err(e2e_err("scenario count must be 24"));
    }
    let mut seen = BTreeSet::new();
    let mut counts = BTreeMap::new();
    for (idx, item) in scenarios.iter().enumerate() {
        let exp = format!("E2E-{:02}", idx + 1);
        if item.code != exp || !seen.insert(item.code) || item.title.trim().is_empty() {
            return Err(e2e_err(format!("bad scenario `{}`", item.code)));
        }
        *counts.entry(item.contour).or_insert(0) += 1;
    }
    if C::ALL
        .iter()
        .any(|c| counts.get(c).copied().unwrap_or(0) == 0)
    {
        return Err(e2e_err("missing deployment contour"));
    }
    Ok(E2eMatrixAudit {
        total_scenarios: scenarios.len(),
        per_contour_counts: counts,
    })
}

/// Verifies `UiSchemaV2` parity through `aifina_studio`'s `CatalogGuard` and `FormSchema`.
pub fn verify_ui_schema_v2_parity(
    revision_id: CustomRecordId,
) -> Result<UiSchemaParityReport, ReleaseGateError> {
    let guard = CatalogGuard::from_schema().map_err(|e| e2e_err(format!("{e:?}")))?;
    let cols = [
        Column {
            key: "doc_number".into(),
            title: "Number".into(),
            kind: "text".into(),
        },
        Column {
            key: "total_amount".into(),
            title: "Total".into(),
            kind: "money".into(),
        },
    ];
    let id = "ga.document_editor";
    let bytes = FormSchema::new(id, revision_id, "docs.invoice")
        .title("GA Document Editor")
        .slot("doc.invoice.footer.summary")
        .field("doc_number", "/docNumber", "text", "Number")
        .field("total_amount", "/totalAmount", "money", "Total")
        .table("lines_grid", "docs.invoice.lines", &cols)
        .action("post_document", "Post", "docs.post")
        .build()
        .map_err(|e| e2e_err(format!("{e:?}")))?;
    scan_json_strict(&bytes).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    let val: Value =
        serde_json::from_slice(&bytes).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    let sha = jcs_sha256_hex(&val).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    let doc = UiSchemaDocument {
        form_key: id.into(),
        version: 1,
        schema_sha256: sha.clone(),
        schema_json: val,
    };
    guard
        .validate_document(&doc)
        .map_err(|e| e2e_err(format!("{e:?}")))?;
    guard
        .validate_renderer_document(&doc)
        .map_err(|e| e2e_err(e.detail))?;
    Ok(UiSchemaParityReport {
        schema_id: id.into(),
        schema_sha256: sha,
        catalog_guard_passed: true,
    })
}

/// Verifies the 3-OS Sandbox Matrix (`Wasmtime =51.0.1` + Linux `bwrap --tmpfs /run` + non-Linux fail-closed).
pub fn verify_3os_sandbox_matrix(
    wasm_sample: &[u8],
) -> Result<SandboxMatrixReport, ReleaseGateError> {
    let _ = (DeploymentProfile::CloudPod4vCpu, WorkloadClass::MicroHook);
    validate_wasm_policy(wasm_sample, MAX_HOOK_WASM_BYTES, true)
        .map_err(|e| e2e_err(e.to_string()))?;
    let spec = IsolatedProcSpec {
        module_id: "ga.sandbox.probe".into(),
        pkg_ro_dir: PathBuf::from("/opt/aifina/plugins/probe"),
        entry_bin: PathBuf::from("/app/worker"),
    };
    let argv =
        build_isolated_proc_bwrap_argv(HostOs::Linux, &spec).map_err(|e| e2e_err(e.to_string()))?;
    assert_bwrap_argv_hardened(&argv).map_err(e2e_err)?;
    let fail_closed = [HostOs::Windows, HostOs::MacOs].into_iter().all(|os| {
        matches!(
            build_isolated_proc_bwrap_argv(os, &spec),
            Err(IsolatedProcError::OsUnsupported { os: g, code })
                if g == os && code == ERR_SANDBOX_OS_UNSUPPORTED
        )
    });
    if !fail_closed {
        return Err(e2e_err(
            "non-Linux sandbox must return ERR_SANDBOX_OS_UNSUPPORTED",
        ));
    }
    Ok(SandboxMatrixReport {
        wasm_policy_passed: true,
        linux_bwrap_hardened: true,
        non_linux_fail_closed: true,
    })
}

/// Verifies Thin UI boundaries (`!apps/aifina-client/web`, native Flutter + React 19 Web present).
pub fn verify_thin_ui_guards(
    repo_root: &Path,
    hasher: &dyn ArtifactHasherPort,
) -> Result<(), ReleaseGateError> {
    if hasher.exists(&repo_root.join("apps/aifina-client/web")) {
        return Err(e2e_err("forbidden Flutter Web directory"));
    }
    if !hasher.exists(&repo_root.join("apps/aifina-client/pubspec.yaml"))
        || !hasher.exists(&repo_root.join("apps/aifina-web/package.json"))
    {
        return Err(e2e_err("thin UI roots missing"));
    }
    Ok(())
}

/// Assembles and validates a complete 6-block [`GaEvidenceManifest`].
pub fn assemble_ga_evidence_manifest(
    stage: ReleaseStage,
    candidate_sha: String,
    source_date_epoch: i64,
    blocks: BTreeMap<B, QualificationBlockStatus>,
    abi_audits: Vec<BinaryAbiAudit>,
    artifact_digests: BTreeMap<String, String>,
) -> Result<GaEvidenceManifest, ReleaseGateError> {
    let m = GaEvidenceManifest {
        schema_version: EVIDENCE_MANIFEST_SCHEMA_VERSION,
        stage,
        candidate_sha,
        source_date_epoch,
        blocks,
        perf_thresholds: GaPerfGateThresholds::ga_defaults(),
        abi_audits,
        artifact_digests,
    };
    m.validate_complete_blocks()?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHasher(BTreeSet<PathBuf>);
    impl ArtifactHasherPort for MockHasher {
        fn sha256_hex(&self, _: &Path) -> Result<String, ReleaseGateError> {
            Ok("0".repeat(64))
        }
        fn exists(&self, path: &Path) -> bool {
            self.0.contains(path)
        }
    }

    #[test]
    fn e2e_24_matrix_3contour_uischema_and_3os_sandbox_parity() -> Result<(), ReleaseGateError> {
        let audit = validate_e2e_matrix(&GA_E2E_MATRIX)?;
        assert_eq!(audit.total_scenarios, 24);
        assert!(
            C::ALL
                .iter()
                .all(|c| audit.per_contour_counts.get(c) == Some(&8))
        );
        assert!(validate_e2e_matrix(&GA_E2E_MATRIX[..23]).is_err());

        let rev: CustomRecordId = "cst_01J00000000000000000000001"
            .parse()
            .map_err(|e| e2e_err(format!("{e}")))?;
        let parity = verify_ui_schema_v2_parity(rev)?;
        assert!(parity.catalog_guard_passed && parity.schema_sha256.len() == 64);

        let wasm = [0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
        let sb = verify_3os_sandbox_matrix(&wasm)?;
        assert!(sb.wasm_policy_passed && sb.linux_bwrap_hardened && sb.non_linux_fail_closed);
        assert!(verify_3os_sandbox_matrix(b"not-wasm").is_err());

        let r = Path::new("/repo");
        let mut set = BTreeSet::from([
            r.join("apps/aifina-client/pubspec.yaml"),
            r.join("apps/aifina-web/package.json"),
        ]);
        verify_thin_ui_guards(r, &MockHasher(set.clone()))?;
        set.insert(r.join("apps/aifina-client/web"));
        assert!(verify_thin_ui_guards(r, &MockHasher(set)).is_err());
        Ok(())
    }
}
