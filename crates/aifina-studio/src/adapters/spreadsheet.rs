use super::*;
use crate::{
    domain::form_session::DirtyConeDag,
    ports::domain_calculator::{AccumulatorView, Calculation, DocState},
};
use aifina_core::CurrencyCode;
use serde::Deserialize;

#[derive(Deserialize)]
struct Rectangle {
    rows: Vec<PrefixedUlid>,
    columns: Vec<String>,
    currency: CurrencyCode,
    tsv: String,
}
/// Formula-free input. FormSession maintains exact totals and validates the whole range.
struct Input;
impl DomainCalculator for Input {
    fn recalculate_t0(
        &self,
        _: &DocState<'_>,
        _: &[String],
        _: &AccumulatorView<'_>,
    ) -> Result<Calculation, FormError> {
        Ok(Calculation::default())
    }
}
pub(super) fn apply(
    state: &mut Draft,
    op: PrefixedUlid,
    input: serde_json::Value,
) -> Result<EditReceipt, ProblemDetails> {
    let bad = || {
        ProblemDetails::from_code("aifina.studio.invalid_range", "Invalid spreadsheet range")
            .with_status(422)
    };
    let r: Rectangle = serde_json::from_value(input).map_err(|_| bad())?;
    if r.rows.len() > 80
        || r.columns.len() > 128
        || r.tsv.len() > 1_048_576
        || state
            .grid
            .as_ref()
            .is_some_and(|(currency, _)| *currency != r.currency)
    {
        return Err(bad());
    }
    let mut rows = state
        .grid
        .as_ref()
        .map(|(_, grid)| grid.rows().clone())
        .unwrap_or_default();
    for row in &r.rows {
        rows.entry(row.clone()).or_default();
    }
    let mut grid = FormSession::new(
        rows,
        r.currency,
        r.currency.scale().decimals(),
        DirtyConeDag::default(),
    )
    .map_err(|_| bad())?;
    let columns: Vec<_> = r.columns.iter().map(String::as_str).collect();
    let receipt = paste_spreadsheet(
        &mut grid,
        op,
        PasteTsvRange {
            rows: &r.rows,
            columns: &columns,
            tsv: &r.tsv,
        },
        &Input,
    )
    .map_err(|_| bad())?;
    state.grid = Some((r.currency, grid));
    Ok(receipt)
}
