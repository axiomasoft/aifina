//! Local (`0` Docker, `< 1s`) integration tests for SBOM/license bans, `SLSA v1.0` JCS + Ed25519
//! 1-bit tamper detection, 13-phase Git lineage (`EXIT 62`), and `P12.6` Double Review (`EXIT 64`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use aifina_core::canonicalize_jcs_string;
use aifina_release_gate::adapters::os_and_git::publish_jcs_atomic;
use aifina_release_gate::application::{
    ancestor_and_double_review_verifier as drv, sbom_and_license_auditor as sbom,
    slsa_provenance_attester as slsa,
};
use aifina_release_gate::{EXIT_ANCESTOR_BROKEN, EXIT_AUTHOR_HISTORY_COLLISION, ReleaseGateError};
use ed25519_dalek::SigningKey;

const BIN: &str = env!("CARGO_BIN_EXE_aifina-release-gate");
fn pe(e: impl std::fmt::Display) -> ReleaseGateError {
    ReleaseGateError::PortFailed(e.to_string())
}
fn git_ok(dir: &Path, line: &str) -> Result<String, ReleaseGateError> {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(line.split_whitespace())
        .output()
        .map_err(pe)?;
    if !o.status.success() {
        return Err(pe(String::from_utf8_lossy(&o.stderr)));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned())
}
fn run_bin(line: &str) -> Result<i32, ReleaseGateError> {
    let o = Command::new(BIN)
        .args(line.split_whitespace())
        .output()
        .map_err(pe)?;
    Ok(o.status.code().unwrap_or(-1))
}
fn snap(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>, ReleaseGateError> {
    let mut out = BTreeMap::new();
    for e in fs::read_dir(dir).map_err(pe)? {
        let p = e.map_err(pe)?.path();
        if p.is_dir() {
            out.extend(snap(&p)?);
        } else {
            out.insert(p.clone(), fs::read(&p).map_err(pe)?);
        }
    }
    Ok(out)
}

#[test]
fn sbom_rejects_agpl_banned_crate_and_missing_cargo_auditable() -> Result<(), ReleaseGateError> {
    let lock = "[[package]]\nname=\"aifina-core\"\nversion=\"0.1.0\"\nchecksum=\"1111111111111111111111111111111111111111111111111111111111111111\"\n";
    let deny = "[licenses]\nallow=[\"MIT\",\"Apache-2.0\"]\n[bans]\ndeny=[{name=\"serde_jcs\"}]\n";
    let (locked, pol) = (
        sbom::parse_cargo_lock(lock)?,
        sbom::DenyPolicy::from_deny_toml(deny)?,
    );
    let (mut agpl, mut banned) = (locked[0].clone(), locked[0].clone());
    (agpl.license, banned.name) = (Some("AGPL-3.0-only".into()), "serde_jcs".into());
    for bad in [agpl, banned] {
        assert!(matches!(
            sbom::audit_packages_against_policy(&[bad], &pol),
            Err(ReleaseGateError::SbomLicenseViolation(_))
        ));
    }
    assert!(matches!(
        sbom::verify_cargo_auditable_matches_lock("aifina-server", "", &locked),
        Err(ReleaseGateError::SbomLicenseViolation(_))
    ));
    Ok(())
}

#[test]
fn slsa_v1_jcs_ed25519_detects_single_bit_flip() -> Result<(), ReleaseGateError> {
    let sk = SigningKey::from_bytes(&[0x77; 32]);
    let vk = sk.verifying_key();
    let (sha, ev) = ("abcdef0123456789abcdef0123456789abcdef01", "d".repeat(64));
    let mut subs = BTreeMap::from([("aifina-server".into(), "e".repeat(64))]);
    let pred = slsa::SlsaPredicateV1::ga_pinned(sha, &ev, 1_765_000_000);
    let env = slsa::attest_slsa_jcs(&slsa::build_slsa_statement(&subs, pred)?, "ga-key-1", &sk)?;
    slsa::verify_slsa_jcs(&env, &vk, Some(&subs), Some(&ev))?;
    let ed = |r: Result<_, ReleaseGateError>| matches!(r, Err(ref e) if e.machine_code() == "aifina.release.ed25519_invalid");
    let mut flipped = env.clone();
    flipped.payload_jcs = flipped.payload_jcs.replacen("true", "false", 1);
    assert!(ed(slsa::verify_slsa_jcs(&flipped, &vk, None, None)));
    subs.insert("aifina-server".into(), format!("f{}", "e".repeat(63)));
    assert!(ed(slsa::verify_slsa_jcs(&env, &vk, Some(&subs), Some(&ev))));
    assert!(ed(slsa::verify_slsa_jcs(
        &env,
        &vk,
        None,
        Some(&"c".repeat(64))
    )));
    Ok(())
}

#[test]
fn ancestor_chain_fails_exit62_on_rebased_phase_sha() -> Result<(), ReleaseGateError> {
    let tmp = tempfile::tempdir().map_err(pe)?;
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).map_err(pe)?;
    for c in [
        "init -q",
        "config user.name GA",
        "config user.email ga@x.invalid",
    ] {
        git_ok(&repo, c)?;
    }
    let mut phases = Vec::with_capacity(13);
    for phase in 0..13u8 {
        fs::write(repo.join("s"), format!("{phase}")).map_err(pe)?;
        git_ok(&repo, "add s")?;
        git_ok(&repo, "commit -q -m c")?;
        phases.push(drv::PhaseCheckpoint {
            phase,
            commit_sha: git_ok(&repo, "rev-parse HEAD")?,
        });
    }
    let lin = tmp.path().join("lin.jcs.json");
    let mut m = drv::LineageManifest {
        candidate_sha: git_ok(&repo, "rev-parse HEAD")?,
        phases,
        external_repo_pins: BTreeMap::new(),
    };
    publish_jcs_atomic(&lin, &m)?;
    let cmd = |st: &str| {
        format!(
            "verify-ancestor --repo={} --lineage={} --stage={st}",
            repo.display(),
            lin.display()
        )
    };
    assert_eq!(run_bin(&cmd("postmerge"))?, 0);
    fs::write(repo.join("s"), "x").map_err(pe)?;
    git_ok(&repo, "commit -q -am amend --amend")?;
    m.candidate_sha = git_ok(&repo, "rev-parse HEAD")?;
    publish_jcs_atomic(&lin, &m)?;
    assert_eq!(run_bin(&cmd("premerge"))?, EXIT_ANCESTOR_BROKEN);
    Ok(())
}

#[test]
fn double_review_rejects_single_conditional_mismatch_and_d64() -> Result<(), ReleaseGateError> {
    let tmp = tempfile::tempdir().map_err(pe)?;
    let ro = tmp.path().join("ro");
    fs::create_dir_all(ro.join("reviews")).map_err(pe)?;
    let (sha, dig) = ("0123456789abcdef0123456789abcdef01234567", "a".repeat(64));
    let wr = |authors: &[&str], rows: &[drv::ReviewReceipt]| -> Result<(), ReleaseGateError> {
        publish_jcs_atomic(
            &ro.join("candidate-manifest.json"),
            &drv::CandidateReviewManifest::p12_6(sha, &dig, authors),
        )?;
        let mut buf = String::new();
        for r in rows {
            buf.push_str(&canonicalize_jcs_string(r).map_err(pe)?);
            buf.push('\n');
        }
        fs::write(ro.join("reviews/review-attempts.jsonl"), buf).map_err(pe)
    };
    let astra = drv::ReviewReceipt::approved_p12_6(drv::REVIEWER_ASTRA, sha, &dig);
    let carbon = drv::ReviewReceipt::approved_p12_6(drv::REVIEWER_CARBON, sha, &dig);
    let dr = format!(
        "verify-double-review --supervisor-receipts-ro={} --candidate-sha={sha} --evidence-digest={dig}",
        ro.display()
    );
    wr(&["neon", "hydrogen"], &[astra.clone(), carbon.clone()])?;
    let s1 = snap(&ro)?;
    assert_eq!((run_bin(&dr)?, snap(&ro)?), (0, s1));
    wr(&["neon"], std::slice::from_ref(&astra))?;
    assert_eq!(run_bin(&dr)?, 1);
    let (mut cond, mut bad_d) = (carbon.clone(), carbon.clone());
    (cond.status, bad_d.evidence_digest) = ("CONDITIONAL_PASS_MECHANICAL".into(), "b".repeat(64));
    for r in [cond, bad_d] {
        wr(&["neon"], &[astra.clone(), r])?;
        assert_eq!(run_bin(&dr)?, 1);
    }
    wr(&["neon", "astra"], &[astra, carbon])?;
    let s2 = snap(&ro)?;
    assert_eq!(
        (run_bin(&dr)?, snap(&ro)?),
        (EXIT_AUTHOR_HISTORY_COLLISION, s2)
    );
    Ok(())
}
