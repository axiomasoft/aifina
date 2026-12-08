//! RU statutory VAT 2026 operational connector (ports, books 1137/PP-26, 76.AV coordinator).
//!
//! Pure domain, ports, and application orchestration (`#![forbid(unsafe_code)]`, 0 DB drivers,
//! 0 hardcoded tax rates or account codes — all parameters load from signed `packs/ru/atcp/`).

#![forbid(unsafe_code)]

/// Typed domain records, signed `.atcp` pack configuration, and outbound storage port.
pub mod ports;
/// VAT 2026 application services: `76.AV` coordinator and Books 1137 / PP No. 26 service.
pub mod vat;

use aifina_core::{ProblemDetails, scan_json_strict};
use aifina_tax::domain::pack::Archive;
use aifina_tax::domain::quote::Rule;
use serde::Deserialize;
use std::collections::BTreeMap;

pub use ports::{
    AdvanceSfLink, Art170CatalogConfig, Kkt1199Entry, KvoCatalogEntry, RuVatAdvanceLedgerKind,
    RuVatAdvanceLedgerRow, RuVatBookLineRate, RuVatDeductionCap, RuVatInvoice,
    RuVatInvoiceDirection, RuVatInvoiceKind, RuVatPackConfig, RuVatPurchaseBookRow,
    RuVatRepository, RuVatSalesBookRow, RuVatSeparatePropRow, RuVatSheetKind,
    StatutoryLimitsConfig,
};

/// Trusted Ed25519 publisher verifying key hex for `packs/ru/atcp/manifest.jcs.sig` (dedicated non-test trust root).
pub const RU_PACK_PUBLISHER_PUBKEY_HEX: &str =
    "7c53669b55416b3a3938c10404c125ab66a58ccb6bb1555b103762a978a56cbf";
/// Embedded signed `.atcp` rules JSON (`packs/ru/atcp/rules/rules.json`).
pub const BUNDLED_VAT_RULES_JSON: &str = include_str!("../../atcp/rules/rules.json");
/// Embedded signed `.atcp` KVO & KKT 1199 catalog JSON (`packs/ru/atcp/catalogs/vat_kvo_and_kkt1199.json`).
pub const BUNDLED_VAT_CATALOGS_JSON: &str =
    include_str!("../../atcp/catalogs/vat_kvo_and_kkt1199.json");
/// Embedded signed `.atcp` CoA profile JSON (`packs/ru/atcp/coa_profile.json`).
pub const BUNDLED_COA_PROFILE_JSON: &str = include_str!("../../atcp/coa_profile.json");
/// Embedded canonical RFC 8785 JCS manifest (`packs/ru/atcp/manifest.jcs.json`).
pub const BUNDLED_MANIFEST_JCS: &str = include_str!("../../atcp/manifest.jcs.json");
/// Embedded Ed25519 manifest signature (`packs/ru/atcp/manifest.jcs.sig`).
pub const BUNDLED_MANIFEST_SIG: &[u8] = include_bytes!("../../atcp/manifest.jcs.sig");

/// Builds an [`Archive`] from the bundled signed `packs/ru/atcp/` files for [`Archive::parse`].
#[must_use]
pub fn bundled_archive(module: Option<Vec<u8>>) -> Archive {
    let files = [
        (
            "catalogs/coverage_registry.json",
            include_str!("../../atcp/catalogs/coverage_registry.json"),
        ),
        (
            "catalogs/vat_kvo_and_kkt1199.json",
            BUNDLED_VAT_CATALOGS_JSON,
        ),
        ("coa_profile.json", BUNDLED_COA_PROFILE_JSON),
        (
            "golden_tests/vat_2026.json",
            include_str!("../../atcp/golden_tests/vat_2026.json"),
        ),
        (
            "onboarding_presets.json",
            include_str!("../../atcp/onboarding_presets.json"),
        ),
        (
            "report_mappings.json",
            include_str!("../../atcp/report_mappings.json"),
        ),
        ("rules/rules.json", BUNDLED_VAT_RULES_JSON),
        (
            "schemas/knd1151001_5_12.xsd",
            include_str!("../../atcp/schemas/knd1151001_5_12.xsd"),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.as_bytes().to_vec()))
    .collect();
    Archive {
        bytes: Vec::new(),
        manifest: BUNDLED_MANIFEST_JCS.as_bytes().to_vec(),
        signature: BUNDLED_MANIFEST_SIG.to_vec(),
        files,
        module,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCatalogFile {
    #[expect(
        dead_code,
        reason = "Validated by deny_unknown_fields schema version tag"
    )]
    schema_version: String,
    art170: Art170CatalogConfig,
    statutory_limits: StatutoryLimitsConfig,
    kvo: BTreeMap<String, KvoCatalogEntry>,
    kkt_1199: Vec<Kkt1199Entry>,
}

fn bad_pack(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_pack_data", detail.to_string()).with_status(422)
}

impl RuVatPackConfig {
    /// Parses and validates a signed `.atcp` RU VAT pack configuration from raw JSON slices.
    pub fn from_atcp_json(
        rules_json: &str,
        catalogs_json: &str,
        coa_json: &str,
    ) -> Result<Self, ProblemDetails> {
        for raw in [rules_json, catalogs_json, coa_json] {
            scan_json_strict(raw.as_bytes()).map_err(bad_pack)?;
        }
        let rules: Vec<Rule> = serde_json::from_str(rules_json).map_err(bad_pack)?;
        let catalog: RawCatalogFile = serde_json::from_str(catalogs_json).map_err(bad_pack)?;
        let coa_profile: BTreeMap<String, String> =
            serde_json::from_str(coa_json).map_err(bad_pack)?;

        for r in &rules {
            r.validate()?;
            if !coa_profile.contains_key(&r.gl_role) {
                return Err(bad_pack(format!(
                    "rule `{}` references unknown CoA role `{}`",
                    r.rule_code, r.gl_role
                )));
            }
        }
        if catalog.art170.ppm_scale <= 0
            || catalog.art170.share_nano_scale <= 0
            || catalog.art170.barrier_ppm < 0
            || catalog.statutory_limits.deduction_window_years <= 0
            || catalog.statutory_limits.rule_25th_cutoff_day == 0
            || catalog.statutory_limits.rule_25th_cutoff_day > 28
            || catalog.statutory_limits.section3_ruble_rounding_max_minor <= 0
        {
            return Err(bad_pack("invalid catalog statutory limits or scales"));
        }

        Ok(Self {
            rules,
            coa_profile,
            kvo: catalog.kvo,
            kkt_1199: catalog.kkt_1199,
            art170: catalog.art170,
            statutory_limits: catalog.statutory_limits,
        })
    }

    /// Loads the bundled signed `.atcp` RU VAT pack data shipped in `packs/ru/atcp/`.
    pub fn bundled_signed_pack() -> Result<Self, ProblemDetails> {
        Self::from_atcp_json(
            BUNDLED_VAT_RULES_JSON,
            BUNDLED_VAT_CATALOGS_JSON,
            BUNDLED_COA_PROFILE_JSON,
        )
    }

    /// Resolves a CoA account code by signed role name (`422` if missing).
    pub fn coa_code(&self, role: &str) -> Result<&str, ProblemDetails> {
        self.coa_profile
            .get(role)
            .map(String::as_str)
            .ok_or_else(|| bad_pack(format!("missing signed CoA role `{role}`")))
    }

    /// Resolves a KVO code confirming it exists in the signed `.atcp` catalog.
    pub fn require_kvo<'a>(&self, code: &'a str) -> Result<&'a str, ProblemDetails> {
        if self.kvo.contains_key(code) {
            Ok(code)
        } else {
            Err(bad_pack(format!("unknown KVO code `{code}`")))
        }
    }
}
