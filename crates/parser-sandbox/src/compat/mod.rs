//! Transitional domain-worker compatibility adapters isolated out of the generic sandbox core.
//!
//! New callers should import `aifina_tax_host::atcp_archive` directly and register domain workers
//! through [`crate::WorkerDispatchRegistry`]. These adapters remain solely for downstream country
//! pack crates scheduled for cleanup in Wave U1/U4.

use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_ports::tabular::BankFileCatalog;

use crate::registry::{FnWorkerHandler, WorkerDispatchRegistry};

pub mod atcp_archive;
pub(crate) mod bank_statement_worker;

/// Operation key used when registering the legacy bank-statement parser in [`WorkerDispatchRegistry`].
pub const LEGACY_BANK_STATEMENT_OP: &str = "compat.bank_statement.parse";

/// Registers the legacy bank-statement parser into `registry` via [`WorkerDispatchRegistry`].
pub fn register_legacy_bank_statement_worker(
    registry: &mut WorkerDispatchRegistry,
) -> Result<(), ProblemDetails> {
    registry.register(
        LEGACY_BANK_STATEMENT_OP,
        Arc::new(FnWorkerHandler(
            |params: &serde_json::Value, body: &[u8]| {
                let catalog: BankFileCatalog =
                    serde::Deserialize::deserialize(params).map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.bank.invalid_statement",
                            format!("invalid BankFileCatalog params: {e}"),
                        )
                        .with_status(422)
                    })?;
                let parsed = bank_statement_worker::parse(&catalog, body)?;
                serde_json::to_value(&parsed).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.bank.invalid_statement",
                        format!("failed to serialize ParsedBankFile: {e}"),
                    )
                    .with_status(422)
                })
            },
        )),
    )
}

/// Dispatches a legacy `ParseBankStatement` request through [`WorkerDispatchRegistry`].
pub(crate) fn dispatch_legacy_bank_statement(
    catalog: &BankFileCatalog,
    body: &[u8],
) -> Result<serde_json::Value, ProblemDetails> {
    let mut registry = WorkerDispatchRegistry::new();
    register_legacy_bank_statement_worker(&mut registry)?;
    let params = serde_json::to_value(catalog).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.bank.invalid_statement",
            format!("invalid BankFileCatalog: {e}"),
        )
        .with_status(422)
    })?;
    registry
        .dispatch(LEGACY_BANK_STATEMENT_OP, &params, body)
        .unwrap_or_else(|| {
            Err(ProblemDetails::from_code(
                "aifina.bank.invalid_statement",
                "bank statement worker handler not registered",
            ))
        })
}
