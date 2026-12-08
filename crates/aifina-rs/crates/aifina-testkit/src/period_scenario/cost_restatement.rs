//! Mixed prior-year allocations keep the strongest reconciliation reason in either traversal order.
use super::{statutory_flows::money, vat_and_cost_flows::VatAndCostContext};
use crate::document_scenario::Call;
use aifina_core::{DocumentId, PrefixedUlid};
use serde_json::{Value, json};

pub(super) async fn verify(
    ctx: &VatAndCostContext<'_>,
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    for (first, last) in [(2, 1), (1, 2)] {
        let lot = PrefixedUlid::generate("lot").map_err(|e| e.to_string())?;
        let doc = DocumentId::generate();
        dispatch(Call::new("doc.draft.create", &format!("restatement-doc-{first}"), json!({
            "docId":doc,"docType":"PRIMARY_ACT","directionId":ctx.dir,"economicDate":"2024-11-18","currency":"RUB"
        }))).await?;
        let retained = |key: &str, qty: i32| {
            json!({
                "nodeKey": key, "accountCode":"90.02.1", "mgmtAccountCode":"M.COGS",
                "targetEconomicDate":"2024-11-18", "quantity":qty.to_string()
            })
        };
        dispatch(Call::new("ledger.stock.record_lot_lineage", &format!("restatement-lot-{first}"), json!({
            "lotId":lot, "rootNode":"lot", "initialQty":"3",
            "transfers":[{"from":"lot","to":"first","quantity":first.to_string()},{"from":"lot","to":"last","quantity":last.to_string()}],
            "retained":[retained("first",first), retained("last",last)]
        }))).await?;
        let (entry, _) = dispatch(Call::new("ledger.period.post_cost_adjustment", &format!("restatement-freight-{first}"), json!({
            "documentId":doc,"lotId":lot,"economicDate":"2024-11-18","docSignedOn":"2026-05-19","occurredOn":"2026-05-19",
            "deltaCost":money(15_000_000),"hotSlots":ctx.hot_slots,"inventoryDimensionSetId":ctx.inv_set,
            "inventoryExtraDims":ctx.inv_extra,"reason":"allocate prior-year freight"
        }))).await?;
        let group = query("fin.journal_entry", json!({"entryId":entry})).await?;
        assert_eq!(
            group["posting"]["reconBridgeCode"],
            "PRIOR_PERIOD_RESTATEMENT_84"
        );
        let deltas = query("fin.tax_amended_delta", json!({"sourceDocumentId":doc})).await?;
        let rows = deltas.as_array().ok_or("missing tax amendments")?;
        assert_eq!(rows.len(), 2);
        for (index, weight) in [(1, first), (2, last)] {
            let row = rows
                .iter()
                .find(|row| row["sourceLineNo"] == index)
                .ok_or("missing amended source line")?;
            assert_eq!(row["sourceEntryId"], entry);
            assert_eq!(row["baseDelta"], money(-5_000_000 * i64::from(weight)));
            assert_eq!(row["taxDelta"], money(-1_000_000 * i64::from(weight)));
        }
        let lines = group["posting"]["entries"][0]["lines"]
            .as_array()
            .ok_or("missing statutory cost lines")?;
        for (role, amount) in [("84.01", 10_000_000), ("91.02", 5_000_000)] {
            let account = &ctx.versions[role];
            assert!(
                lines
                    .iter()
                    .any(|line| line["leg"]["accountVersionId"] == *account
                        && line["leg"]["amount"] == money(amount)),
                "missing {role} allocation"
            );
        }
    }
    Ok(())
}
