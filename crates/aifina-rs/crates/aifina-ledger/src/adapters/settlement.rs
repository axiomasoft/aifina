//! Typed CQRS command adapter for settlement operations (`#![forbid(unsafe_code)]`, 0 `serde_json::Value`).

use aifina_core::{ProblemDetails, canonicalize_jcs_string, scan_json_strict};

use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_commands::{
    ConfigureSettlementAccountsCommand, PostSettlementInvoiceCommand, PostSettlementPaymentCommand,
    SettlementConfig, TripartiteNettingCommand, UnallocateBatchCommand, WriteOffOpenItemCommand,
};
use crate::domain::settlement::{PinnedAdvanceVatCoordinator, invalid_settlement};
use crate::ports::settlement::SettlementRepository;

/// Authorization capability required by each registered settlement command.
#[must_use]
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        "settlement.accounts.configure" => Some("ledger.coa.manage"),
        "settlement.invoice.post"
        | "settlement.payment.post"
        | "settlement.item.write_off"
        | "settlement.tripartite.net" => Some("ledger.entry.post"),
        "settlement.batch.unallocate" => Some("ledger.entry.reverse"),
        _ => None,
    }
}

/// Authorization capability required by each registered settlement semantic query.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    match key {
        "fin.open_items"
        | "fin.settlement_batches"
        | "fin.settlement_allocations"
        | "fin.settlement_balances" => Some("ledger.entry.read"),
        _ => None,
    }
}

/// Decodes and dispatches a registered settlement command inside the caller's admitted transaction.
pub async fn dispatch<R: SettlementRepository>(
    repo: &mut R,
    key: &str,
    payload_jcs: &str,
    now_ms: i64,
    config: SettlementConfig,
) -> Result<Option<String>, ProblemDetails> {
    if ability(key).is_none() {
        return Ok(None);
    }
    scan_json_strict(payload_jcs.as_bytes()).map_err(|e| {
        invalid_settlement("aifina.validation.invalid_payload", format!("{key}: {e}"))
    })?;
    let vat = PinnedAdvanceVatCoordinator;
    let mut engine = SettlementAllocationEngine::new(repo, &vat, config);
    if key == "settlement.accounts.configure" {
        let cmd: ConfigureSettlementAccountsCommand = serde_json::from_str(payload_jcs)
            .map_err(|e| invalid_settlement("aifina.validation.invalid_payload", e.to_string()))?;
        let receipt = engine.configure_accounts(cmd, now_ms).await?;
        return canonicalize_jcs_string(&receipt)
            .map(Some)
            .map_err(|e| invalid_settlement("aifina.ledger.invalid_receipt", e.to_string()));
    }
    let receipt = match key {
        "settlement.invoice.post" => {
            let cmd: PostSettlementInvoiceCommand =
                serde_json::from_str(payload_jcs).map_err(|e| {
                    invalid_settlement("aifina.validation.invalid_payload", e.to_string())
                })?;
            engine.post_invoice(cmd, now_ms).await?
        }
        "settlement.payment.post" => {
            let cmd: PostSettlementPaymentCommand =
                serde_json::from_str(payload_jcs).map_err(|e| {
                    invalid_settlement("aifina.validation.invalid_payload", e.to_string())
                })?;
            engine.post_payment(cmd, now_ms).await?
        }
        "settlement.batch.unallocate" => {
            let cmd: UnallocateBatchCommand = serde_json::from_str(payload_jcs).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?;
            engine.unallocate_batch(cmd, now_ms).await?
        }
        "settlement.item.write_off" => {
            let cmd: WriteOffOpenItemCommand = serde_json::from_str(payload_jcs).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?;
            engine.write_off_item(cmd, now_ms).await?
        }
        "settlement.tripartite.net" => {
            let cmd: TripartiteNettingCommand = serde_json::from_str(payload_jcs).map_err(|e| {
                invalid_settlement("aifina.validation.invalid_payload", e.to_string())
            })?;
            engine.tripartite_netting(cmd, now_ms).await?
        }
        _ => return Ok(None),
    };
    canonicalize_jcs_string(&receipt)
        .map(Some)
        .map_err(|e| invalid_settlement("aifina.ledger.invalid_receipt", e.to_string()))
}
