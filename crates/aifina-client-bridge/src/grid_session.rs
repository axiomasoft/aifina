//! Native session ownership and snapshot fencing. No lock is held across a storage read.
use crate::{
    api::{FormSession, GridSession, ProblemDetailsDto},
    core::problem_from_core,
};
use aifina_core::{ProblemDetails, canonicalize_jcs_string, scan_json_strict};
use aifina_studio::adapters::{form_edit::DraftForm, grid_window::WindowRequest};
use serde::de::DeserializeOwned;

#[derive(Default)]
pub(crate) struct DraftState {
    draft: Option<DraftForm>,
    latest: Option<aifina_core::PrefixedUlid>,
}
pub(crate) fn invalid(detail: impl ToString) -> ProblemDetailsDto {
    problem_from_core(
        ProblemDetails::from_code("aifina.studio.invalid_session", detail.to_string())
            .with_status(422),
    )
}
fn decode<T: DeserializeOwned>(raw: &str) -> Result<T, ProblemDetailsDto> {
    scan_json_strict(raw.as_bytes()).map_err(invalid)?;
    serde_json::from_str(raw).map_err(invalid)
}
pub(crate) async fn window(session: &GridSession, raw: &str) -> Result<String, ProblemDetailsDto> {
    let request: WindowRequest = decode(raw)?;
    if request.limit != 80 {
        return Err(invalid("native window must be 80 rows"));
    }
    let window = session.engine.grid_window(&session.state, request).await?;
    canonicalize_jcs_string(&window).map_err(invalid)
}
pub(crate) fn edit(session: &FormSession, raw: &str) -> Result<String, ProblemDetailsDto> {
    let mut state = session
        .state
        .lock()
        .map_err(|_| invalid("form lock poisoned"))?;
    let input: serde_json::Value = decode(raw)?;
    let op = input["clientOpId"]
        .as_str()
        .ok_or_else(|| invalid("missing operation"))?;
    let op = aifina_core::PrefixedUlid::parse(op).map_err(invalid)?;
    if state
        .latest
        .as_ref()
        .is_some_and(|last| last.prefix() != op.prefix() || last >= &op)
    {
        return Err(problem_from_core(
            ProblemDetails::from_code("aifina.studio.stale_edit", "operation already superseded")
                .with_status(409),
        ));
    }
    let receipt = DraftForm::edit(
        &mut state.draft,
        serde_json::from_value(input).map_err(invalid)?,
    )
    .map_err(problem_from_core)?;
    state.latest = Some(op);
    canonicalize_jcs_string(&receipt).map_err(invalid)
}

pub(crate) fn open_grid(
    core: &crate::api::AifinaLocalCore,
    view_key: String,
) -> Result<crate::frb_generated::RustOpaque<GridSession>, ProblemDetailsDto> {
    if view_key != "reports.card" {
        return Err(crate::grid_session::invalid("unsupported grid view"));
    }
    Ok(crate::frb_generated::RustOpaque::new(GridSession {
        engine: core.engine.clone(),
        state: Default::default(),
    }))
}

pub(crate) fn open_form(
    doc_type: String,
    doc_id: Option<String>,
) -> Result<crate::frb_generated::RustOpaque<FormSession>, ProblemDetailsDto> {
    if doc_type.is_empty() || doc_id.as_ref().is_some_and(String::is_empty) {
        return Err(crate::grid_session::invalid("invalid form binding"));
    }
    Ok(crate::frb_generated::RustOpaque::new(FormSession {
        state: Default::default(),
    }))
}
