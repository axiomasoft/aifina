//! Bind the signed archive reader while keeping the local adapter API stable.
use aifina_analytics::adapters::month_close;
use aifina_core::{CurrencyCode, ProblemDetails};
use aifina_ledger::{
    domain::month_close::inputs::PrecheckFacts, ports::month_close::MonthCloseStageData,
};
pub use month_close::{PACK_SQL, schedule};

/// Evaluate the controls against the same snapshot used to read the schedule.
pub fn findings(
    period: &str,
    currency: CurrencyCode,
    sd: MonthCloseStageData,
    live: PrecheckFacts,
    bytes: Option<&[u8]>,
) -> Result<serde_json::Value, ProblemDetails> {
    findings_with_scope(period, "", "", currency, sd, live, bytes)
}

/// Evaluate controls with explicit `(org_id, book_code)` scope so v2 finding references stay confirmed.
pub fn findings_with_scope(
    period: &str,
    org_id: &str,
    book_code: &str,
    currency: CurrencyCode,
    sd: MonthCloseStageData,
    live: PrecheckFacts,
    bytes: Option<&[u8]>,
) -> Result<serde_json::Value, ProblemDetails> {
    let report = month_close::findings_with_scope(
        period,
        org_id,
        book_code,
        currency,
        sd,
        live,
        bytes,
        |archive| aifina_tax_host::atcp_archive::read_pack(archive).map(|pack| pack.files),
    )?;
    serde_json::to_value(report).map_err(|e| {
        ProblemDetails::from_code("aifina.copilot.invalid_month_close_inputs", e.to_string())
            .with_status(422)
    })
}
