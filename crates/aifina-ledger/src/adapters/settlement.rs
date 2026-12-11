//! Typed CQRS command adapter for settlement operations (`#![forbid(unsafe_code)]`, 0 `serde_json::Value`).

use aifina_core::{ProblemDetails, canonicalize_jcs_string, scan_json_strict};

use crate::adapters::fx;
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_commands::{
    ConfigureSettlementAccountsCommand, SettlementConfig,
};
use crate::domain::settlement::{PinnedAdvanceVatCoordinator, invalid_settlement};
use crate::ports::fx::FxValuationRepository;
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementRepository};

/// Authorization capability required by each registered settlement or FX command.
#[must_use]
pub fn ability(key: &str) -> Option<&'static str> {
    if let Some(a) = fx::ability(key) {
        return Some(a);
    }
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

/// Authorization capability required by each registered settlement or FX semantic query.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    if let Some(a) = fx::query_ability(key) {
        return Some(a);
    }
    match key {
        "fin.open_items"
        | "fin.settlement_batches"
        | "fin.settlement_allocations"
        | "fin.settlement_balances" => Some("ledger.entry.read"),
        _ => None,
    }
}

/// Decodes and dispatches a registered settlement command inside the caller's admitted transaction
/// (preserves P3.4 `SettlementRepository` contract for non-FX callers).
pub async fn dispatch<R: SettlementRepository>(
    repo: &mut R,
    key: &str,
    payload_jcs: &str,
    now_ms: i64,
    config: SettlementConfig,
) -> Result<Option<String>, ProblemDetails> {
    dispatch_with_coordinator(
        repo,
        &PinnedAdvanceVatCoordinator,
        key,
        payload_jcs,
        now_ms,
        config,
    )
    .await
}

/// Decodes and dispatches a registered settlement command with a caller-supplied [`AdvanceVatCoordinatorPort`].
pub async fn dispatch_with_coordinator<R: SettlementRepository, V: AdvanceVatCoordinatorPort>(
    repo: &mut R,
    vat: &V,
    key: &str,
    payload_jcs: &str,
    now_ms: i64,
    config: SettlementConfig,
) -> Result<Option<String>, ProblemDetails> {
    if ability(key).is_none() || fx::ability(key).is_some() {
        return Ok(None);
    }
    scan_json_strict(payload_jcs.as_bytes()).map_err(|e| {
        invalid_settlement("aifina.validation.invalid_payload", format!("{key}: {e}"))
    })?;
    let mut engine = SettlementAllocationEngine::new(repo, vat, config);
    if key == "settlement.accounts.configure" {
        let cmd: ConfigureSettlementAccountsCommand = serde_json::from_str(payload_jcs)
            .map_err(|e| invalid_settlement("aifina.validation.invalid_payload", e.to_string()))?;
        return canonicalize_jcs_string(&engine.configure_accounts(cmd, now_ms).await?)
            .map(Some)
            .map_err(|e| invalid_settlement("aifina.ledger.invalid_receipt", e.to_string()));
    }
    let receipt = match key {
        "settlement.invoice.post" => {
            engine
                .post_invoice(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.payment.post" => {
            engine
                .post_payment(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.batch.unallocate" => {
            engine
                .unallocate_batch(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.item.write_off" => {
            engine
                .write_off_item(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.tripartite.net" => {
            engine
                .tripartite_netting(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        _ => return Ok(None),
    };
    canonicalize_jcs_string(&receipt)
        .map(Some)
        .map_err(|e| invalid_settlement("aifina.ledger.invalid_receipt", e.to_string()))
}

/// Decodes and dispatches registered settlement and FX commands on production Dual-DB repositories.
pub async fn dispatch_with_fx<R: FxValuationRepository>(
    repo: &mut R,
    key: &str,
    payload_jcs: &str,
    now_ms: i64,
    config: SettlementConfig,
) -> Result<Option<String>, ProblemDetails> {
    dispatch_with_fx_and_coordinator(
        repo,
        &PinnedAdvanceVatCoordinator,
        key,
        payload_jcs,
        now_ms,
        config,
    )
    .await
}

/// Decodes and dispatches registered settlement and FX commands with a caller-supplied [`AdvanceVatCoordinatorPort`].
pub async fn dispatch_with_fx_and_coordinator<
    R: FxValuationRepository,
    V: AdvanceVatCoordinatorPort,
>(
    repo: &mut R,
    vat: &V,
    key: &str,
    payload_jcs: &str,
    now_ms: i64,
    config: SettlementConfig,
) -> Result<Option<String>, ProblemDetails> {
    if let Some(res) = fx::dispatch(repo, key, payload_jcs, now_ms).await? {
        return Ok(Some(res));
    }
    if ability(key).is_none() {
        return Ok(None);
    }
    scan_json_strict(payload_jcs.as_bytes()).map_err(|e| {
        invalid_settlement("aifina.validation.invalid_payload", format!("{key}: {e}"))
    })?;
    let mut engine = SettlementAllocationEngine::new(repo, vat, config);
    if key == "settlement.accounts.configure" {
        return canonicalize_jcs_string(
            &engine
                .configure_accounts(parse_payload(payload_jcs)?, now_ms)
                .await?,
        )
        .map(Some)
        .map_err(|e| invalid_settlement("aifina.ledger.invalid_receipt", e.to_string()));
    }
    let receipt = match key {
        "settlement.invoice.post" => {
            engine
                .post_invoice_with_fx(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.payment.post" => {
            engine
                .post_payment_with_fx(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.batch.unallocate" => {
            engine
                .unallocate_batch_with_fx(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.item.write_off" => {
            engine
                .write_off_item(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        "settlement.tripartite.net" => {
            engine
                .tripartite_netting(parse_payload(payload_jcs)?, now_ms)
                .await?
        }
        _ => return Ok(None),
    };
    canonicalize_jcs_string(&receipt)
        .map(Some)
        .map_err(|e| invalid_settlement("aifina.ledger.invalid_receipt", e.to_string()))
}

pub(super) fn parse_payload<T: serde::de::DeserializeOwned>(
    raw: &str,
) -> Result<T, ProblemDetails> {
    serde_json::from_str(raw)
        .map_err(|e| invalid_settlement("aifina.validation.invalid_payload", e.to_string()))
}
