//! CLI binary `aifina-release-gate` (`e2e-matrix`, `verify-repro`, `audit-sbom`,
//! `attest-slsa`, `verify-ancestor`, `verify-double-review`).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::process::ExitCode;

use aifina_core::{CustomRecordId, scan_json_strict};
use aifina_release_gate::adapters::os_and_git::{
    FsArtifactHasher, FsSupervisorReceiptsReader, GitCliLineageAdapter, publish_jcs_atomic,
};
use aifina_release_gate::application::{
    ancestor_and_double_review_verifier as drv, e2e_ga_3contour_runner as e2e,
    oci_reproducible_builder as oci, sbom_and_license_auditor as sbom,
    slsa_provenance_attester as slsa,
};
use aifina_release_gate::domain::ReleaseStage;
use aifina_release_gate::{EXIT_INVALID_CLI_OR_DAG, ReleaseGateError};
use ed25519_dalek::SigningKey;
use serde::de::DeserializeOwned;
use serde_json::json;

const MINIMAL_WASM: [u8; 8] = [0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
type Flags = BTreeMap<String, String>;

enum CliErr {
    Usage,
    Gate(ReleaseGateError),
}
impl From<ReleaseGateError> for CliErr {
    fn from(e: ReleaseGateError) -> Self {
        Self::Gate(e)
    }
}

#[cfg(not(test))]
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(u8::try_from(run_cli(&args).clamp(0, 255)).unwrap_or(1))
}

fn parse_flags(args: &[String]) -> Result<Flags, CliErr> {
    let (mut map, mut i) = (BTreeMap::new(), 0);
    while i < args.len() {
        let rest = args[i].strip_prefix("--").ok_or(CliErr::Usage)?;
        if let Some((k, v)) = rest.split_once('=') {
            map.insert(k.to_owned(), v.to_owned());
            i += 1;
        } else {
            let v = args.get(i + 1).ok_or(CliErr::Usage)?;
            map.insert(rest.to_owned(), v.clone());
            i += 2;
        }
    }
    Ok(map)
}

fn req<'a>(f: &'a Flags, k: &str) -> Result<&'a str, CliErr> {
    f.get(k)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(CliErr::Usage)
}
fn read_s(p: &str) -> Result<String, CliErr> {
    fs::read_to_string(p).map_err(|e| ReleaseGateError::PortFailed(format!("{p}: {e}")).into())
}
fn read_json<T: DeserializeOwned>(p: &str) -> Result<T, CliErr> {
    let raw = read_s(p)?;
    scan_json_strict(raw.as_bytes()).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    serde_json::from_str(&raw).map_err(|e| ReleaseGateError::EvidenceInvalid(e.to_string()).into())
}
fn epoch(f: &Flags) -> Result<i64, CliErr> {
    match f.get("source-date-epoch") {
        Some(s) => s.parse().map_err(|_| CliErr::Usage),
        None => Ok(oci::DEFAULT_SOURCE_DATE_EPOCH),
    }
}

fn dispatch(cmd: &str, f: &Flags) -> Result<(), CliErr> {
    match cmd {
        "e2e-matrix" => {
            let m = e2e::validate_e2e_matrix(&e2e::GA_E2E_MATRIX)?;
            let rev: CustomRecordId = "cst_01J00000000000000000000001"
                .parse()
                .map_err(|_| CliErr::Usage)?;
            let ui = e2e::verify_ui_schema_v2_parity(rev)?;
            let sb = e2e::verify_3os_sandbox_matrix(&MINIMAL_WASM)?;
            if let Some(r) = f.get("repo") {
                e2e::verify_thin_ui_guards(Path::new(r), &FsArtifactHasher)?;
            }
            if let Some(d) = f.get("emit") {
                let doc = json!({"matrix": m, "uiSchemaParity": ui, "sandboxMatrix": sb});
                publish_jcs_atomic(Path::new(d), &doc)?;
            }
        }
        "verify-repro" => {
            let (a, b) = (
                PathBuf::from(req(f, "build-a")?),
                PathBuf::from(req(f, "build-b")?),
            );
            let plan = oci::build_deterministic_plan(epoch(f)?, &a, &b)?;
            let arts = f.get("artifacts").map_or(plan.expected_artifacts, |c| {
                c.split(',').map(|s| s.trim().to_owned()).collect()
            });
            let digs = oci::verify_double_build_digests(&arts, &a, &b, &FsArtifactHasher)?;
            if let Some(p) = f.get("cargo-toml") {
                oci::verify_release_profile_unwind(&read_s(p)?)?;
            }
            if let Some(d) = f.get("emit") {
                publish_jcs_atomic(Path::new(d), &digs)?;
            }
        }
        "audit-sbom" => {
            let cargo = sbom::parse_cargo_lock(&read_s(req(f, "cargo-lock")?)?)?;
            let mut all = cargo.clone();
            if let Some(p) = f.get("package-lock") {
                all.extend(sbom::parse_package_lock_json(&read_s(p)?)?);
            }
            if let Some(p) = f.get("pubspec-lock") {
                all.extend(sbom::parse_pubspec_lock(&read_s(p)?)?);
            }
            let pol = sbom::DenyPolicy::from_deny_toml(&read_s(req(f, "deny-toml")?)?)?;
            sbom::audit_packages_against_policy(&all, &pol)?;
            if let Some(spec) = f.get("auditable-json") {
                let (bin, p) = spec.split_once('=').ok_or(CliErr::Usage)?;
                sbom::verify_cargo_auditable_matches_lock(bin, &read_s(p)?, &cargo)?;
            }
            let (cdx, _) = sbom::build_cyclonedx_1_6_jcs("aifina", "0.1.0", &all)?;
            let (spdx, _) =
                sbom::build_spdx_2_3_jcs("aifina-ga", "https://axiomasoft.ru/spdx/ga", &all)?;
            for (k, body) in [("emit-cyclonedx", cdx), ("emit-spdx", spdx)] {
                if let Some(d) = f.get(k) {
                    let v: serde_json::Value = serde_json::from_str(&body)
                        .map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
                    publish_jcs_atomic(Path::new(d), &v)?;
                }
            }
        }
        "attest-slsa" => {
            let (cand, ev) = (req(f, "candidate-sha")?, req(f, "evidence-digest")?);
            let subs: BTreeMap<String, String> = read_json(req(f, "subjects")?)?;
            let raw_seed = hex::decode(req(f, "key-seed-hex")?).map_err(|_| CliErr::Usage)?;
            let seed: [u8; 32] = raw_seed.try_into().map_err(|_| CliErr::Usage)?;
            let sk = SigningKey::from_bytes(&seed);
            let pred = slsa::SlsaPredicateV1::ga_pinned(cand, ev, epoch(f)?);
            let stmt = slsa::build_slsa_statement(&subs, pred)?;
            let kid = f.get("key-id").map_or("release-ed25519", String::as_str);
            let env = slsa::attest_slsa_jcs(&stmt, kid, &sk)?;
            slsa::verify_slsa_jcs(&env, &sk.verifying_key(), Some(&subs), Some(ev))?;
            if let Some(d) = f.get("emit") {
                publish_jcs_atomic(Path::new(d), &env)?;
            }
        }
        "verify-ancestor" => {
            let m: drv::LineageManifest = read_json(req(f, "lineage")?)?;
            let stage = match f.get("stage").map_or("premerge", String::as_str) {
                "candidate" => ReleaseStage::Candidate,
                "premerge" => ReleaseStage::Premerge,
                "postmerge" => ReleaseStage::Postmerge,
                _ => return Err(CliErr::Usage),
            };
            let git = GitCliLineageAdapter::new(req(f, "repo")?);
            drv::verify_linear_ancestor_lineage(&m, stage, &git)?;
        }
        "verify-double-review" => {
            let ro = FsSupervisorReceiptsReader::new(req(f, "supervisor-receipts-ro")?);
            let (c, e) = (req(f, "candidate-sha")?, req(f, "evidence-digest")?);
            drv::verify_p12_6_double_review_from_port(&ro, c, e)?;
        }
        _ => return Err(CliErr::Usage),
    }
    Ok(())
}

pub(crate) fn run_cli(args: &[String]) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        return EXIT_INVALID_CLI_OR_DAG;
    };
    match parse_flags(rest).and_then(|f| dispatch(cmd, &f)) {
        Ok(()) => 0,
        Err(CliErr::Usage) => EXIT_INVALID_CLI_OR_DAG,
        Err(CliErr::Gate(err)) => {
            let msg = serde_json::to_string(&err.to_problem_details())
                .unwrap_or_else(|_| err.to_string());
            eprintln!("{msg}");
            err.exit_code()
        }
    }
}

#[cfg(test)]
pub(crate) fn verify_cli_subcommands_and_zero_mutation() -> Result<(), ReleaseGateError> {
    use aifina_release_gate::{
        EXIT_ANCESTOR_BROKEN, EXIT_AUTHOR_HISTORY_COLLISION, EXIT_GATE_FAILED,
    };
    let run = |s: &str| run_cli(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
    let pe = |e: std::io::Error| ReleaseGateError::PortFailed(e.to_string());
    let tmp = tempfile::tempdir().map_err(pe)?;
    let (p, d) = (tmp.path(), tmp.path().display());
    let wr = |rel: &str, b: &str| fs::write(p.join(rel), b).map_err(pe);
    assert_eq!(run_cli(&[]), EXIT_INVALID_CLI_OR_DAG);
    assert_eq!(run("unknown-cmd"), EXIT_INVALID_CLI_OR_DAG);
    assert_eq!(run(&format!("e2e-matrix --emit={d}/e2e.jcs.json")), 0);
    for sub in ["a", "b", "ro/reviews"] {
        fs::create_dir_all(p.join(sub)).map_err(pe)?;
    }
    wr("a/bin", "ok")?;
    wr("b/bin", "ok")?;
    let repro = format!("verify-repro --build-a={d}/a --build-b={d}/b --artifacts=bin");
    assert_eq!(run(&repro), 0);
    wr("b/bin", "no")?;
    assert_eq!(run(&repro), EXIT_GATE_FAILED);
    wr(
        "Cargo.lock",
        "[[package]]\nname=\"serde\"\nversion=\"1.0.219\"\n",
    )?;
    wr(
        "deny.toml",
        "[licenses]\nallow=[\"MIT\"]\n[bans]\ndeny=[]\n",
    )?;
    let sb = format!("audit-sbom --cargo-lock={d}/Cargo.lock --deny-toml={d}/deny.toml");
    assert_eq!(run(&sb), 0);
    let (sha, ev) = ("0123456789abcdef0123456789abcdef01234567", "a".repeat(64));
    wr("subs.json", &format!("{{\"bin\":\"{}\"}}", "1".repeat(64)))?;
    let slsa_c = format!(
        "attest-slsa --candidate-sha={sha} --evidence-digest={ev} --subjects={d}/subs.json --key-seed-hex={}",
        "42".repeat(32)
    );
    assert_eq!(run(&slsa_c), 0);
    wr(
        "lin.json",
        &format!("{{\"candidateSha\":\"{sha}\",\"phases\":[]}}"),
    )?;
    let anc_c = format!("verify-ancestor --repo={d} --lineage={d}/lin.json");
    assert_eq!(run(&anc_c), EXIT_ANCESTOR_BROKEN);
    let cm = drv::CandidateReviewManifest::p12_6(sha, &ev, &["astra"]);
    publish_jcs_atomic(&p.join("ro/candidate-manifest.json"), &cm)?;
    wr("ro/reviews/review-attempts.jsonl", "")?;
    let dr = format!(
        "verify-double-review --supervisor-receipts-ro={d}/ro --candidate-sha={sha} --evidence-digest={ev}"
    );
    assert_eq!(run(&dr), EXIT_AUTHOR_HISTORY_COLLISION);
    Ok(())
}

#[cfg(test)]
mod bin_tests {
    #[test]
    fn cli_entry_smoke() -> Result<(), aifina_release_gate::ReleaseGateError> {
        super::verify_cli_subcommands_and_zero_mutation()
    }
}
