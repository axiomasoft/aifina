//! Organization directory command registration.
use crate::{application::CatalogService, ports::CatalogRepository};
use aifina_core::{ProblemDetails, TenantCtx};
use serde_json::Value;
/// Run an organization command inside an already admitted transaction.
pub async fn dispatch<R: CatalogRepository>(
    r: &mut R,
    ctx: &TenantCtx,
    key: &str,
    v: &Value,
    now: i64,
) -> Result<bool, ProblemDetails> {
    let invalid = |e: serde_json::Error| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
    };
    match key {
        "org.article.create" => {
            CatalogService(r)
                .article(serde_json::from_value(v.clone()).map_err(invalid)?)
                .await?
        }
        "org.identity.register" => {
            crate::application::identity::ExtIdentityLinkService(r)
                .register(
                    ctx,
                    serde_json::from_value(v.clone()).map_err(invalid)?,
                    now,
                )
                .await?
        }
        "org.identity.alias" => {
            crate::application::identity::ExtIdentityLinkService(r)
                .alias(
                    ctx,
                    serde_json::from_value(v.clone()).map_err(invalid)?,
                    now,
                )
                .await?
        }
        "org.direction.create" => {
            CatalogService(r)
                .create(
                    ctx,
                    serde_json::from_value(v.clone()).map_err(invalid)?,
                    now,
                )
                .await?
        }
        "org.direction.archive" => {
            r.archive_direction(&serde_json::from_value(v["id"].clone()).map_err(invalid)?)
                .await?
        }
        _ => return Ok(false),
    }
    Ok(true)
}
