//! Release acceptance. Run the owning integration binaries so each keeps its
//! real process restart, isolated PG19 cluster and independent receipt assertions.
#![forbid(unsafe_code)]

#[path = "../../../tools/acceptance/packages.rs"]
mod packages;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

#[path = "support/tourism_delivery.rs"]
mod tourism_delivery;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct Registry {
    schema_version: String,
    seams: Vec<Seam>,
}

#[derive(Deserialize)]
struct Seam {
    id: usize,
    name: String,
    test_target: String,
    contract: String,
    evidence: String,
}

// Logical targets in the registry predate the final Cargo target names.
// Keep the mapping explicit. Never execute commands supplied by the registry.
#[rustfmt::skip]
const EXPECT: [(&str, &[&str], &str); 12] = [
    ("Identity", &["identifier_registry_no_collisions"], "ten_"),
    ("Authority", &["cp_entitlement_cas", "owner_runtime_grant_matrix"], "owner_runtime"),
    ("Events", &["event_envelope_contract", "event_dedup"], "idempotent dedup"),
    ("Money", &["wire_money_9007199254740993", "quote_snapshot_lifecycle"], "RoundingMode"),
    ("License", &["cp_entitlement_cas", "axlic_golden_php_to_rust_parity"], "instance_envelope_seq"),
    ("SchemaEvolution", &["schema_fingerprint_parity", "slot_ab_rollback_vacuum_into"], "min_writer_version"),
    ("Offline", &["offline_draft_outbox_replay", "enterprise_vertical_dual_db"], "axioma_ref_tombstone"),
    ("Execution", &["seat_lease_admission_and_inv_bill2"], "placement_epoch"),
    ("Migration", &["opening_balance_3gate_and_suspense", "tools/bin/check-clean-core.sh"], "MigrationSuspense"),
    ("Plugins", &["reghub_pubhub_install_and_revoke"], "install_receipt"),
    ("AI", &["ai_budget_and_chat_rls", "dual_mcp_security_and_j4"], "billing_period"),
    ("Recovery", &["provisioning_saga_and_pitr", "golden_journeys_e2e"], "fenced_pitr_quarantine"),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn structural_seams() -> Check {
    let registry: Registry = serde_json::from_slice(&std::fs::read(
        root().join("plan/product-launch/seams.v1.json"),
    )?)?;
    assert_eq!(registry.schema_version, "seams.v1");
    assert_eq!(registry.seams.len(), EXPECT.len());
    let by_id: BTreeMap<_, _> = registry.seams.iter().map(|s| (s.id, s)).collect();
    for (index, (name, target, contract)) in EXPECT.iter().enumerate() {
        let seam = by_id
            .get(&(index + 1))
            .ok_or_else(|| format!("missing {name}"))?;
        assert_eq!(&seam.name, name);
        let actual: Vec<_> = seam
            .test_target
            .split(" + ")
            .filter_map(|s| s.rsplit("::").next())
            .collect();
        assert_eq!(actual, *target, "{name}");
        assert!(
            seam.contract.contains(contract) && !seam.evidence.trim().is_empty(),
            "{name}"
        );
    }
    // Registry structure is not evidence of execution. The other tests exercise
    // the concrete implementations and require the named successful cases.
    Ok(())
}

fn run(cmd: &mut Command) -> Check<String> {
    let output = cmd.output()?;
    let log = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(format!(
            "{cmd:?} exited {}\n{log}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(log.into_owned())
}

fn cargo() -> Command {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.current_dir(root());
    cmd
}

fn passed(cmd: &mut Command, cases: &[&str]) -> Check {
    let log = run(cmd)?;
    if !log
        .lines()
        .any(|line| line.starts_with("test result: ok. ") && line.contains(" 0 failed; 0 ignored;"))
        || log.lines().any(|line| {
            line.starts_with("test result: ") && !line.contains(" 0 failed; 0 ignored;")
        })
    {
        return Err(format!("missing or incomplete test result for {cmd:?}: {log}").into());
    }
    for case in cases {
        let expected = format!("test {case} ... ok");
        // A killed worker can leave its unterminated "test … ... " prefix
        // on the same line as the parent harness's final result.
        if !log.lines().any(|line| {
            line.strip_suffix(&expected)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with(" ... "))
        }) {
            return Err(format!("missing success for {case} in {log}").into());
        }
    }
    Ok(())
}

// Every --test is explicit. Never recurse into this binary, even under --suite=all.
#[rustfmt::skip]
const SUITES: &[(&str, &str, &[&str])] = &[
    // J1. Native encrypted journal, migration gates, suspense and N-1 recovery.
    ("client-bridge", "journal_sqlite_restart", &["journal_survives_encrypted_native_restart"]),
    ("client-bridge", "opening_native_restart", &["encrypted_cutover"]),
    ("migration", "mig_3gate_recon_test", &["mig_3gate_recon_catches_000_bal_000_unm_and_41_01_lot_and_emits_arrow_ipc"]),
    ("launcher", "slot_ab_autoupdate_and_rollback", &["release_migration::signed_trial_restores_vacuum_after_schema_upgrade"]),
    ("api", "opening_restart", &["postgres_cutover"]),
    ("ports","wire_money",&["money_dto_and_wire_money_canonicalize_identically", "aggregate_above_js_safe_integer_keeps_every_digit"]),
    // J1 activation and J2 TLS response loss, process restart, takeover and stale fencing.
    ("api", "licensing_and_lan_hub", &["offline_office_restart_and_live_upgrade"]),
    ("api", "seat_lease_admission_and_inv_bill2", &["admission_and_paid_completion", "seat_contract"]),
    ("api", "enterprise_vertical_dual_db", &["encrypted_orders_and_tombstones", "tenant_orders_and_archived_invoice_http"]),
    // J3. CP authority, lost CREATE_DATABASE, physical restore including AI, SSO.
    ("api", "cp_entitlement_cas", &["cp_cas_21_table_matrix_xid8_reconciler_and_org_placement_guard"]),
    ("host-deployer", "provisioning_saga_and_pitr", &["signed_provisioning_restart_and_physical_restore"]),
    ("api", "oidc_bff_and_stepup", &["production_oidc_jwks_web_bff_two_replica_revocation_and_stepup"]),
    ("api", "federation_delivery", &["signed_session_recovery", "postgres_receipt_recovery"]),
    // J4. Knowledge boundary, approved commands and SETTLE replay after pool restart.
    ("cloud-mcp", "knowledge_boundary", &["knowledge_boundary"]),
    ("api", "dual_mcp_security_and_j4", &["authenticated_dual_mcp"]),
    ("store-pg", "ai_budget_and_chat_rls", &["budget_and_chat_isolation"]),
    ("api","approval_restart",&["approval_history_and_signed_posting"]),
    // J5. Tourism, durable sender restart and revocation on both engines.
    ("cli", "vibe_sdk_tourism_checkpoint_c", &["signed_release", "voucher_posting"]),
    ("api", "reghub_pubhub_install_and_revoke", &["sqlite_restart", "postgres_restart", "restored_revocation_keeps_the_epoch_fence"]),
];

fn production_suites() -> Check {
    run(cargo().args([
        "build",
        "--locked",
        "--release",
        "--target",
        "wasm32-wasip2",
        "-p",
        "enterprise-invoice",
    ]))?;
    let mut failures = Vec::new();
    for &(package, suite, cases) in SUITES {
        let mut cmd = cargo();
        cmd.args(["test", "--locked", "-p"])
            .arg(format!("aifina-{package}"));
        if package == "client-bridge" {
            cmd.args(["--features", "test-hooks"]);
        }
        cmd.args([
            "--test",
            suite,
            "--",
            "--format",
            "pretty",
            "--test-threads=1",
        ]);
        if let Err(err) = passed(&mut cmd, cases) {
            failures.push(format!("{suite}: {err}"));
        }
    }
    if !failures.is_empty() {
        return Err(failures.join("\n").into());
    }
    Ok(())
}

fn library_suites() -> Check {
    for (package, case) in [
        (
            "aifina-client-bridge",
            "core::statement_smoke::statement_smoke_native_camt_and_draft_replay",
        ),
        (
            "aifina-licensing",
            "product_vectors::signed_issuer_products",
        ),
        (
            "aifina-store-sqlite",
            "licensing::credits::tests::credits_year_boundary_and_debt",
        ),
        (
            "aifina-store-sqlite",
            "licensing::draft_outbox_repo::tests::soft_eviction_drafts_survive_reopen_and_replay_once",
        ),
    ] {
        passed(
            cargo().args([
                "test", "--locked", "-p", package, "--lib", "--", "--format", "pretty", "--exact",
                case,
            ]),
            &[case],
        )?;
    }
    Ok(())
}

#[test]
fn rust_journeys_and_physical_recovery() -> Check {
    run(cargo().args([
        "build",
        "--locked",
        "-p",
        "aifina-server",
        "-p",
        "aifina-cli",
        "-p",
        "aifina-parser-worker",
    ]))?;
    production_suites()?;
    library_suites()
}

fn packages_root() -> Check<PathBuf> {
    Ok(std::env::var_os("AIFINA_PROJECTS_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join(".."))
        .join("packages")
        .canonicalize()?)
}

#[test]
fn portal_and_contracts() -> Check {
    let temp = tempfile::tempdir()?;
    packages::verify(&packages_root()?, temp.path())
}

#[tokio::test]
async fn tourism_delivery_and_revoke() -> Check {
    let pubhub = packages_root()?.join("pubhub");
    run(cargo()
        .current_dir(&pubhub)
        .args(["build", "--locked", "-p", "pubhub"]))?;
    run(cargo().args(["build", "--locked", "-p", "aifina-cli"]))?;
    let exe = std::env::current_exe()?;
    let bin = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("missing build directory")?;
    let scratch = tempfile::tempdir()?;
    let artifact = scratch.path().join("tourism");
    run(Command::new(bin.join("aifina"))
        .current_dir(scratch.path())
        .args(["init", "--template=enterprise-addon", "tourism"]))?;
    run(Command::new(bin.join("aifina"))
        .current_dir(&artifact)
        .env("AIFINA_ADDON_SIGNING_KEY", "07".repeat(32))
        .arg("pack"))?;
    tourism_delivery::exercise(bin, &pubhub, &artifact).await
}

#[test]
fn native_onboarding_and_chat() -> Check {
    run(cargo().args(["build", "--locked", "-p", "aifina-client-bridge"]))?;
    let exe = std::env::current_exe()?;
    let bin = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("missing build directory")?;
    let output = run(Command::new("flutter")
        .current_dir(root().join("apps/aifina-client"))
        .env(
            "AIFINA_NATIVE_BRIDGE_LIB",
            bin.join("libaifina_client_bridge.so"),
        )
        .args([
            "test",
            "--no-pub",
            "--reporter=expanded",
            "--concurrency=1",
            "test/onboarding_flow_test.dart",
            "test/chat_drawer_test.dart",
        ]))?;
    assert!(
        output.contains("All tests passed!")
            && output.contains("Offline setup needs sign-off")
            && output.contains("chat_drawer_test.dart"),
        "{output}"
    );
    Ok(())
}
