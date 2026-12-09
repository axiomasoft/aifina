//! Native session ownership and snapshot fencing. No lock is held across a storage read.
use crate::{
    api::{FormSession, GridSession, ProblemDetailsDto},
    core::problem_from_core,
};
use aifina_core::{ProblemDetails, canonicalize_jcs_string, scan_json_strict};
use aifina_studio::adapters::{
    form_edit::DraftForm,
    grid_window::{GridFilters, WindowRequest},
};
use serde::de::DeserializeOwned;

pub(crate) struct GridState {
    epoch: u32,
    filters: GridFilters,
    watermark: Option<i64>,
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
    {
        let mut state = session
            .state
            .lock()
            .map_err(|_| invalid("grid lock poisoned"))?;
        if let Some(active) = state.as_ref() {
            if request.query_epoch < active.epoch
                || (request.query_epoch == active.epoch && request.filters != active.filters)
            {
                return Err(invalid("stale epoch or changed filters"));
            }
            if request.query_epoch == active.epoch
                && request.cursor.as_ref().is_some_and(|k| {
                    k.sort_key.split('/').next().and_then(|s| s.parse().ok()) != active.watermark
                })
            {
                return Err(invalid("snapshot mismatch"));
            }
        }
        if state.as_ref().is_none_or(|a| request.query_epoch > a.epoch) {
            if request.cursor.is_some() {
                return Err(invalid("new epoch requires first page"));
            }
            *state = Some(GridState {
                epoch: request.query_epoch,
                filters: request.filters.clone(),
                watermark: None,
            });
        }
    }
    let window = session.engine.grid_window(&request).await?;
    let mut state = session
        .state
        .lock()
        .map_err(|_| invalid("grid lock poisoned"))?;
    let active = state
        .as_mut()
        .filter(|a| a.epoch == request.query_epoch)
        .ok_or_else(|| invalid("superseded grid read"))?;
    if active
        .watermark
        .is_some_and(|p| p != window.snapshot.pinned_watermark)
    {
        return Err(invalid("snapshot changed"));
    }
    active.watermark = Some(window.snapshot.pinned_watermark);
    canonicalize_jcs_string(&window).map_err(invalid)
}
pub(crate) fn edit(session: &FormSession, raw: &str) -> Result<String, ProblemDetailsDto> {
    let mut state = session
        .state
        .lock()
        .map_err(|_| invalid("form lock poisoned"))?;
    let receipt = DraftForm::edit(&mut state, decode(raw)?).map_err(problem_from_core)?;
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
