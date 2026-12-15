//! UI Plugin L1 (`UiPluginContributionV1` + `UiSchemaV2` + `nav.sidebar.after` 3rd-party ban +
//! synchronous Kill-Switch `< 50 ms` driven by `plg_module_epoch`).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicU8, Ordering},
};

use aifina_core::{ExtensionId, ProblemDetails};
use arc_swap::ArcSwap;
use axioma_studio::domain::{catalog_guard::CatalogGuard, invalid};
use serde_json::Value;

/// Root sidebar slot permanently closed to 3rd-party PubHub plugins (`ADR-PL-04 §1.4`).
pub const FORBIDDEN_THIRD_PARTY_SLOT: &str = "nav.sidebar.after";
/// Fallback slot for deprecated/unknown `doc.*` slots (`ADR-PL-04 §3.5`).
pub const FALLBACK_EXTRA_ATTRIBUTES_SLOT: &str = "doc.common.extra_attributes";
/// Keys forbidden inside untrusted UI plugin schemas (`ADR-PL-04 §1.4`).
pub const FORBIDDEN_BOUNDARY_KEYS: [&str; 2] = ["org_id", "tenant_id"];
/// Numeric value matching `axioma_wasm_host::PluginRuntimeState::HardRevoked`.
pub const KILL_SWITCH_HARD_REVOKED: u8 = 2;

type Res<T> = Result<T, ProblemDetails>;
fn denied(code: &str, msg: &str) -> ProblemDetails {
    ProblemDetails::from_code(code, msg).with_status(403)
}

/// Trust tier ordering (`FirstParty > Verified > Community`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PluginTrustTier {
    /// First-party bundled vertical/config module.
    FirstParty = 0,
    /// Verified marketplace partner extension.
    Verified = 1,
    /// Community third-party extension.
    Community = 2,
}

/// Lifecycle state mirroring `plg_module_epoch.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleEpochStatus {
    /// Active and eligible for rendering/execution.
    Active,
    /// Administratively parked; synchronously hidden from UI & hooks.
    Parked,
    /// Security-revoked; synchronously killed across UI & WASM runtime.
    SecurityRevoked,
}

/// Live epoch row mirrored from `plg_module_epoch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlgModuleEpoch {
    /// Canonical module identifier (`plg_module_epoch.module_id`).
    pub module_id: String,
    /// Monotonically increasing epoch generation (`>= 1`).
    pub generation: i64,
    /// Current lifecycle state (`ACTIVE`, `PARKED`, `SECURITY_REVOKED`).
    pub state: ModuleEpochStatus,
}

/// Declarative L1 UI contribution (`UiPluginContributionV1` + `UiSchemaV2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiPluginContributionV1 {
    /// Primary key extension ULID (`ext_01J...`).
    pub extension_ulid: ExtensionId,
    /// Human-readable package slug (`pubhub.vendor.pkg`).
    pub extension_slug: String,
    /// Module ID bound to `plg_module_epoch`.
    pub module_id: String,
    /// Trust tier (`first_party`, `verified`, `community`).
    pub trust_tier: PluginTrustTier,
    /// Target host UI slot (e.g. `doc.sales_invoice.tabs`).
    pub target_slot: String,
    /// Deterministic ordering priority (lower sorts first within trust tier).
    pub priority: i32,
    /// Declarative `UiSchemaV2` root subtree (`CatalogGuard`-validated, 0 floats).
    pub ui_schema_v2: Value,
}

/// Lock-free `plg_module_epoch`-fenced UI L1 contribution registry with `< 50 ms` Kill-Switch.
#[derive(Default)]
pub struct ContributionRegistry {
    contributions: RwLock<Vec<(String, UiPluginContributionV1)>>,
    epochs: ArcSwap<BTreeMap<String, PlgModuleEpoch>>,
    kill_flags: RwLock<BTreeMap<String, Arc<AtomicU8>>>,
}

fn check(
    g: &CatalogGuard,
    n: &Value,
    par: Option<&str>,
    d: usize,
    c: &mut (usize, usize),
) -> Res<()> {
    if let Value::Number(x) = n
        && x.is_f64()
        && !x.is_i64()
        && !x.is_u64()
    {
        return Err(invalid("Float"));
    }
    if let Value::Array(a) = n {
        return a.iter().try_for_each(|v| check(g, v, None, d, c));
    }
    let Some(m) = n.as_object() else {
        return Ok(());
    };
    for (k, v) in m {
        if FORBIDDEN_BOUNDARY_KEYS.contains(&k.as_str()) {
            return Err(denied("aifina.ui_plugin.forbidden_boundary_key", k));
        }
        if k.eq_ignore_ascii_case("xpath") || k.contains("//") {
            return Err(invalid("XPath"));
        }
        if k != "children" {
            check(g, v, None, d, c)?;
        }
    }
    if let Some(comp) = m.get("component").and_then(Value::as_str) {
        if d > 2 {
            return Err(invalid("nesting > 2"));
        }
        if !(par.is_none() && matches!(comp, "AfSection" | "AfPage")) {
            g.allowed_child(par.unwrap_or("AfSection"), comp)?;
        }
        if comp == "AfSection" {
            c.0 += 1;
        } else if comp != "AfPage" {
            c.1 += 1;
        }
        CatalogGuard::check_budget(c.0, c.1, 0)?;
        let nd = d + usize::from(comp != "AfPage");
        if let Some(ch) = m.get("children").and_then(Value::as_array) {
            ch.iter().try_for_each(|v| check(g, v, Some(comp), nd, c))?;
        }
    }
    Ok(())
}

impl ContributionRegistry {
    /// Associates a runtime WASM kill-switch atomic with `module_id`.
    pub fn bind_kill_flag(&self, module_id: impl Into<String>, flag: Arc<AtomicU8>) {
        if let Ok(mut f) = self.kill_flags.write() {
            f.insert(module_id.into(), flag);
        }
    }
    /// Validates `UiSchemaV2` (`CatalogGuard`, 0 floats, boundary keys) and `nav.sidebar.after` ban.
    pub fn register(&self, c: UiPluginContributionV1) -> Res<String> {
        if c.extension_slug.trim().is_empty() || c.module_id.trim().is_empty() {
            return Err(invalid("Invalid UiPluginContributionV1"));
        }
        if c.target_slot == FORBIDDEN_THIRD_PARTY_SLOT
            && c.trust_tier != PluginTrustTier::FirstParty
        {
            return Err(denied(
                "aifina.ui_plugin.slot_forbidden",
                "nav.sidebar.after forbidden",
            ));
        }
        let known = [
            FALLBACK_EXTRA_ATTRIBUTES_SLOT,
            "doc.sales_invoice.header.right",
            "doc.sales_invoice.tabs",
            "doc.sales_invoice.toolbar",
            "doc.waybill.header.right",
            "doc.waybill.tabs",
            "nav.extensions.hub",
            FORBIDDEN_THIRD_PARTY_SLOT,
        ];
        let slot = if known.contains(&c.target_slot.as_str()) {
            c.target_slot.clone()
        } else if c.target_slot.starts_with("doc.") {
            FALLBACK_EXTRA_ATTRIBUTES_SLOT.into()
        } else {
            return Err(invalid("Unknown slot"));
        };
        if c.ui_schema_v2["component"].as_str().is_none() {
            return Err(invalid("component"));
        }
        let g = CatalogGuard::from_schema().map_err(|e| invalid(format!("{e:?}")))?;
        check(&g, &c.ui_schema_v2, None, 0, &mut (0, 0))?;
        self.contributions
            .write()
            .map_err(|_| invalid("poisoned"))?
            .push((slot.clone(), c));
        Ok(slot)
    }
    /// Applies a `plg_module_epoch` update synchronously (`< 50 ms`) and flips bound kill flags.
    pub fn apply_module_epoch(&self, epoch: PlgModuleEpoch) {
        let rev = epoch.state != ModuleEpochStatus::Active;
        let id = epoch.module_id.clone();
        self.epochs.rcu(|cur| {
            let mut n = (**cur).clone();
            n.insert(epoch.module_id.clone(), epoch.clone());
            Arc::new(n)
        });
        if rev
            && let Ok(flags) = self.kill_flags.read()
            && let Some(f) = flags.get(&id)
        {
            f.store(KILL_SWITCH_HARD_REVOKED, Ordering::Release);
        }
    }
    /// Resolves active, deterministically sorted L1 contributions for `slot` under `plg_module_epoch`.
    #[must_use]
    pub fn resolve_slot(
        &self,
        slot: &str,
        exp: &BTreeMap<String, i64>,
    ) -> Vec<UiPluginContributionV1> {
        let live = self.epochs.load();
        let mut out = Vec::new();
        if let Ok(g) = self.contributions.read() {
            for (s, c) in g.iter().filter(|(s, _)| s == slot) {
                let _ = s;
                let ok = live.get(&c.module_id).is_none_or(|e| {
                    e.state == ModuleEpochStatus::Active
                        && exp.get(&c.module_id).is_none_or(|&x| e.generation <= x)
                });
                if ok {
                    out.push(c.clone());
                }
            }
        }
        out.sort_by(|a, b| {
            (a.trust_tier, a.priority, &a.extension_slug).cmp(&(
                b.trust_tier,
                b.priority,
                &b.extension_slug,
            ))
        });
        out
    }
}
