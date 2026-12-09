//! Opaque grid and form session operations.
use super::*;

/// Fetch one bounded, canonical journal window.
#[frb(serialize)]
pub async fn fetch_grid_window(
    session: &RustOpaque<GridSession>,
    request_jcs: String,
) -> Result<String, ProblemDetailsDto> {
    crate::grid_session::window(session, &request_jcs).await
}

/// Validate a draft minor-unit edit against the native form and return its patch.
#[frb(serialize)]
pub fn apply_form_edit(
    session: &RustOpaque<FormSession>,
    request_jcs: String,
) -> Result<String, ProblemDetailsDto> {
    crate::grid_session::edit(session, &request_jcs)
}
