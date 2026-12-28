//! Integration tests for C0/C1/C2 compatibility catalog, dry-run guard, and quarantine.

use aifina_studio::compat_catalog::{
    CompatCatalog, CompatEntry, CompatTier, DryRunOutcome, ReconcileResult, UpgradeRegistry,
    UpgradeResult,
};

fn entry(pkg: &str, core: &str, ver: &str, tier: CompatTier, reason: &str) -> CompatEntry {
    CompatEntry {
        package_key: pkg.into(),
        core_version: core.into(),
        package_version: ver.into(),
        tier,
        reason: reason.into(),
    }
}

#[test]
fn compatible_tiers_pass_dry_run_and_incompatible_or_unknown_are_rejected() {
    let mut catalog = CompatCatalog::new();
    catalog.register(entry(
        "enterprise-invoice",
        "2.0.0",
        "2.0.1",
        CompatTier::C0,
        "patch",
    ));
    catalog.register(entry(
        "enterprise-invoice",
        "2.0.0",
        "2.1.0",
        CompatTier::C1,
        "additive",
    ));
    catalog.register(entry(
        "enterprise-invoice",
        "2.0.0",
        "3.0.0",
        CompatTier::C2,
        "breaking WIT signature",
    ));

    assert_eq!(
        catalog.dry_run_upgrade("enterprise-invoice", "2.0.0", "2.0.1"),
        DryRunOutcome::Compatible {
            tier: CompatTier::C0,
            package_key: "enterprise-invoice".into(),
            target_version: "2.0.1".into(),
        }
    );
    assert_eq!(
        catalog.dry_run_upgrade("enterprise-invoice", "2.0.0", "2.1.0"),
        DryRunOutcome::Compatible {
            tier: CompatTier::C1,
            package_key: "enterprise-invoice".into(),
            target_version: "2.1.0".into(),
        }
    );
    assert!(matches!(
        catalog.dry_run_upgrade("enterprise-invoice", "2.0.0", "3.0.0"),
        DryRunOutcome::Incompatible { .. }
    ));
    assert!(matches!(
        catalog.dry_run_upgrade("enterprise-invoice", "2.0.0", "9.9.9"),
        DryRunOutcome::Incompatible { .. }
    ));
}

#[test]
fn incompatible_package_keeps_previous_active_and_reconcile_clears_without_duplicates() {
    let mut catalog = CompatCatalog::new();
    catalog.register(entry(
        "enterprise-invoice",
        "2.0.0",
        "3.0.0",
        CompatTier::C2,
        "breaking WIT signature",
    ));
    catalog.register(entry(
        "enterprise-invoice",
        "2.0.0",
        "2.1.0",
        CompatTier::C1,
        "backward-compatible fix",
    ));

    let mut registry = UpgradeRegistry::new();
    registry.register_active("enterprise-invoice", "2.0.0");

    let first = registry
        .attempt_upgrade(&catalog, "enterprise-invoice", "2.0.0", "3.0.0")
        .expect("registered package");
    assert!(matches!(
        first,
        UpgradeResult::Quarantined {
            ref kept_active_version,
            ref quarantine,
            ..
        } if kept_active_version == "2.0.0" && quarantine.attempts == 1
    ));
    assert_eq!(registry.quarantined_count(), 1);
    assert_eq!(
        registry.state("enterprise-invoice").unwrap().active_version,
        "2.0.0"
    );

    // Repeating an incompatible attempt updates the single quarantine record (no duplicates).
    let second = registry
        .attempt_upgrade(&catalog, "enterprise-invoice", "2.0.0", "3.0.0")
        .expect("registered package");
    assert!(matches!(
        second,
        UpgradeResult::Quarantined {
            ref quarantine,
            ..
        } if quarantine.attempts == 2
    ));
    assert_eq!(registry.quarantined_count(), 1);

    // Re-reconciliation with fixed C1 version clears quarantine and updates active version.
    let reconciled = registry
        .reconcile(&catalog, "enterprise-invoice", "2.0.0", "2.1.0")
        .expect("registered package");
    assert_eq!(
        reconciled,
        ReconcileResult::Cleared {
            package_key: "enterprise-invoice".into(),
            active_version: "2.1.0".into(),
            tier: CompatTier::C1,
        }
    );
    assert_eq!(registry.quarantined_count(), 0);
    let state = registry.state("enterprise-invoice").unwrap();
    assert_eq!(state.active_version, "2.1.0");
    assert!(state.quarantine.is_none());
}
