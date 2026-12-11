//! Edge rules over `cargo metadata`: `R1` layer direction, `R2` platform independence,
//! `R3` no infrastructure in domain crates, `R7` dev-only testkit.

use std::collections::BTreeSet;

use super::{DepKind, Member};

/// Layer rank from `plan/specs/v2/01` section 1 ("8-level acyclic DAG"). A ranked crate may
/// only depend on ranked crates with a lower rank. Crates without a rank are platform
/// services (stores, API, sandboxes, renderers, tooling).
const LAYERS: &[(&str, u8)] = &[
    ("aifina-core", 0),
    ("aifina-ports", 1),
    ("aifina-authz", 2),
    ("aifina-org", 3),
    ("aifina-parties", 3),
    ("aifina-studio", 3),
    ("aifina-stock", 4),
    ("aifina-ledger", 4),
    ("aifina-tax", 4),
    ("aifina-assets", 5),
    ("aifina-treasury", 5),
    ("aifina-docs", 6),
    ("aifina-analytics", 7),
    ("aifina-bridges", 8),
    ("aifina-migration", 8),
    ("aifina-server", COMPOSITION),
    ("aifina-law-watch-worker", COMPOSITION),
];

/// Product composition layer: packs, configurations and the server binary. Crates in it
/// may depend on each other; nothing below it may depend on them.
const COMPOSITION: u8 = 9;

/// Storage adapters are siblings behind the ports and must not depend on each other.
const STORE_ADAPTERS: &[&str] = &["aifina-store-pg", "aifina-store-sqlite"];

/// `R2`: the reusable platform SDK.
const PLATFORM: &[&str] = &[
    "aifina-core",
    "aifina-ports",
    "aifina-authz",
    "aifina-studio",
    "aifina-licensing",
    "aifina-schema-gen",
    "aifina-parser-sandbox",
    "aifina-wasm-host",
];

/// `R2`: accounting product crates the platform must not know about.
const PRODUCT: &[&str] = &[
    "aifina-ledger",
    "aifina-tax",
    "aifina-assets",
    "aifina-treasury",
    "aifina-docs",
    "aifina-analytics",
    "aifina-migration",
];

/// `R3`: domain crates that must stay free of I/O runtimes and adapters.
const DOMAIN: &[&str] = &[
    "aifina-org",
    "aifina-parties",
    "aifina-ledger",
    "aifina-tax",
    "aifina-assets",
    "aifina-treasury",
    "aifina-docs",
    "aifina-analytics",
];

/// `R3`: infrastructure crates, matched exactly or by the `*` prefix form.
const INFRA: &[&str] = &[
    "sqlx",
    "rusqlite",
    "tokio",
    "axum",
    "hyper",
    "reqwest",
    "typst*",
    "wasmtime*",
    "aifina-render",
    "aifina-store-*",
    "aifina-api",
];

const TESTKIT: &str = "aifina-testkit";
/// `aifina-ci` runs the statutory harness on top of the testkit fixtures.
const TESTKIT_RUNTIME_USERS: &[&str] = &["aifina-ci"];

pub(super) fn check(members: &[Member], found: &mut BTreeSet<String>) {
    let names: BTreeSet<&str> = members.iter().map(|m| m.name.as_str()).collect();
    for member in members {
        let from = member.name.as_str();
        for dep in &member.deps {
            let to = dep.name.as_str();
            if dep.kind != DepKind::Dev && names.contains(to) {
                if violates_layers(from, to) {
                    found.insert(format!("R1 {from} -> {to}"));
                }
                if PLATFORM.contains(&from) && is_product(to) {
                    found.insert(format!("R2 {from} -> {to}"));
                }
            }
            if dep.kind == DepKind::Normal && DOMAIN.contains(&from) && is_infra(to) {
                found.insert(format!("R3 {from} -> {to}"));
            }
            if to == TESTKIT && dep.kind != DepKind::Dev && !TESTKIT_RUNTIME_USERS.contains(&from) {
                found.insert(format!("R7 {from} -> {to}"));
            }
        }
    }
}

fn rank(name: &str) -> Option<u8> {
    if is_pack_or_config(name) {
        return Some(COMPOSITION);
    }
    LAYERS.iter().find(|(n, _)| *n == name).map(|(_, r)| *r)
}

fn violates_layers(from: &str, to: &str) -> bool {
    if STORE_ADAPTERS.contains(&from) && STORE_ADAPTERS.contains(&to) {
        return true;
    }
    match (rank(from), rank(to)) {
        (Some(COMPOSITION), Some(COMPOSITION)) => false,
        (Some(f), Some(t)) => t >= f,
        (None, Some(t)) => t == COMPOSITION,
        _ => false,
    }
}

fn is_pack_or_config(name: &str) -> bool {
    name.starts_with("aifina-pack-") || name.starts_with("aifina-config-")
}

fn is_product(name: &str) -> bool {
    PRODUCT.contains(&name) || is_pack_or_config(name)
}

fn is_infra(name: &str) -> bool {
    INFRA.iter().any(|pattern| match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *pattern,
    })
}

#[cfg(test)]
mod tests {
    use super::{is_infra, violates_layers};

    #[test]
    fn layers_point_down_only() {
        assert!(!violates_layers("aifina-ledger", "aifina-studio"));
        assert!(violates_layers("aifina-studio", "aifina-treasury"));
        assert!(violates_layers("aifina-org", "aifina-parties"));
        assert!(violates_layers("aifina-api", "aifina-pack-ru-bank"));
        assert!(violates_layers("aifina-store-pg", "aifina-store-sqlite"));
        assert!(!violates_layers(
            "aifina-pack-ru-connector",
            "aifina-pack-ru-bank"
        ));
        assert!(!violates_layers("aifina-store-pg", "aifina-ledger"));
    }

    #[test]
    fn infra_patterns_match_families() {
        assert!(is_infra("typst-pdf"));
        assert!(is_infra("aifina-store-sqlite"));
        assert!(!is_infra("tokio-util"));
        assert!(!is_infra("serde"));
    }
}
