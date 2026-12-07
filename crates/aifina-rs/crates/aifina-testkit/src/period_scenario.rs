//! Shared close, stale epoch and persisted receipt assertions for both journal hosts.
use super::document_scenario::Call;
use serde_json::{Value, json};

/// Create an explicit month-close command for an initially absent period.
pub fn close() -> Call {
    Call::new(
        "ledger.period.soft_close",
        "book-close",
        json!({"periodDate":"2026-03-31","bookCode":"RSBU","expectedEpoch":1,"reason":"review completed"}),
    )
}
/// Verify state, replay identity and denial of a second close against the same epoch.
pub async fn verify(
    receipt: &str,
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let state = query(
        "fin.period_lock",
        json!({"bookCode":"RSBU","periodDate":"2026-03-31"}),
    )
    .await?;
    assert_eq!(
        state,
        json!({"bookCode":"RSBU","postingPeriod":"2026-03","lockStatus":"SOFT_CLOSED","lockEpoch":2})
    );
    assert_eq!(dispatch(close()).await?, (receipt.to_owned(), true));
    let mut stale = close();
    stale.idempotency.push_str("-again");
    assert!(dispatch(stale).await.is_err());
    let mut conflict = close();
    conflict.body["reason"] = json!("changed after commit");
    assert!(dispatch(conflict).await.is_err());
    Ok(())
}
