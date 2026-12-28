//! Typed CQRS command adapter for multi-mode FX revaluation and conversion operations.

use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_string, scan_json_strict};
use serde::Serialize;

use crate::application::fx_revaluation::FxRevaluationService;
use crate::domain::fx::fx_error;
pub use crate::ports::fx::FxRevaluationQueryFilter;
use crate::ports::fx::FxValuationRepository;

/// Authorization capability required by each registered FX command.
#[must_use]
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        "ledger.fx.policy.configure" | "ledger.fx.contract_rule.upsert" => {
            Some("ledger.coa.manage")
        }
        "ledger.fx.revalue" => Some("ledger.month_close.run"),
        "ledger.fx.convert" => Some("ledger.entry.post"),
        _ => None,
    }
}

/// Authorization capability required by FX audit semantic queries.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    (key == "fin.fx_revaluations").then_some("ledger.entry.read")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IdReceipt {
    id: PrefixedUlid,
}

/// Decodes and dispatches a registered FX command inside the caller's admitted TX.
pub async fn dispatch<R: FxValuationRepository>(
    repo: &mut R,
    key: &str,
    payload_jcs: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    if ability(key).is_none() {
        return Ok(None);
    }
    scan_json_strict(payload_jcs.as_bytes()).map_err(|e| {
        fx_error(
            "aifina.validation.invalid_payload",
            format!("{key}: {e}"),
            422,
        )
    })?;
    let mut svc = FxRevaluationService::new(repo);
    let out = match key {
        "ledger.fx.policy.configure" => {
            let id = svc.configure_policy(parse(payload_jcs)?, now_ms).await?;
            canonicalize_jcs_string(&IdReceipt { id })
        }
        "ledger.fx.contract_rule.upsert" => {
            let id = svc
                .upsert_contract_rule(parse(payload_jcs)?, now_ms)
                .await?;
            canonicalize_jcs_string(&IdReceipt { id })
        }
        "ledger.fx.revalue" => {
            canonicalize_jcs_string(&svc.run_revaluation(parse(payload_jcs)?, now_ms).await?)
        }
        "ledger.fx.convert" => {
            canonicalize_jcs_string(&svc.convert_currency(parse(payload_jcs)?, now_ms).await?)
        }
        _ => return Ok(None),
    };
    out.map(Some)
        .map_err(|e| fx_error("aifina.ledger.invalid_receipt", e.to_string(), 500))
}

fn parse<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ProblemDetails> {
    serde_json::from_str(raw)
        .map_err(|e| fx_error("aifina.validation.invalid_payload", e.to_string(), 422))
}
