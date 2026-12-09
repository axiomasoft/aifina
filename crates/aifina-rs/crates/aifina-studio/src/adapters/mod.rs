//! Studio CQRS registration.
pub mod grid_window;
use crate::{
    application::{StudioConfig, StudioMetadataKernel},
    ports::StudioRepository,
};
use aifina_core::ProblemDetails;
use serde_json::Value;
/// Decode and dispatch an additive extension operation.
pub async fn dispatch<R: StudioRepository>(
    r: &mut R,
    c: StudioConfig<'_>,
    key: &str,
    v: &Value,
) -> Result<bool, ProblemDetails> {
    let mut service = StudioMetadataKernel { repo: r, config: c };
    let err = |e: serde_json::Error| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
    };
    match key {
        "studio.record.create" => {
            service
                .record(serde_json::from_value(v.clone()).map_err(err)?)
                .await?
        }
        "studio.link.create" => {
            service
                .link(serde_json::from_value(v.clone()).map_err(err)?)
                .await?
        }
        _ => return Ok(false),
    }
    Ok(true)
}

pub mod form_edit;

/// Built-in direct-entry and journal schema used by native and web bootstrap.
pub const ACCOUNT_CARD_SCHEMA: &str = include_str!("account_card.json");

pub mod persona;
pub mod yaml_loader;
