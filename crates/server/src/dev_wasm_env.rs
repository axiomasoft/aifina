//! Environment parsing and fail-closed validation for development-only dynamic WASM plugins.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use aifina_api::DevWasmPluginPolicy;
use aifina_core::ProblemDetails;

/// Parses [`DevWasmPluginPolicy`] from a lookup function without mutating process env.
///
/// Loading is enabled ONLY when `AIFINA_PROFILE=dev` AND
/// `AIFINA_DEV_ALLOW_UNSAFE_WASM_PLUGINS=1|true` (case-insensitive, trimmed).
#[must_use]
pub fn parse_dev_wasm_policy<F>(get: F) -> DevWasmPluginPolicy
where
    F: Fn(&str) -> Option<String>,
{
    let is_dev_profile =
        get("AIFINA_PROFILE").is_some_and(|v| v.trim().eq_ignore_ascii_case("dev"));
    let allow_flag = get("AIFINA_DEV_ALLOW_UNSAFE_WASM_PLUGINS").is_some_and(|v| {
        let t = v.trim();
        t == "1" || t.eq_ignore_ascii_case("true")
    });
    if !(is_dev_profile && allow_flag) {
        return DevWasmPluginPolicy::default();
    }

    let max_fuel_budget = match get("AIFINA_DEV_WASM_MAX_FUEL") {
        Some(raw) if !raw.trim().is_empty() => raw
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(0),
        _ => DevWasmPluginPolicy::default().max_fuel_budget,
    };

    DevWasmPluginPolicy {
        enabled: true,
        max_fuel_budget,
        allowed_readable_entities: parse_csv_set(get("AIFINA_DEV_WASM_ALLOWED_ENTITIES")),
        allowed_queryable_registers: parse_csv_set(get("AIFINA_DEV_WASM_ALLOWED_REGISTERS")),
    }
}

/// Validates a [`DevWasmPluginPolicy`] fail-closed during platform composition.
pub fn validate_dev_wasm_policy(policy: &DevWasmPluginPolicy) -> Result<(), ProblemDetails> {
    if policy.enabled && policy.max_fuel_budget == 0 {
        return Err(ProblemDetails::from_code(
            "aifina.composition.invalid_dev_wasm_fuel",
            "AIFINA_DEV_WASM_MAX_FUEL must be a positive integer when dev WASM plugins are enabled",
        )
        .with_status(400));
    }
    Ok(())
}

fn parse_csv_set(raw: Option<String>) -> BTreeSet<String> {
    raw.into_iter()
        .flat_map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn disabled_by_default_and_when_either_guard_is_missing_or_prod() {
        for pairs in [
            &[][..],
            &[("AIFINA_PROFILE", "dev")][..],
            &[("AIFINA_DEV_ALLOW_UNSAFE_WASM_PLUGINS", "1")][..],
            &[
                ("AIFINA_PROFILE", "prod"),
                ("AIFINA_DEV_ALLOW_UNSAFE_WASM_PLUGINS", "1"),
            ][..],
            &[
                ("AIFINA_PROFILE", "dev"),
                ("AIFINA_DEV_ALLOW_UNSAFE_WASM_PLUGINS", "0"),
            ][..],
        ] {
            let p = parse_dev_wasm_policy(lookup(pairs));
            assert!(!p.enabled, "pairs={pairs:?}");
            assert!(p.allowed_readable_entities.is_empty());
            assert!(p.allowed_queryable_registers.is_empty());
            assert!(validate_dev_wasm_policy(&p).is_ok());
        }
    }

    #[test]
    fn explicit_dev_profile_and_flag_parse_ceilings_and_allowlists() {
        let p = parse_dev_wasm_policy(lookup(&[
            ("AIFINA_PROFILE", " DEV "),
            ("AIFINA_DEV_ALLOW_UNSAFE_WASM_PLUGINS", "true"),
            ("AIFINA_DEV_WASM_MAX_FUEL", "250000"),
            ("AIFINA_DEV_WASM_ALLOWED_ENTITIES", " item , order, "),
            ("AIFINA_DEV_WASM_ALLOWED_REGISTERS", "stock, sales"),
        ]));
        assert!(p.enabled);
        assert_eq!(p.max_fuel_budget, 250_000);
        assert_eq!(
            p.allowed_readable_entities,
            BTreeSet::from(["item".to_owned(), "order".to_owned()])
        );
        assert_eq!(
            p.allowed_queryable_registers,
            BTreeSet::from(["stock".to_owned(), "sales".to_owned()])
        );
        assert!(validate_dev_wasm_policy(&p).is_ok());
    }

    #[test]
    fn zero_or_unparseable_fuel_fails_closed_in_compose_validation() {
        for bad in ["0", "-5", "unlimited"] {
            let p = parse_dev_wasm_policy(lookup(&[
                ("AIFINA_PROFILE", "dev"),
                ("AIFINA_DEV_ALLOW_UNSAFE_WASM_PLUGINS", "1"),
                ("AIFINA_DEV_WASM_MAX_FUEL", bad),
            ]));
            assert!(p.enabled);
            assert_eq!(p.max_fuel_budget, 0);
            let err = validate_dev_wasm_policy(&p).expect_err("must fail closed");
            assert_eq!(err.code, "aifina.composition.invalid_dev_wasm_fuel");
            assert_eq!(err.status, 400);
            let cfg = crate::composition::CompositionConfig {
                dev_wasm_plugins: p,
                ..crate::composition::CompositionConfig::default()
            };
            let compose_err = crate::composition::ComposedPlatform::compose(&cfg)
                .err()
                .expect("compose must fail closed");
            assert_eq!(compose_err.code, "aifina.composition.invalid_dev_wasm_fuel");
            assert_eq!(compose_err.status, 400);
        }
    }

    #[test]
    fn json_composition_file_cannot_enable_dev_wasm_plugins() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("composition.json");
        std::fs::write(
            &path,
            r#"{"enableRuPack":false,"devWasmPlugins":{"enabled":true,"maxFuelBudget":999999}}"#,
        )
        .expect("write");
        let cfg = crate::composition::CompositionConfig::from_file(&path).expect("parse");
        assert!(!cfg.dev_wasm_plugins.enabled);
        assert!(cfg.dev_wasm_plugins.allowed_readable_entities.is_empty());
        assert!(cfg.dev_wasm_plugins.allowed_queryable_registers.is_empty());
    }
}
