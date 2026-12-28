//! Preserve the SDK's legacy DTCG fields while publishing the protected Atelier roles.
use crate::PartnerError;
use erp_sdk_partners::oklch_brand_compiler as sdk;
pub use sdk::{
    CompiledBrandTheme, MIN_DELTA_E_OK, OklchColor, RED_STORNO_HUE_MAX_DEG, RED_STORNO_HUE_MIN_DEG,
    RED_STORNO_OKLCH, STATUS_DANGER_OKLCH, WCAG_AA_MIN_CONTRAST,
};
use serde_json::{Value, json};

/// Partner compiler for the immutable Atelier palette.
pub struct OklchBrandCompiler;

impl OklchBrandCompiler {
    /// Only the brand name and primary color are writable. Reject even null overrides
    /// and opaque JCS patches instead of silently discarding them during deserialization.
    pub fn compile_update(
        firm: &str,
        name: &str,
        primary: &str,
        extra_fields: impl ExactSizeIterator,
    ) -> Result<CompiledBrandTheme, PartnerError> {
        if extra_fields.len() != 0 {
            return Err(PartnerError::InvalidBrandToken(
                "only partnerFirmId, brandName and primaryHex are writable".into(),
            ));
        }
        Self::compile_from_hex(firm, name, primary)
    }

    /// Compile an RGB brand accent with protected semantic tokens.
    pub fn compile_from_hex(
        firm: &str,
        name: &str,
        primary: &str,
    ) -> Result<CompiledBrandTheme, PartnerError> {
        Self::compile_from_oklch(firm, name, OklchColor::from_hex(primary)?)
    }

    /// Extend the SDK bundle without removing the legacy OKLCH fields.
    pub fn compile_from_oklch(
        firm: &str,
        name: &str,
        input: OklchColor,
    ) -> Result<CompiledBrandTheme, PartnerError> {
        let mut compiled = sdk::OklchBrandCompiler::compile_from_oklch(firm, name, input)?;
        let mut doc: Value = serde_json::from_str(&compiled.dtcg_brand_tokens_jcs)
            .map_err(|e| PartnerError::Backend(e.to_string()))?;
        let colors = &mut doc["ax"]["color"];
        let token = |light: &str, dark: &str| {
            json!({
                "$type": "color", "$value": light, "$extensions": {"ax.dark": dark}
            })
        };
        let red = &mut colors["accounting"]["red_storno"];
        red["$root"] = token("#D40C1A", "#D40C1A");
        red["fg"] = token("#D40C1A", "#FF9892");
        colors["accounting"]["debit"] = token("#006755", "#68D5BC");
        colors["accounting"]["credit"] = token("#204F9F", "#98BCFF");
        colors["tax"]["urgent"] = token("#944000", "#FFBD73");
        colors["status"]["danger"]["$extensions"] =
            json!({"ax.light":"#C62828","ax.dark":"#FF9892"});
        compiled.dtcg_brand_tokens_jcs = aifina_core::canonicalize_jcs_string(&doc)
            .map_err(|e| PartnerError::Backend(e.to_string()))?;
        Ok(compiled)
    }
}
