//! Organization directory command registration.
pub mod evidence_files;

use crate::{application::CatalogService, ports::CatalogRepository};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveDirection {
    id: PrefixedUlid,
}

/// Run an organization command inside an already admitted transaction.
pub async fn dispatch<R: CatalogRepository>(
    r: &mut R,
    ctx: &TenantCtx,
    key: &str,
    payload_json: &str,
    now: i64,
) -> Result<bool, ProblemDetails> {
    let invalid = |e: serde_json::Error| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
    };
    match key {
        "org.article.create" => {
            CatalogService(r)
                .article(serde_json::from_str(payload_json).map_err(invalid)?)
                .await?
        }
        "org.identity.register" => {
            crate::application::identity::ExtIdentityLinkService(r)
                .register(
                    ctx,
                    serde_json::from_str(payload_json).map_err(invalid)?,
                    now,
                )
                .await?
        }
        "org.identity.alias" => {
            crate::application::identity::ExtIdentityLinkService(r)
                .alias(
                    ctx,
                    serde_json::from_str(payload_json).map_err(invalid)?,
                    now,
                )
                .await?
        }
        "org.direction.create" => {
            CatalogService(r)
                .create(
                    ctx,
                    serde_json::from_str(payload_json).map_err(invalid)?,
                    now,
                )
                .await?
        }
        "org.direction.archive" => {
            let cmd: ArchiveDirection = serde_json::from_str(payload_json).map_err(invalid)?;
            r.archive_direction(&cmd.id).await?
        }
        _ => return Ok(false),
    }
    Ok(true)
}
