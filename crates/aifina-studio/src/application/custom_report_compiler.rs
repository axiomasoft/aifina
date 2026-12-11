//! Compile signed root and child measures into separate aggregate branches.
use super::bundle_service::{AxiomaIrBundle, items};
use crate::domain::invalid;
use aifina_core::{Money, ProblemDetails};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Transparent storage target for compiled [`CustomReport`] execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportStorageRoute {
    /// Read from Zero-DDL `cst_record` / `cst_lines`.
    ZeroDdlCst {
        /// Fully qualified entity key (`module.entity`).
        entity_key: String,
    },
    /// Read from promoted physical `plg_<short>_<uid8>` table.
    PluginPhysical {
        /// Validated physical table name.
        table_name: String,
        /// Active promotion epoch enforced by `plg_module_epoch`.
        promotion_epoch: i64,
    },
}

/// Signed report with one accumulator per declared measure.
pub struct CustomReport {
    /// Fully qualified entity used in both parameterized branches.
    pub entity: String,
    storage_route: ReportStorageRoute,
    measures: BTreeMap<String, Measure>,
}
struct Measure {
    branch: String,
    kind: String,
    masked: bool,
    total: i128,
    currency: Option<aifina_core::CurrencyCode>,
}
impl CustomReport {
    /// Resolve every measure to exactly one field in the signed report definition.
    pub fn compile(
        b: &AxiomaIrBundle,
        key: &str,
        read_sensitive: bool,
    ) -> Result<Self, ProblemDetails> {
        let ast = &b.ast;
        let spec = items(ast, "reports")
            .find(|r| r["key"] == key)
            .ok_or_else(|| invalid("unknown published report"))?;
        let entity = spec["rootEntity"]
            .as_str()
            .ok_or_else(|| invalid("missing report root"))?;
        let (module, short) = entity
            .rsplit_once('.')
            .ok_or_else(|| invalid("invalid report root"))?;
        let root = items(ast, "documents")
            .chain(items(ast, "catalogs"))
            .find(|e| ast["moduleKey"] == module && e["key"] == short)
            .ok_or_else(|| invalid("unknown report root"))?;
        let mut measures = BTreeMap::new();
        for (branch, f) in items(root, "fields")
            .chain(items(root, "headerFields"))
            .map(|f| ("", f))
            .chain(
                items(root, "lineCollections")
                    .filter(|c| items(spec, "childAggregateBranches").any(|k| k == &c["key"]))
                    .flat_map(|c| {
                        items(c, "fields").map(move |f| (c["key"].as_str().unwrap_or_default(), f))
                    }),
            )
        {
            if !items(spec, "measures").any(|k| k == &f["key"]) {
                continue;
            }
            let key = f["key"]
                .as_str()
                .ok_or_else(|| invalid("invalid measure key"))?;
            let kind = f["kind"]
                .as_str()
                .ok_or_else(|| invalid("invalid measure type"))?;
            if !matches!(kind, "money_minor" | "qty_scaled11")
                || measures
                    .insert(
                        key.into(),
                        Measure {
                            branch: branch.into(),
                            kind: kind.into(),
                            masked: !read_sensitive && f["isSensitive"] != false,
                            total: 0,
                            currency: None,
                        },
                    )
                    .is_some()
            {
                return Err(invalid("unsupported or ambiguous report measure"));
            }
        }
        if measures.len() != items(spec, "measures").count() {
            return Err(invalid("unresolved report measure"));
        }
        Ok(Self {
            entity: entity.into(),
            storage_route: ReportStorageRoute::ZeroDdlCst {
                entity_key: entity.into(),
            },
            measures,
        })
    }

    /// Current storage route (`ZeroDdlCst` prior to cutover, `PluginPhysical` post-cutover).
    #[must_use]
    pub fn storage_route(&self) -> &ReportStorageRoute {
        &self.storage_route
    }

    /// Re-routes report execution to a promoted physical table or back to `cst_*`.
    #[must_use]
    pub fn with_storage_route(mut self, route: ReportStorageRoute) -> Self {
        self.storage_route = route;
        self
    }

    /// Computes the transparent read route for a given entity promotion state.
    #[must_use]
    pub fn route_for_state(
        entity_key: &str,
        physical_table_name: Option<&str>,
        read_from_plg: bool,
        promotion_epoch: i64,
    ) -> ReportStorageRoute {
        match (read_from_plg, physical_table_name) {
            (true, Some(table)) if promotion_epoch > 0 => ReportStorageRoute::PluginPhysical {
                table_name: table.to_owned(),
                promotion_epoch,
            },
            _ => ReportStorageRoute::ZeroDdlCst {
                entity_key: entity_key.to_owned(),
            },
        }
    }
    /// Accumulate each visible row exactly once at its own grain.
    pub fn accumulate(&mut self, branch: &str, data: &str) -> Result<(), ProblemDetails> {
        let row: Value = serde_json::from_str(data).map_err(invalid)?;
        for (key, m) in &mut self.measures {
            if m.branch != branch || m.masked || row[key].is_null() {
                continue;
            }
            let n = if m.kind == "money_minor" {
                let money: Money = serde_json::from_value(row[key].clone()).map_err(invalid)?;
                if m.currency
                    .replace(money.currency)
                    .is_some_and(|c| c != money.currency)
                {
                    return Err(invalid("mixed measure currencies"));
                }
                i128::from(money.minor)
            } else {
                row[key]
                    .as_str()
                    .ok_or_else(|| invalid("expected scaled quantity string"))?
                    .parse()
                    .map_err(invalid)?
            };
            m.total = m
                .total
                .checked_add(n)
                .ok_or_else(|| invalid("report overflow"))?;
        }
        Ok(())
    }
    /// Canonical wire-ready totals. Protected fields are null.
    pub fn result(self) -> Result<BTreeMap<String, Value>, ProblemDetails> {
        self.measures
            .into_iter()
            .map(|(k, m)| {
                let value = if m.masked {
                    Value::Null
                } else if let Some(currency) = m.currency {
                    json!(
                        Money::new(i64::try_from(m.total).map_err(invalid)?, currency)
                            .map_err(invalid)?
                    )
                } else if m.kind == "money_minor" {
                    Value::Null
                } else {
                    json!(m.total.to_string())
                };
                Ok((k, value))
            })
            .collect()
    }
}
