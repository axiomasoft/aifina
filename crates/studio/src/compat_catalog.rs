//! C0/C1/C2 compatibility catalog, dry-run upgrade guard, quarantine, and re-reconciliation.

use std::collections::BTreeMap;

use erp_sdk_studio::promote::promote_problem;
use aifina_core::ProblemDetails;

/// Compatibility tier for a `(core_version, package_key, package_version)` tuple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CompatTier {
    /// C0: fully compatible, drop-in upgrade.
    C0,
    /// C1: backward-compatible additive change; safe after dry-run check.
    C1,
    /// C2: breaking or unverified change; must be quarantined.
    C2,
}

impl CompatTier {
    /// Returns `true` when this tier is safe to activate after a dry-run check.
    #[must_use]
    pub const fn is_compatible(self) -> bool {
        matches!(self, Self::C0 | Self::C1)
    }
}

/// Catalog entry declaring the compatibility tier of a package version against a core version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatEntry {
    /// Package identifier (for example, `enterprise-invoice`).
    pub package_key: String,
    /// Target kernel/core version.
    pub core_version: String,
    /// Candidate package version.
    pub package_version: String,
    /// Assigned C0/C1/C2 tier.
    pub tier: CompatTier,
    /// Human-readable rationale or incompatibility reason.
    pub reason: String,
}

/// Result of running a non-mutating dry-run upgrade compatibility check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DryRunOutcome {
    /// Package is compatible at tier C0 or C1 and may proceed to activation.
    Compatible {
        /// Matched compatibility tier.
        tier: CompatTier,
        /// Package identifier.
        package_key: String,
        /// Candidate target version.
        target_version: String,
    },
    /// Package is incompatible (C2 or uncataloged) and must be quarantined.
    Incompatible {
        /// Package identifier.
        package_key: String,
        /// Candidate target version.
        target_version: String,
        /// Reason the candidate was rejected.
        reason: String,
    },
}

/// C0/C1/C2 compatibility catalog keyed by `(package_key, core_version, package_version)`.
#[derive(Debug, Default, Clone)]
pub struct CompatCatalog {
    entries: BTreeMap<(String, String, String), CompatEntry>,
}

impl CompatCatalog {
    /// Creates an empty compatibility catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces a compatibility entry.
    pub fn register(&mut self, entry: CompatEntry) {
        let key = (
            entry.package_key.clone(),
            entry.core_version.clone(),
            entry.package_version.clone(),
        );
        self.entries.insert(key, entry);
    }

    /// Looks up the compatibility entry for a package/core/version triple.
    #[must_use]
    pub fn lookup(
        &self,
        package_key: &str,
        core_version: &str,
        package_version: &str,
    ) -> Option<&CompatEntry> {
        self.entries.get(&(
            package_key.to_owned(),
            core_version.to_owned(),
            package_version.to_owned(),
        ))
    }

    /// Runs a dry-run upgrade check without mutating any active package state.
    ///
    /// Uncataloged versions are conservatively treated as incompatible (C2).
    #[must_use]
    pub fn dry_run_upgrade(
        &self,
        package_key: &str,
        core_version: &str,
        target_version: &str,
    ) -> DryRunOutcome {
        match self.lookup(package_key, core_version, target_version) {
            Some(entry) if entry.tier.is_compatible() => DryRunOutcome::Compatible {
                tier: entry.tier,
                package_key: package_key.to_owned(),
                target_version: target_version.to_owned(),
            },
            Some(entry) => DryRunOutcome::Incompatible {
                package_key: package_key.to_owned(),
                target_version: target_version.to_owned(),
                reason: entry.reason.clone(),
            },
            None => DryRunOutcome::Incompatible {
                package_key: package_key.to_owned(),
                target_version: target_version.to_owned(),
                reason: format!(
                    "no compatibility entry for {package_key}@{target_version} on core {core_version}"
                ),
            },
        }
    }
}

/// Quarantine record for a single package key (at most one active record per package).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineRecord {
    /// Package identifier.
    pub package_key: String,
    /// Version that failed dry-run compatibility checks.
    pub candidate_version: String,
    /// Core version evaluated against.
    pub core_version: String,
    /// Failure reason from the compatibility catalog.
    pub reason: String,
    /// Number of failed upgrade/re-reconciliation attempts for this package.
    pub attempts: u64,
}

/// Tracked activation and quarantine state for a single package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageState {
    /// Currently active (known-good) version.
    pub active_version: String,
    /// Optional quarantine record; keyed 1:1 with the package to prevent duplicates.
    pub quarantine: Option<QuarantineRecord>,
}

/// Outcome of attempting a guarded package upgrade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpgradeResult {
    /// Dry-run passed and the new version is now active.
    Activated {
        /// Package identifier.
        package_key: String,
        /// Newly activated version.
        active_version: String,
        /// Matched compatibility tier.
        tier: CompatTier,
    },
    /// Dry-run failed; previous active version remains untouched and package is quarantined.
    Quarantined {
        /// Package identifier.
        package_key: String,
        /// Previous active version kept untouched.
        kept_active_version: String,
        /// Single quarantine record for this package.
        quarantine: QuarantineRecord,
    },
}

/// Outcome of re-reconciling a quarantined package after a fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileResult {
    /// Fix passed dry-run; quarantine cleared and active version updated without duplicates.
    Cleared {
        /// Package identifier.
        package_key: String,
        /// Newly activated version.
        active_version: String,
        /// Matched compatibility tier.
        tier: CompatTier,
    },
    /// Package is still incompatible; previous active version remains untouched.
    StillQuarantined {
        /// Package identifier.
        package_key: String,
        /// Previous active version kept untouched.
        kept_active_version: String,
        /// Updated single quarantine record for this package.
        quarantine: QuarantineRecord,
    },
}

/// Registry tracking active package versions and single-entry quarantine records.
#[derive(Debug, Default, Clone)]
pub struct UpgradeRegistry {
    packages: BTreeMap<String, PackageState>,
}

impl UpgradeRegistry {
    /// Creates an empty upgrade registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an initial active package version with no quarantine record.
    pub fn register_active(&mut self, package_key: impl Into<String>, version: impl Into<String>) {
        self.packages.insert(
            package_key.into(),
            PackageState {
                active_version: version.into(),
                quarantine: None,
            },
        );
    }

    /// Returns the tracked state for `package_key`, if registered.
    #[must_use]
    pub fn state(&self, package_key: &str) -> Option<&PackageState> {
        self.packages.get(package_key)
    }

    /// Returns the number of packages currently in quarantine.
    #[must_use]
    pub fn quarantined_count(&self) -> usize {
        self.packages
            .values()
            .filter(|state| state.quarantine.is_some())
            .count()
    }

    /// Runs a dry-run compatibility check and either activates or quarantines the package.
    pub fn attempt_upgrade(
        &mut self,
        catalog: &CompatCatalog,
        package_key: &str,
        core_version: &str,
        candidate_version: &str,
    ) -> Result<UpgradeResult, ProblemDetails> {
        let state = self.state_mut(package_key)?;
        match catalog.dry_run_upgrade(package_key, core_version, candidate_version) {
            DryRunOutcome::Compatible {
                tier,
                target_version,
                ..
            } => {
                state.active_version = target_version.clone();
                state.quarantine = None;
                Ok(UpgradeResult::Activated {
                    package_key: package_key.to_owned(),
                    active_version: target_version,
                    tier,
                })
            }
            DryRunOutcome::Incompatible {
                target_version,
                reason,
                ..
            } => {
                let record =
                    upsert_quarantine(state, package_key, core_version, &target_version, &reason);
                Ok(UpgradeResult::Quarantined {
                    package_key: package_key.to_owned(),
                    kept_active_version: state.active_version.clone(),
                    quarantine: record,
                })
            }
        }
    }

    /// Re-reconciles a package after a fix, clearing quarantine without creating duplicates.
    pub fn reconcile(
        &mut self,
        catalog: &CompatCatalog,
        package_key: &str,
        core_version: &str,
        fixed_version: &str,
    ) -> Result<ReconcileResult, ProblemDetails> {
        let state = self.state_mut(package_key)?;
        match catalog.dry_run_upgrade(package_key, core_version, fixed_version) {
            DryRunOutcome::Compatible {
                tier,
                target_version,
                ..
            } => {
                state.active_version = target_version.clone();
                state.quarantine = None;
                Ok(ReconcileResult::Cleared {
                    package_key: package_key.to_owned(),
                    active_version: target_version,
                    tier,
                })
            }
            DryRunOutcome::Incompatible {
                target_version,
                reason,
                ..
            } => {
                let record =
                    upsert_quarantine(state, package_key, core_version, &target_version, &reason);
                Ok(ReconcileResult::StillQuarantined {
                    package_key: package_key.to_owned(),
                    kept_active_version: state.active_version.clone(),
                    quarantine: record,
                })
            }
        }
    }

    fn state_mut(&mut self, package_key: &str) -> Result<&mut PackageState, ProblemDetails> {
        self.packages.get_mut(package_key).ok_or_else(|| {
            promote_problem(
                404,
                "aifina.studio.package_not_found",
                format!("package {package_key} is not registered"),
                "Register the active package version before attempting an upgrade.",
            )
        })
    }
}

fn upsert_quarantine(
    state: &mut PackageState,
    package_key: &str,
    core_version: &str,
    candidate_version: &str,
    reason: &str,
) -> QuarantineRecord {
    let attempts = state
        .quarantine
        .as_ref()
        .map_or(1, |existing| existing.attempts + 1);
    let record = QuarantineRecord {
        package_key: package_key.to_owned(),
        candidate_version: candidate_version.to_owned(),
        core_version: core_version.to_owned(),
        reason: reason.to_owned(),
        attempts,
    };
    state.quarantine = Some(record.clone());
    record
}
