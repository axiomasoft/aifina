//! Shared write, rollback, replay and restart contract for both metadata hosts.
use aifina_core::{DocumentId, PrefixedUlid};
use serde_json::{Value, json};

/// Command key, stable idempotency key and boundary-free input.
#[derive(Clone)]
pub struct Call {
    /// Registered operation.
    pub key: &'static str,
    /// Stable retry key.
    pub idempotency: String,
    /// Canonicalizable body.
    pub body: Value,
}
impl Call {
    /// Construct a single operation.
    pub fn new(key: &'static str, tag: &str, body: Value) -> Self {
        Self {
            key,
            idempotency: format!("metadata-contract-{tag}"),
            body,
        }
    }
}
/// Inputs and observations retained across a complete host restart.
pub struct DocumentScenario {
    /// Posted document.
    pub id: DocumentId,
    /// Original posting command.
    pub post: Call,
    /// Persisted posting receipt identity.
    pub receipt: String,
    /// Complete observed query page data.
    pub header: Value,
    balance_filters: Value,
}
/// Issue a 200-line sparse edit, exercise rollback, and commit a register posting.
pub async fn exercise(
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<DocumentScenario, String> {
    let id = DocumentId::generate();
    let dir = PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    dispatch(Call::new(
        "register.period.open",
        "period",
        json!({"date":"2026-03-01"}),
    ))
    .await?;
    dispatch(Call::new("doc.draft.create","draft",json!({"docId":id,"docType":"REGISTER_MOVEMENT","directionId":dir,"economicDate":"2026-03-02","currency":"USD"}))).await?;
    let resource = json!({"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000001","itemVariantId":"sku_01J00000000000000000000001"});
    let mut lines = Vec::new();
    for n in 1..=200 {
        lines.push(json!({"id":PrefixedUlid::generate("lin").map_err(|e|e.to_string())?,"quantity":"100000000000","amount":{"minor":"10","currency":"USD"},"tax":{"minor":"0","currency":"USD"},"lineNo":n,"resource":resource}));
    }
    let patch = |rev, add: Value, update: Value, remove: Value| json!({"docId":id,"expectedDraftRevision":rev,"addedLines":add,"updatedLines":update,"removedLineIds":remove});
    dispatch(Call::new(
        "doc.draft.patch_lines",
        "lines",
        patch(0, json!(lines), json!([]), json!([])),
    ))
    .await?;
    let mut missing = lines[0].clone();
    missing["id"] = json!(PrefixedUlid::generate("lin").map_err(|e| e.to_string())?);
    let mut extra = missing.clone();
    extra["id"] = json!(PrefixedUlid::generate("lin").map_err(|e| e.to_string())?);
    assert!(
        dispatch(Call::new(
            "doc.draft.patch_lines",
            "rollback",
            patch(1, json!([extra]), json!([missing]), json!([]))
        ))
        .await
        .is_err()
    );
    lines[0]["amount"]["minor"] = json!("20");
    lines[1]["amount"]["minor"] = json!("20");
    let edit = Call::new(
        "doc.draft.patch_lines",
        "edit",
        patch(1, json!([]), json!(&lines[..2]), json!([lines[199]["id"]])),
    );
    dispatch(edit.clone()).await?;
    assert!(
        dispatch(Call::new(edit.key, "stale", edit.body))
            .await
            .is_err()
    );
    let post = Call::new(
        "doc.register.post",
        "post",
        json!({"docId":id,"expectedDraftRevision":2}),
    );
    let (receipt, replayed) = dispatch(post.clone()).await?;
    assert!(!replayed);
    let header = query("doc.header", json!({"docId":id})).await?;
    assert_eq!(header["status"], "POSTED");
    assert_eq!(header["total"]["minor"], "2010");
    assert_eq!(
        header["lineIds"],
        json!(lines[..199].iter().map(|l| &l["id"]).collect::<Vec<_>>())
    );
    let balance = query(
        "accum.balance_as_of",
        json!({"date":"2026-03-03","directionId":dir,"resource":resource,"currency":"USD"}),
    )
    .await?;
    assert_eq!(balance, json!({"minor":"2010","currency":"USD"}));
    let balance_filters =
        json!({"date":"2026-03-31","directionId":dir,"resource":resource,"currency":"USD"});
    dispatch(Call::new(
        "accum.checkpoint",
        "month",
        json!({"through":"2026-03-31","directionId":dir,"resource":resource,"currency":"USD"}),
    ))
    .await?;
    assert_eq!(
        query("accum.balance_as_of", balance_filters.clone()).await?,
        balance
    );
    crate::number_scenario::exercise(&mut dispatch, &mut query, &dir).await?;
    crate::register_scenario::exercise(&mut dispatch, &mut query, &id).await?;
    Ok(DocumentScenario {
        balance_filters,
        id,
        post,
        receipt,
        header,
    })
}
impl DocumentScenario {
    /// Reissue the unacknowledged post with the same and then a changed payload.
    pub async fn verify_restart(
        &self,
        mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        assert_eq!(
            dispatch(self.post.clone()).await?,
            (self.receipt.clone(), true)
        );
        assert_eq!(
            query("doc.header", json!({"docId":self.id})).await?,
            self.header
        );
        let mut conflict = self.post.clone();
        conflict.body["expectedDraftRevision"] = json!(3);
        assert!(dispatch(conflict).await.is_err());
        let correction = DocumentId::generate();
        let reverse = Call::new(
            "doc.register.reverse",
            "reverse",
            json!({"original":self.id,"docId":correction,"date":"2026-03-15"}),
        );
        dispatch(reverse.clone()).await?;
        let original = query("doc.header", json!({"docId":self.id})).await?;
        assert_eq!(original["number"], self.header["number"]);
        assert_eq!(original["status"], "REVERSED");
        let corrected = query("doc.header", json!({"docId":correction})).await?;
        assert_eq!(corrected["status"], "POSTED");
        assert_ne!(corrected["number"], original["number"]);
        assert_eq!(corrected["total"]["minor"], "-2010");
        assert_eq!(
            query("accum.balance_as_of", self.balance_filters.clone()).await?["minor"],
            "0"
        );
        assert!(dispatch(reverse).await?.1);
        Ok(())
    }
}

/// Expected response to a reused command key with different content.
/// The SDK classifies fingerprint violations separately from native receipt conflicts.
#[must_use]
pub fn idempotency_mismatch_status(expected_code: &str) -> u16 {
    if expected_code == "axioma.idempotency.fingerprint_mismatch" {
        422
    } else {
        assert_eq!(expected_code, "aifina.idempotency.payload_mismatch");
        409
    }
}
