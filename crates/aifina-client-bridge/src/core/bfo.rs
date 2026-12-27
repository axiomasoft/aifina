use super::SqliteLocalCommandBus;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_store_sqlite::engines::bfo;
impl SqliteLocalCommandBus {
    pub(super) async fn prepare_bfo(
        &self,
        ctx: &TenantCtx,
        key: &str,
        body: &str,
    ) -> Result<Option<bfo::Prepared>, ProblemDetails> {
        if key != bfo::GENERATE {
            return Ok(None);
        }
        let query = crate::adapters::NativeSemanticQuery(self.host.clone());
        bfo::prepare(&query, self.cas.as_ref(), ctx, body)
            .await
            .map(Some)
    }
}
pub(super) fn aggregate_id(result: &str) -> Result<String, ProblemDetails> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Receipt {
        aggregate_id: Option<String>,
        receipt_id: Option<String>,
        attempt_id: Option<String>,
        review_id: Option<String>,
        intent_key: Option<String>,
    }
    let parsed: Receipt = serde_json::from_str(result)
        .map_err(|e| ProblemDetails::from_code("aifina.tax.invalid_receipt", e.to_string()))?;
    parsed
        .aggregate_id
        .or(parsed.receipt_id)
        .or(parsed.attempt_id)
        .or(parsed.review_id)
        .or(parsed.intent_key)
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.tax.invalid_receipt",
                "receipt missing aggregateId, receiptId, or attemptId",
            )
        })
}

#[cfg(feature = "test-hooks")]
impl crate::api::AifinaLocalCore {
    /// Borrow the active host's custody port for interrupted filing tests.
    #[doc(hidden)]
    pub fn statement_custody(&self) -> &dyn aifina_ports::FileCustodyPort {
        self.engine.cas.as_ref()
    }
}
