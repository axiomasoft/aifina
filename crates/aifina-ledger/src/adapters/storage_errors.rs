//! Maps storage guard violations to the public document and journal error contracts.

use aifina_core::ProblemDetails;

/// Classifies a journal guard error while preserving its storage detail.
pub fn journal(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    let code = if detail.contains("I3_STORNO_OVERFLOW")
        || detail.contains("fin_entry_full_storno_once_uq")
        || detail.contains(
            "fin_journal_entry.org_id, fin_journal_entry.book_code, fin_journal_entry.reversal_of_id",
        )
    {
        "aifina.ledger.storno_overflow"
    } else if detail.contains("ERR_STORNO_REQUIRES_UNALLOCATION") {
        "aifina.ledger.storno_requires_unallocation"
    } else if detail.contains("ERR_PERIOD_CLOSED") || detail.contains("ERR_TAX_PERIOD_CLOSED") {
        "aifina.ledger.period_closed"
    } else if detail.contains("ERR_RECON_BRIDGE_VIOLATION") {
        "aifina.ledger.recon_bridge_violation"
    } else if detail.contains("ERR_NU_NOT_TRACKED_ON_ACCOUNT") {
        "aifina.ledger.nu_not_tracked_on_account"
    } else if detail.contains("ERR_STORNO_ANALYTIC_MISMATCH") {
        "aifina.ledger.storno_analytic_mismatch"
    } else {
        "aifina.ledger.storage_error"
    };
    aifina_core::problem_from_code(code, detail).with_status(
        if code == "aifina.ledger.storage_error" {
            500
        } else {
            409
        },
    )
}

/// Classifies a metadata constraint failure on either storage engine.
pub fn metadata(error: impl ToString) -> ProblemDetails {
    let detail = error.to_string();
    if detail.contains("ERR_TEMPORAL_OVERLAP") || detail.contains("active_slice") {
        return ProblemDetails::from_code(
            "aifina.metadata.temporal_overlap",
            "Overlapping version",
        )
        .with_status(409);
    }
    if detail.contains("ERR_IMMUTABLE_POSTED_DOC") {
        return ProblemDetails::from_code(
            "aifina.ledger.immutable_posted_doc",
            "Posted document is immutable",
        )
        .with_status(409);
    }
    ProblemDetails::from_code("aifina.metadata.storage_error", detail)
}
