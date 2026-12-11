//! Business partner CQRS registration.
use crate::{
    application::PartyService,
    domain::{contracts::IdentifierSchemeConfig, invalid},
    ports::PartyRepository,
};
use aifina_core::{PartyId, ProblemDetails, TenantCtx};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveParty {
    party_id: PartyId,
}

/// Dispatch catalog commands in the caller's transaction.
pub async fn dispatch<R: PartyRepository>(
    r: &mut R,
    ctx: &TenantCtx,
    schemes: &IdentifierSchemeConfig<'_>,
    key: &str,
    payload_json: &str,
    now: i64,
) -> Result<bool, ProblemDetails> {
    fn parse<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ProblemDetails> {
        serde_json::from_str(raw).map_err(|e| invalid(&e.to_string()))
    }
    match key {
        "party.contract.create" => PartyService(r).contract(parse(payload_json)?).await?,
        "party.identifier.register" => {
            PartyService(r)
                .identifier(parse(payload_json)?, schemes)
                .await?
        }
        "party.create" => PartyService(r).create(parse(payload_json)?).await?,
        "party.version.supersede" => {
            PartyService(r)
                .supersede(ctx, parse(payload_json)?, now)
                .await?
        }
        "party.archive" => {
            let cmd: ArchiveParty = parse(payload_json)?;
            r.archive(&cmd.party_id).await?
        }
        _ => return Ok(false),
    }
    Ok(true)
}
