use aifina_pack_ru_connector::{
    BUNDLED_COA_PROFILE_JSON, BUNDLED_VAT_CATALOGS_JSON, RuVatPackConfig,
    release_candidate::classified_rules,
};

pub(super) fn candidate_config() -> Result<RuVatPackConfig, Box<dyn std::error::Error>> {
    let rules = classified_rules()?;
    Ok(RuVatPackConfig::from_atcp_json(
        std::str::from_utf8(&rules)?,
        BUNDLED_VAT_CATALOGS_JSON,
        BUNDLED_COA_PROFILE_JSON,
    )?)
}
