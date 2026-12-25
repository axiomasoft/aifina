//! Dual-DB SQL orchestration engines and runtime asset resolution (zero `packs/ru/*` Cargo deps).

pub mod archive;
pub mod art54_1_ru_registries;
pub mod bank;
pub mod bfo;
pub mod bfo_0710099_v511;
pub mod catering;
pub mod diadoc_v8_adapter;
pub mod eaeu;
pub mod edo_commands;
pub mod edo_history;
pub mod edo_sync_worker;
mod gis_epd_adapter;
pub mod marketplaces;
pub mod mchd_003_validator;
pub mod ocr;
mod offline_zip_edo_adapter;
pub mod on_docnpno_503_knd1184076;
pub mod ports;
pub mod primary_print;
pub mod procurement;
pub mod regimes;
pub mod reports;
pub mod saby_4tuple_adapter;
pub mod sedo;
pub mod tax_demand_93nk_responder;
pub mod tks;
pub mod trade_traceability;
pub mod ukep;
pub mod universal_message_cutoff_policy;
pub mod universal_messages_us;
pub mod upd_503_ukd_502;
pub mod usn;
pub mod vat;

use aifina_core::{ProblemDetails, TenantCtx, scan_json_strict};
use aifina_tax::domain::quote::Rule;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub use ports::{
    AdvanceSfLink, Art170CatalogConfig, Kkt1199Entry, KvoCatalogEntry, RuVatAdvanceLedgerKind,
    RuVatAdvanceLedgerRow, RuVatBookLineRate, RuVatDeductionCap, RuVatInvoice,
    RuVatInvoiceDirection, RuVatInvoiceKind, RuVatPackConfig, RuVatPurchaseBookRow,
    RuVatRepository, RuVatSalesBookRow, RuVatSeparatePropRow, RuVatSheetKind,
    StatutoryLimitsConfig,
};

/// Resolves a runtime pack asset file from `AIFINA_PACK_ATCP_DIR` (or local workspace `packs/ru/atcp`).
pub(crate) fn load_pack_asset(rel_path: &str) -> Result<Vec<u8>, ProblemDetails> {
    let base = if let Some(dir) = std::env::var_os("AIFINA_PACK_ATCP_DIR")
        && !dir.is_empty()
    {
        PathBuf::from(dir)
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/ru/atcp")
    };
    std::fs::read(base.join(rel_path)).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.tax.invalid_pack_data",
            format!("missing runtime pack asset `{rel_path}`: {e}"),
        )
        .with_status(422)
    })
}

/// Enforce whole-register access before accepting a new command or replaying its receipt.
pub fn check_register_scope(ctx: &TenantCtx, key: &str) -> Result<(), ProblemDetails> {
    if bfo::ability(key).is_some() {
        aifina_analytics::statements::full_scope(ctx)?;
    }
    if aifina_assets::adapters::sql::command_ability(key).is_some()
        || bank::storage::command_ability(key).is_some()
    {
        bank::storage::full_scope(ctx)?;
    }
    Ok(())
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

pub(crate) fn bad_pack(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_pack_data", detail.to_string()).with_status(422)
}

impl RuVatPackConfig {
    /// Parses and validates a signed `.atcp` VAT pack configuration from raw JSON slices.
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

    /// Builds [`RuVatPackConfig`] from an active installed `tax_pack_install` row (`pack_data_jcs` + `manifest_jcs`).
    pub fn from_installed_pack_data(
        pack_data_jcs: &str,
        manifest_jcs: &str,
    ) -> Result<Self, ProblemDetails> {
        use sha2::{Digest, Sha256};
        scan_json_strict(pack_data_jcs.as_bytes()).map_err(bad_pack)?;
        scan_json_strict(manifest_jcs.as_bytes()).map_err(bad_pack)?;
        let data: aifina_tax::domain::pack::PackData =
            serde_json::from_str(pack_data_jcs).map_err(bad_pack)?;
        let manifest_val: serde_json::Value =
            serde_json::from_str(manifest_jcs).map_err(bad_pack)?;
        let cat_bytes = load_pack_asset("catalogs/vat_kvo_and_kkt1199.json")?;
        if let Some(files) = manifest_val
            .get("files")
            .and_then(serde_json::Value::as_array)
            && let Some(entry) = files
                .iter()
                .find(|f| f["path"].as_str() == Some("catalogs/vat_kvo_and_kkt1199.json"))
        {
            let got = hex::encode(Sha256::digest(&cat_bytes));
            if entry["sha256"].as_str() != Some(got.as_str()) {
                return Err(bad_pack(
                    "installed manifest catalogs/vat_kvo_and_kkt1199.json digest mismatch",
                ));
            }
        }
        let catalog: RawCatalogFile = serde_json::from_slice(&cat_bytes).map_err(bad_pack)?;
        for r in &data.rules {
            r.validate()?;
            if !data.accounts.contains_key(&r.gl_role) {
                return Err(bad_pack(format!(
                    "rule `{}` references unknown CoA role `{}`",
                    r.rule_code, r.gl_role
                )));
            }
        }
        Ok(Self {
            rules: data.rules,
            coa_profile: data.accounts,
            kvo: catalog.kvo,
            kkt_1199: catalog.kkt_1199,
            art170: catalog.art170,
            statutory_limits: catalog.statutory_limits,
        })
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
