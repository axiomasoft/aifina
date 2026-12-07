//! Gapless allocation after both accepted and rejected postings.
use crate::document_scenario::Call;
use aifina_core::{DocumentId, PrefixedUlid};
use serde_json::{Value, json};

/// Build one draft document without invoking the allocator.
pub async fn prepare(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    direction: &PrefixedUlid,
    resources: &[(Value, i64)],
    kind: &str,
) -> Result<DocumentId, String> {
    let doc = DocumentId::generate();
    dispatch(Call::new("doc.draft.create", &format!("{doc}-draft"), json!({"docId":doc,"docType":kind,"directionId":direction,"economicDate":"2026-03-02","currency":"USD"}))).await?;
    let mut lines = Vec::new();
    for (i, (resource, micro)) in resources.iter().enumerate() {
        lines.push(json!({"id":PrefixedUlid::generate("lin").map_err(|e|e.to_string())?,
            "quantity":(i128::from(*micro)*100_000).to_string(),"amount":{"minor":micro.to_string(),"currency":"USD"},"tax":{"minor":"0","currency":"USD"},"lineNo":i+1,"resource":resource}));
    }
    dispatch(Call::new("doc.draft.patch_lines",&format!("{doc}-lines"),json!({"docId":doc,"expectedDraftRevision":0,"addedLines":lines,"updatedLines":[],"removedLineIds":[]}))).await?;
    Ok(doc)
}
/// Stable retry identity for the prepared draft.
pub fn post(doc: &DocumentId) -> Call {
    Call::new(
        "doc.register.post",
        &format!("{doc}-post"),
        json!({"docId":doc,"expectedDraftRevision":1}),
    )
}
pub(crate) async fn exercise(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    direction: &PrefixedUlid,
) -> Result<(), String> {
    let resource = json!({"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000006","itemVariantId":"sku_01J00000000000000000000009"});
    let disabled = prepare(dispatch, direction, &[(resource.clone(), 16)], "INVOICE").await?;
    assert!(dispatch(post(&disabled)).await.is_err());
    let mut previous = None;
    for attempt in 1..=10 {
        let rejected = matches!(attempt, 4 | 7);
        let qty = if rejected { -10000 } else { 16 };
        let doc = prepare(
            dispatch,
            direction,
            &[(resource.clone(), qty)],
            "REGISTER_MOVEMENT",
        )
        .await?;
        let result = dispatch(post(&doc)).await;
        let header = query("doc.header", json!({"docId":doc})).await?;
        if rejected {
            assert!(result.is_err());
            assert_eq!(header["number"], Value::Null);
            assert_eq!(header["status"], "DRAFT");
        } else {
            result?;
            let printed = header["number"].as_str().ok_or("missing posted number")?;
            let (_, suffix) = printed.rsplit_once('-').ok_or("missing sequence suffix")?;
            let n = suffix.parse::<u64>().map_err(|e| e.to_string())?;
            if let Some(last) = previous {
                assert_eq!(n, last + 1);
            }
            previous = Some(n);
        }
    }
    Ok(())
}
