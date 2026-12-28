//! RFC 9457 Problem Details facade combining universal [`PLATFORM_PROBLEM_CODES`]
//! (`urn:axioma:problem:*` from [`erp_sdk_core`]) with AiFina's [`PRODUCT_PROBLEM_CODES`]
//! (`urn:aifina:problem:*`).

use std::sync::Once;

pub use erp_sdk_core::problem::{
    PLATFORM_PROBLEM_CODES, ProblemCodeSpec, ProblemDetails, ProblemKind, ProblemViolation,
    register_problem_catalog,
};

mod product_catalog;

pub use product_catalog::PRODUCT_PROBLEM_CODES;

static REGISTER_PRODUCT_CATALOG: Once = Once::new();

/// Ensures [`PRODUCT_PROBLEM_CODES`] is registered with [`erp_sdk_core::problem`].
pub fn ensure_product_catalog_registered() {
    REGISTER_PRODUCT_CATALOG.call_once(|| {
        register_problem_catalog(PRODUCT_PROBLEM_CODES);
    });
}

const COMBINED_PROBLEM_COUNT: usize = PLATFORM_PROBLEM_CODES.len() + PRODUCT_PROBLEM_CODES.len();

const fn combine_catalogs() -> [ProblemCodeSpec; COMBINED_PROBLEM_COUNT] {
    let mut out = [PLATFORM_PROBLEM_CODES[0]; COMBINED_PROBLEM_COUNT];
    let mut i = 0;
    while i < PLATFORM_PROBLEM_CODES.len() {
        out[i] = PLATFORM_PROBLEM_CODES[i];
        i += 1;
    }
    let mut j = 0;
    while j < PRODUCT_PROBLEM_CODES.len() {
        out[PLATFORM_PROBLEM_CODES.len() + j] = PRODUCT_PROBLEM_CODES[j];
        j += 1;
    }
    out
}

const COMBINED_PROBLEM_SPECS: [ProblemCodeSpec; COMBINED_PROBLEM_COUNT] = combine_catalogs();

/// Canonical RFC 9457 error catalog combining [`PLATFORM_PROBLEM_CODES`] (`urn:axioma:problem:*`)
/// and [`PRODUCT_PROBLEM_CODES`] (`urn:aifina:problem:*`).
pub const CANONICAL_PROBLEM_CODES: &[ProblemCodeSpec] = &COMBINED_PROBLEM_SPECS;

/// Looks up a registered [`ProblemCodeSpec`] across AiFina product and Axioma platform catalogs.
#[must_use]
pub fn lookup_problem_spec(code: &str) -> Option<&'static ProblemCodeSpec> {
    ensure_product_catalog_registered();
    erp_sdk_core::problem::lookup_problem_spec(code)
}

/// Builds a [`ProblemDetails`] resolving both AiFina product and Axioma platform catalogs.
#[must_use]
pub fn problem_from_code(code: &str, detail: impl Into<String>) -> ProblemDetails {
    ensure_product_catalog_registered();
    ProblemDetails::from_code(code, detail)
}

/// Whether `code` is `expected` or, for an `aifina.*` code that AiFina shares with the
/// platform catalog, the `axioma.*` code erp-sdk v2 emits for the same failure.
#[must_use]
pub fn is_problem_code(code: &str, expected: &str) -> bool {
    code == expected
        || expected.strip_prefix("aifina.").is_some_and(|suffix| {
            code.strip_prefix("axioma.") == Some(suffix)
                && erp_sdk_core::problem::lookup_problem_spec(code).is_some()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_codes_match_their_aifina_alias_only() {
        let platform = PLATFORM_PROBLEM_CODES[0].code;
        let suffix = platform.strip_prefix("axioma.").unwrap_or(platform);
        assert!(is_problem_code(platform, &format!("aifina.{suffix}")));
        assert!(is_problem_code("aifina.x.y", "aifina.x.y"));
        assert!(!is_problem_code(
            "axioma.not_registered.code",
            "aifina.not_registered.code"
        ));
        assert!(!is_problem_code(platform, "aifina.other.code"));
    }

    #[test]
    fn platform_and_product_catalogs_are_disjoint_and_partition_canonical_codes() {
        assert!(!PLATFORM_PROBLEM_CODES.is_empty());
        assert!(!PRODUCT_PROBLEM_CODES.is_empty());
        assert_eq!(
            CANONICAL_PROBLEM_CODES.len(),
            PLATFORM_PROBLEM_CODES.len() + PRODUCT_PROBLEM_CODES.len()
        );
        for spec in PLATFORM_PROBLEM_CODES {
            assert!(spec.problem_type.starts_with("urn:axioma:problem:"));
            assert_eq!(lookup_problem_spec(spec.code), Some(spec));
            if let Some(suffix) = spec.code.strip_prefix("axioma.") {
                let alias = format!("aifina.{suffix}");
                assert_eq!(lookup_problem_spec(&alias), Some(spec));
            }
        }
        for spec in PRODUCT_PROBLEM_CODES {
            assert!(spec.problem_type.starts_with("urn:aifina:problem:"));
            assert_eq!(lookup_problem_spec(spec.code), Some(spec));
            assert!(!PLATFORM_PROBLEM_CODES.iter().any(|p| p.code == spec.code));
        }
    }
}
