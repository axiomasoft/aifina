//! Coordinate synchronous edits and delayed formula completions on a form.
use aifina_core::PrefixedUlid;

use crate::domain::form_session::{
    EditReceipt, FormError, FormSession as SessionState, PasteTsvRange,
};
use crate::ports::domain_calculator::{Calculation, DomainCalculator};

/// Active form and its domain-specific formula evaluator.
pub struct FormSession<C> {
    state: SessionState,
    calculator: C,
}

impl<C: DomainCalculator> FormSession<C> {
    /// Bind a validated document to its calculator.
    pub fn new(state: SessionState, calculator: C) -> Self {
        Self { state, calculator }
    }

    /// Access committed state for rendering or persistence.
    pub fn state(&self) -> &SessionState {
        &self.state
    }

    /// Apply a complete paste as one revision.
    pub fn paste(
        &mut self,
        op: PrefixedUlid,
        range: PasteTsvRange<'_>,
    ) -> Result<EditReceipt, FormError> {
        self.state.apply_t0_atomic(op, range, &self.calculator)
    }

    /// Publish an asynchronous result fenced to its input revision.
    pub fn finish_cascade(
        &mut self,
        generation: u32,
        result: Calculation,
    ) -> Result<EditReceipt, FormError> {
        self.state.apply_t1(generation, result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        catalog_guard::{CatalogError, CatalogGuard},
        form_session::{DirtyConeDag, DocumentRows},
        grid_window::{
            GridCell, GridCursor, GridRow, GridSnapshot, GridWindowDto, SeekIndex,
            SelectionSummaryDto,
        },
    };
    use crate::ports::domain_calculator::{AccumulatorView, DocState};
    use aifina_core::canonicalize_jcs_bytes;
    use aifina_core::{
        CurrencyCode, MAX_GL_MINOR, Money, MoneyError, RationalRate, RoundingMode, WireMoney,
        apply_rational_rate,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    const CCY: CurrencyCode = CurrencyCode::EUR;
    type TestResult = Result<(), String>;

    fn id(prefix: &str, n: u64) -> Result<PrefixedUlid, String> {
        PrefixedUlid::from_parts(prefix, 0, 0, n).map_err(|e| e.to_string())
    }

    /// A ten percent fee, evaluated only when its input is dirty.
    struct Fee;
    impl DomainCalculator for Fee {
        fn recalculate_t0(
            &self,
            doc: &DocState<'_>,
            cone: &[String],
            accumulators: &AccumulatorView<'_>,
        ) -> Result<Calculation, FormError> {
            let mut result = Calculation::default();
            if cone.iter().any(|column| column == "fee") {
                for (id, field) in doc.edited().keys() {
                    let amount = doc.value(id, field).ok_or(FormError::InvalidRange)?;
                    let fee = apply_rational_rate(
                        amount.minor,
                        RationalRate::new(1, 10)?,
                        RoundingMode::HalfUp,
                    )?;
                    result
                        .patch
                        .insert((id.clone(), "fee".into()), Money::new(fee, CCY)?);
                }
                result.accumulators.insert(
                    "fee_basis".into(),
                    accumulators.total("price").ok_or(FormError::InvalidRange)?,
                );
            }
            Ok(result)
        }
    }

    #[test]
    fn form_grid_smoke_tsv_edit_cycle_and_overflow_atomic() -> TestResult {
        let edges = [("price".into(), "fee".into())];
        assert!(matches!(
            DirtyConeDag::new(
                edges
                    .clone()
                    .into_iter()
                    .chain([("fee".into(), "price".into())])
            ),
            Err(FormError::CyclicFormulaDep)
        ));
        let dag = DirtyConeDag::new(edges).map_err(|e| format!("{e:?}"))?;
        let ids = [id("row", 1)?, id("row", 2)?];
        let rows: DocumentRows = ids
            .iter()
            .cloned()
            .map(|id| (id, BTreeMap::new()))
            .collect();
        let state = SessionState::new(rows, CCY, 2, dag).map_err(|e| format!("{e:?}"))?;
        let mut session = FormSession::new(state, Fee);
        let op = id("cmd", 1)?;
        let range = |tsv| PasteTsvRange {
            rows: &ids,
            columns: &["price"],
            tsv,
        };
        let receipt = session
            .paste(op.clone(), range("12,345\r\n-1.005\r\n"))
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(
            (
                receipt.sequence,
                receipt.cascade_gen,
                &receipt.ack_client_op_id
            ),
            (1, 1, &op)
        );
        let state = session.state();
        assert_eq!(state.rows()[&ids[0]]["price"].minor, 1235);
        assert_eq!(state.rows()[&ids[1]]["price"].minor, -101);
        assert_eq!(state.rows()[&ids[0]]["fee"].minor, 124);
        assert_eq!(state.rows()[&ids[1]]["fee"].minor, -10);
        assert_eq!(
            state.accumulators().total("price").map(|m| m.minor),
            Some(1134)
        );
        assert_eq!(
            state
                .accumulators()
                .calculated("fee_basis")
                .map(|m| m.minor),
            Some(1134)
        );
        let wire = serde_json::to_value(&receipt.patch).map_err(|e| e.to_string())?;
        assert_eq!(
            wire[0],
            json!({"op":"add","path":format!("/rows/{}/fee", ids[0]),"value":{"currency":"EUR","minor":"124"}})
        );
        assert_eq!(wire.as_array().map(Vec::len), Some(4));

        let before = state.rows().clone();
        let totals = canonicalize_jcs_bytes(state.accumulators()).map_err(|e| e.to_string())?;
        let errors = session.paste(id("cmd", 2)?, range("9999999999999.99\n0.01"));
        assert_eq!(
            errors,
            Err(FormError::Money(MoneyError::AmountOutOfRange(
                MAX_GL_MINOR + 1
            )))
        );
        assert_eq!(
            session.finish_cascade(0, Calculation::default()),
            Err(FormError::StaleCascade)
        );
        assert_eq!(session.state().rows(), &before);
        assert_eq!(
            canonicalize_jcs_bytes(session.state().accumulators()).map_err(|e| e.to_string())?,
            totals
        );
        assert_eq!(
            (
                session.state().sequence(),
                session.state().cascade_gen(),
                session.state().ack_client_op_id()
            ),
            (1, 1, Some(&op))
        );
        let mut delayed = Calculation::default();
        delayed
            .patch
            .insert((ids[1].clone(), "fee".into()), Money::zero(CCY));
        let follow = session
            .finish_cascade(1, delayed)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(
            (follow.sequence, follow.cascade_gen, follow.ack_client_op_id),
            (2, 1, op)
        );
        assert_eq!(
            session.state().accumulators().total("fee").map(|m| m.minor),
            Some(124)
        );
        Ok(())
    }

    #[test]
    fn form_grid_smoke_catalog_guard_and_grid_window_jcs() -> TestResult {
        let catalog = CatalogGuard::from_schema().map_err(|e| format!("{e:?}"))?;
        let kpi =
            json!({"id":"balance","component":"AfKpi","label":"Balance","metricKey":"balance"});
        let page = json!({"id":"root","component":"AfPage","children":[kpi]});
        let schema = |root| aifina_ports::UiSchemaDocument {
            form_key: "grid".into(),
            version: 1,
            schema_sha256: String::new(),
            schema_json: json!({"root": root}),
        };
        assert_eq!(catalog.validate_document(&schema(page)), Ok(()));
        assert_eq!(
            catalog.validate_document(&schema(
                json!({"component":"AfPage","children":[{"component":"AfField"}]})
            )),
            Err(CatalogError::IllegalEdge)
        );
        let key = GridCursor {
            sort_key: "a|b".into(),
            ulid: id("row", 1)?,
        };
        let cells =
            BTreeMap::from([("balance".into(), GridCell::Money(WireMoney::new(1235, CCY)))]);
        let snapshot = GridSnapshot {
            query_epoch: 7,
            pinned_watermark: 9_007_199_254_740_993,
        };
        let page = aifina_ports::QueryPage {
            data: json!([GridRow {
                key: key.clone(),
                cells: cells.clone()
            }]),
            next_cursor: Some(format!("a|b|{}", key.ulid)),
        };
        let window = GridWindowDto::from_query_page(snapshot, page, vec![cells])?;
        let bytes = canonicalize_jcs_bytes(&window).map_err(|e| e.to_string())?;
        let mut json: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        assert_eq!(
            json["rows"][0]["cells"]["balance"],
            json!({"currency":"EUR","minor":"1235"})
        );
        assert_eq!(json["pinnedWatermark"], "9007199254740993");
        let decoded: GridWindowDto = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        assert_eq!(decoded, window);
        assert_eq!(
            canonicalize_jcs_bytes(&decoded).map_err(|e| e.to_string())?,
            bytes
        );
        let mut oversized = json.clone();
        let row = &oversized["rows"][0];
        oversized["rows"] = json!(vec![row; crate::domain::grid_window::MAX_WINDOW_ROWS + 1]);
        assert!(serde_json::from_value::<GridWindowDto>(oversized).is_err());
        json["pinnedFooterRows"] = json!([{}, {}, {}]);
        assert!(serde_json::from_value::<GridWindowDto>(json).is_err());
        let mut seek = SeekIndex::new(snapshot);
        seek.record(99_998, &window)?;
        assert_eq!(seek.at_or_before(snapshot, 100_000), Some((99_999, &key)));
        assert_eq!(
            seek.at_or_before(
                GridSnapshot {
                    query_epoch: 8,
                    ..snapshot
                },
                100_000
            ),
            None
        );
        let summary = SelectionSummaryDto::calculate(CCY, [-2, -3].map(|n| WireMoney::new(n, CCY)))
            .map_err(|e| e.to_string())?;
        assert_eq!(summary.sum.minor, -5);
        assert_eq!(summary.average, Some(WireMoney::new(-3, CCY)));
        Ok(())
    }
}
