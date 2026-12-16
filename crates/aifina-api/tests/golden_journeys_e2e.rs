//! Release acceptance. Run the owning integration binaries so each keeps its
//! real process restart, isolated PG19 cluster and independent receipt assertions.
#![forbid(unsafe_code)]

use aifina_ci::zero_skip::parse_cargo_test_output;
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
    run(Command::new("tools/bin/check-clean-core.sh").current_dir(root()))?;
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
    parse_cargo_test_output(&log)?;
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
    let mut cmd = cargo();
    cmd.args([
        "test",
        "--locked",
        "--no-fail-fast",
        "--features",
        "aifina-client-bridge/test-hooks",
    ]);
    let mut packages = std::collections::BTreeSet::new();
    let mut expected = Vec::new();
    for &(package, suite, cases) in SUITES {
        if packages.insert(package) {
            cmd.arg("-p").arg(format!("aifina-{package}"));
        }
        cmd.args(["--test", suite]);
        expected.extend_from_slice(cases);
    }
    // Keep timed posting hooks out of competition with other test cases.
    // Races inside a case still run on their own workers.
    passed(
        cmd.args(["--", "--format", "pretty", "--test-threads=1"]),
        &expected,
    )
}

fn library_suites() -> Check {
    let cases = [
        "core::statement_smoke::statement_smoke_native_camt_and_draft_replay",
        "product_vectors::signed_issuer_products",
        "licensing::draft_outbox_repo::tests::soft_eviction_drafts_survive_reopen_and_replay_once",
    ];
    passed(
        cargo()
            .args([
                "test",
                "--locked",
                "-p",
                "aifina-client-bridge",
                "-p",
                "aifina-licensing",
                "-p",
                "aifina-store-sqlite",
                "--lib",
                "--",
                "--format",
                "pretty",
                "--exact",
            ])
            .args(cases),
        &cases,
    )
}

#[tokio::test]
async fn activation_office_cloud_assistant_and_tourism() -> Check {
    run(cargo().args([
        "build",
        "--locked",
        "-p",
        "aifina-server",
        "-p",
        "aifina-cli",
        "-p",
        "aifina-client-bridge",
    ]))?;
    let exe = std::env::current_exe()?;
    let bin = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("missing build directory")?;
    // The portal is the issuer for J1. Its tests lose the signed response,
    // start a fresh PHP server and verify exactly one persisted activation.
    // The package gate also exercises J3 webhook dedup and J5 receiver replay.
    let scratch = tempfile::tempdir()?;
    let packages = run(Command::new("tools/bin/golden-package-checks.sh")
        .current_dir(root())
        .arg(bin.join("aifina"))
        .arg(scratch.path()));
    let catalog = match packages {
        Ok(_) => tourism_delivery::exercise(bin, scratch.path()).await,
        Err(e) => Err(e),
    };
    let backend = production_suites();
    let libraries = library_suites();
    let native = run(Command::new("flutter")
        .current_dir(root().join("apps/aifina-client"))
        .env(
            "AIFINA_NATIVE_BRIDGE_LIB",
            bin.join("libaifina_client_bridge.so"),
        )
        .args([
            "test",
            "--concurrency=1",
            "test/onboarding_flow_test.dart",
            "test/chat_drawer_test.dart",
        ]));
    let failures = [catalog, backend, libraries, native.map(drop)]
        .into_iter()
        .filter_map(Result::err)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
