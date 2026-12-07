//! Business partner CQRS registration.
use crate::{application::PartyService, domain::invalid, ports::PartyRepository};
use aifina_core::{PartyId, ProblemDetails, TenantCtx};
use serde_json::Value;
/// Dispatch catalog commands in the caller's transaction.
pub async fn dispatch<R: PartyRepository>(
    r: &mut R,
    ctx: &TenantCtx,
    key: &str,
    v: &Value,
    now: i64,
) -> Result<bool, ProblemDetails> {
    fn parse<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, ProblemDetails> {
        serde_json::from_value(v.clone()).map_err(|e| invalid(&e.to_string()))
    }
    match key {
        "party.contract.create" => PartyService(r).contract(parse(v)?).await?,
        "party.identifier.register" => PartyService(r).identifier(parse(v)?).await?,
        "party.create" => PartyService(r).create(parse(v)?).await?,
        "party.version.supersede" => PartyService(r).supersede(ctx, parse(v)?, now).await?,
        "party.archive" => {
            r.archive(&parse::<PartyId>(
                v.get("partyId").ok_or_else(|| invalid("missing partyId"))?,
            )?)
            .await?
        }
        _ => return Ok(false),
    }
    Ok(true)
}
