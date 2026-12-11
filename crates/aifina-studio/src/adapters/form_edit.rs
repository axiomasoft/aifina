//! Transient, direct-entry money fields. Inputs are explicitly denominated in minor units.
use crate::{
    domain::form_session::{DirtyConeDag, EditReceipt, FormError, FormSession, PasteTsvRange},
    ports::domain_calculator::{AccumulatorView, Calculation, DocState, DomainCalculator},
};
use aifina_core::{CurrencyCode, Money, PrefixedUlid, ProblemDetails};
use serde::Deserialize;
use std::collections::BTreeMap;

/// One edit to a row-anchored, formula-free draft field.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldEdit {
    row_id: PrefixedUlid,
    field: String,
    value: Money,
    client_op_id: PrefixedUlid,
}

struct DirectEntry;
impl DomainCalculator for DirectEntry {
    fn recalculate_t0(
        &self,
        _: &DocState<'_>,
        _: &[String],
        _: &AccumulatorView<'_>,
    ) -> Result<Calculation, FormError> {
        // This form has no dependent formulas. The session itself maintains its column totals.
        Ok(Calculation::default())
    }
}

/// A transient single-row form, bound to the row and currency of its first edit.
pub struct DraftForm {
    row: PrefixedUlid,
    currency: CurrencyCode,
    state: FormSession,
}
impl DraftForm {
    /// Apply a direct field edit and return the authoritative RFC 6902 acknowledgement.
    pub fn edit(slot: &mut Option<Self>, input: FieldEdit) -> Result<EditReceipt, ProblemDetails> {
        let invalid =
            |e: &str| ProblemDetails::from_code("aifina.studio.invalid_edit", e).with_status(422);
        if input.field.is_empty()
            || input.field.len() > 64
            || !input
                .field
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(invalid("invalid field binding"));
        }
        if slot.is_none() {
            let state = FormSession::new(
                BTreeMap::from([(input.row_id.clone(), BTreeMap::new())]),
                input.value.currency,
                0,
                DirtyConeDag::default(),
            )
            .map_err(|_| invalid("invalid draft"))?;
            *slot = Some(Self {
                row: input.row_id.clone(),
                currency: input.value.currency,
                state,
            });
        }
        let form = slot.as_mut().ok_or_else(|| invalid("missing draft"))?;
        if form.row != input.row_id || form.currency != input.value.currency {
            return Err(invalid("draft identity mismatch"));
        }
        form.state
            .apply_t0_atomic(
                input.client_op_id,
                PasteTsvRange {
                    rows: std::slice::from_ref(&input.row_id),
                    columns: &[&input.field],
                    tsv: &input.value.minor.to_string(),
                },
                &DirectEntry,
            )
            .map_err(|e| invalid(&format!("{e:?}")))
    }
}
