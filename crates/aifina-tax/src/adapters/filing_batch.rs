//! One ordered prefetch supplies the component, CEL controls and durable replay.
use super::{
    returns::ReturnRequest,
    storage::{Row, amount, field, missing},
};
use crate::{
    domain::{
        cel::Aggregates,
        pack::{Form, PackData},
        return_inputs::ReturnInputOrigin,
    },
    ports::TaxStorePort,
};
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TaxId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Persisted `v2` binding metadata embedded inside `input_snapshot_jcs`.
///
/// Legacy `v1` snapshots omit this field so readers never infer `close_run_id` by date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BoundSnapshotMeta {
    pub(super) schema_version: String,
    pub(super) origin: ReturnInputOrigin,
    pub(super) input_bundle_sha256: String,
    pub(super) bound_close_run_ids: BTreeMap<String, PrefixedUlid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) base_snapshot_id: Option<TaxId>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Batch {
    pub(super) rows: Vec<Row>,
    pub(super) boxes: BTreeMap<String, Money>,
    cells: BTreeMap<String, BTreeMap<String, Money>>,
    history: Vec<Prior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) bound_meta: Option<BoundSnapshotMeta>,
}
#[derive(Serialize, Deserialize)]
struct Prior {
    form: String,
    period: String,
    status: String,
    cells: BTreeMap<String, BTreeMap<String, Money>>,
}

pub(super) async fn prefetch<S: TaxStorePort>(
    db: &mut S,
    org: &str,
    input: &ReturnRequest,
    now: i64,
    currency: CurrencyCode,
    form: &Form,
) -> Result<Batch, ProblemDetails> {
    let mut batch = Batch {
        rows: vec![],
        boxes: BTreeMap::new(),
        cells: BTreeMap::new(),
        history: vec![],
        bound_meta: None,
    };
    for mut row in db
        .rows(
            S::PERIOD_INPUTS,
            vec![
                org.into(),
                input.filing_unit_id.as_str().into(),
                input.period.as_str().into(),
                now.into(),
                input.form_code.as_str().into(),
            ],
        )
        .await?
    {
        match field(&row, "kind")? {
            "filing" => {
                #[derive(Deserialize)]
                struct Cells {
                    cells: BTreeMap<String, BTreeMap<String, Money>>,
                }
                let cells: Cells = serde_json::from_str(field(&row, "extra")?).map_err(missing)?;
                batch.history.push(Prior {
                    form: field(&row, "form")?.into(),
                    period: field(&row, "period")?.into(),
                    status: field(&row, "status")?.into(),
                    cells: cells.cells,
                });
                continue;
            }
            "leg" => {
                let value = Money::new(
                    amount(&row, "minor")?
                        .checked_mul(amount(&row, "sign")?)
                        .ok_or_else(|| missing("signed tax overflow"))?,
                    CurrencyCode::parse(field(&row, "currency")?).map_err(missing)?,
                )
                .map_err(missing)?;
                let sum = batch
                    .boxes
                    .entry(field(&row, "tag")?.into())
                    .or_insert(Money::zero(currency));
                *sum = sum.checked_add(value).map_err(missing)?;
            }
            "close" => {
                for (column, label) in [
                    ("minor", "book_minor"),
                    ("basis", "tax_book_minor"),
                    ("extra", "taxable_difference_minor"),
                    ("status", "deductible_difference_minor"),
                ] {
                    if let Some(value) = row.remove(column) {
                        row.insert(label.into(), value);
                    }
                }
            }
            _ => return Err(missing("unknown batch row")),
        }
        batch.rows.push(row);
    }
    for (section, lines) in &form.cells {
        let map = batch.cells.entry(section.clone()).or_default();
        for (line, tag) in lines {
            map.insert(
                line.clone(),
                *batch.boxes.get(tag).unwrap_or(&Money::zero(currency)),
            );
        }
    }
    Ok(batch)
}
fn month(period: &str) -> Option<i64> {
    let date = BusinessDate::parse(&format!("{period}-01"))
        .ok()?
        .to_string();
    Some(date.get(..4)?.parse::<i64>().ok()? * 12 + date.get(5..7)?.parse::<i64>().ok()?)
}
impl Batch {
    pub(super) fn aggregates(
        &self,
        input: &ReturnRequest,
        data: &PackData,
    ) -> Result<Aggregates, ProblemDetails> {
        let mut a = Aggregates {
            tags: self
                .boxes
                .iter()
                .map(|(k, m)| (k.clone(), m.minor))
                .collect(),
            ..Default::default()
        };
        for (section, lines) in &self.cells {
            for (line, m) in lines {
                a.cells.insert((section.clone(), line.clone()), m.minor);
            }
        }
        for r in &self.rows {
            if field(r, "kind")? != "leg" {
                continue;
            }
            for (column, key) in [("minor", "tax_minor"), ("basis", "base_minor")] {
                let v = amount(r, column)?
                    .checked_mul(amount(r, "sign")?)
                    .ok_or_else(|| missing("signed basis overflow"))?;
                for (map, filter) in [(&mut a.rows, ""), (&mut a.groups, field(r, "tag")?)] {
                    let sum = map
                        .entry(("tax_ledger_entry".into(), key.into(), filter.into()))
                        .or_default();
                    *sum = sum
                        .checked_add(v)
                        .ok_or_else(|| missing("aggregate overflow"))?;
                }
            }
        }
        for p in &self.history {
            a.submissions
                .insert((p.form.clone(), p.period.clone(), p.status.clone()));
            let Some(shift) = month(&p.period)
                .zip(month(&input.period))
                .map(|(x, y)| x - y)
            else {
                continue;
            };
            for (section, lines) in &p.cells {
                for (line, m) in lines {
                    a.peers.insert(
                        ((p.form.clone(), section.clone(), line.clone()), shift),
                        m.minor,
                    );
                    if shift == -1 && p.form == input.form_code {
                        a.previous.insert((section.clone(), line.clone()), m.minor);
                    }
                }
            }
        }
        for (catalog, keys) in &data.catalog_attrs {
            for (k, attrs) in keys {
                for (attribute, v) in attrs {
                    a.catalog
                        .insert((catalog.clone(), k.clone(), attribute.clone()), v.clone());
                }
            }
        }
        Ok(a)
    }
}
