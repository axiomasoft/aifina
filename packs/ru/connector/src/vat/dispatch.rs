//! Shared CQRS command dispatcher for RU VAT 2026 operational books (`PP No. 26`).
//!
//! Zero DB drivers, zero hardcoded rates/CoA: both PG 19 and SQLite3MC stores delegate here
//! inside their active writer transaction (`TenantTx` / `LocalImmediateTx`).

#![forbid(unsafe_code)]

use aifina_core::{Money, OrgId, ProblemDetails, TaxId, canonicalize_jcs_string, scan_json_strict};
use aifina_ledger::domain::settlement::TaxPeriodLockState;

use crate::ports::{AdvanceSfLink, RuVatAdvanceLedgerKind, RuVatBookLineRate, RuVatInvoiceKind};
use crate::vat::advance_book_planner::{
    AdvanceClearBookInput, AdvanceOpenBookInput, plan_advance_clear_books, plan_advance_open_books,
};
use crate::vat::dispatch_books::{handle_purchase_claim, handle_sales_record};
use crate::vat::dispatch_dto::{
    ClearAdvanceVatCommand, ClearAdvanceVatReceipt, OpenAdvanceVatCommand, OpenAdvanceVatReceipt,
    RuVatDispatchPort,
};
use crate::vat::vat_books_1137_service::vat_period_for_date;

/// Registered RBAC capability required by each RU VAT operational write command.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        "ru.vat.advance.open"
        | "ru.vat.advance.clear"
        | "ru.vat.purchase_book.claim"
        | "ru.vat.sales_book.record" => Some("tax.calculation.run"),
        _ => None,
    }
}

/// Registered RBAC capability required by each RU VAT semantic query view.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    match key {
        "ru.vat.invoice"
        | "ru.vat.purchase_book"
        | "ru.vat.sales_book"
        | "ru.vat.advance_ledger"
        | "ru.vat.deduction_cap"
        | "ru.vat.separate_prop" => Some("tax.register.read"),
        _ => None,
    }
}

fn err(status: u16, code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(status)
}

fn parse_cmd<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ProblemDetails> {
    scan_json_strict(raw.as_bytes())
        .map_err(|e| err(422, "aifina.validation.invalid_payload", e))?;
    serde_json::from_str(raw).map_err(|e| err(422, "aifina.validation.invalid_payload", e))
}

fn jcs_out<T: serde::Serialize>(val: &T) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(val).map_err(|e| err(500, "aifina.tax.jcs_error", e))
}

/// Dispatches a registered RU VAT command inside the caller's active Dual-DB transaction.
pub async fn dispatch<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    key: &str,
    payload_jcs: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    let out = match key {
        "ru.vat.advance.open" => {
            jcs_out(&handle_advance_open(repo, org_id, parse_cmd(payload_jcs)?, now_ms).await?)?
        }
        "ru.vat.advance.clear" => {
            jcs_out(&handle_advance_clear(repo, org_id, parse_cmd(payload_jcs)?, now_ms).await?)?
        }
        "ru.vat.purchase_book.claim" => {
            jcs_out(&handle_purchase_claim(repo, org_id, parse_cmd(payload_jcs)?, now_ms).await?)?
        }
        "ru.vat.sales_book.record" => {
            jcs_out(&handle_sales_record(repo, org_id, parse_cmd(payload_jcs)?, now_ms).await?)?
        }
        _ => return Ok(None),
    };
    Ok(Some(out))
}

async fn handle_advance_open<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: OpenAdvanceVatCommand,
    now_ms: i64,
) -> Result<OpenAdvanceVatReceipt, ProblemDetails> {
    if !matches!(
        cmd.invoice_kind,
        RuVatInvoiceKind::AdvanceAschf | RuVatInvoiceKind::RateTopupKsf
    ) {
        return Err(err(
            422,
            "aifina.tax.invalid_invoice_kind",
            "advance.open requires ADVANCE_ASCHF or RATE_TOPUP_KSF",
        ));
    }
    let pack = repo.load_active_ru_pack().await?;
    let period = vat_period_for_date(cmd.invoice_date);
    if repo
        .load_vat_period_lock(&cmd.filing_unit_id, &period)
        .await?
        == TaxPeriodLockState::FiledLocked
    {
        return Err(err(
            409,
            "aifina.tax.period_locked",
            format!("{period} main is FILED_LOCKED"),
        ));
    }
    let plan = plan_advance_open_books(
        &pack,
        AdvanceOpenBookInput {
            org_id: org_id.clone(),
            filing_unit_id: cmd.filing_unit_id,
            tax_event_id: cmd.tax_event_id,
            buyer_party_id: cmd.buyer_party_id,
            source_entry_id: cmd.source_entry_id,
            invoice_kind: cmd.invoice_kind,
            number: cmd.number,
            invoice_date: cmd.invoice_date,
            orig_vat_invoice_id: cmd.orig_vat_invoice_id,
            gross: cmd.gross,
            vat: cmd.vat,
            vat_rate_code: cmd.vat_rate_code,
            kvo_code: cmd.kvo_code,
            allocation_key: cmd
                .allocation_key
                .unwrap_or_else(|| "__DIRECT__".to_owned()),
            ip_ogrnip: cmd.ip_ogrnip,
            ip_ogrnip_date: cmd.ip_ogrnip_date,
            now_ms,
        },
    )?;
    repo.insert_invoice(&plan.invoice).await?;
    repo.insert_sales_book_row(&plan.sales_row).await?;
    repo.insert_book_line_rates(std::slice::from_ref(&plan.rate_row))
        .await?;
    repo.upsert_advance_ledger(&plan.ledger_row).await?;
    Ok(OpenAdvanceVatReceipt {
        aggregate_id: plan.invoice.id.clone(),
        invoice_id: plan.invoice.id,
        sales_book_row_id: plan.sales_row.id,
        advance_ledger_id: plan.ledger_row.id,
        vat_period: period,
        vat: plan.invoice.vat,
        open_vat: plan.ledger_row.open_vat,
    })
}

async fn handle_advance_clear<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: ClearAdvanceVatCommand,
    now_ms: i64,
) -> Result<ClearAdvanceVatReceipt, ProblemDetails> {
    if cmd.cleared_advances.is_empty() {
        return Err(err(
            422,
            "aifina.tax.invalid_input",
            "clearedAdvances must not be empty",
        ));
    }
    let pack = repo.load_active_ru_pack().await?;
    let period = vat_period_for_date(cmd.shipment_sf_date);
    if repo
        .load_vat_period_lock(&cmd.filing_unit_id, &period)
        .await?
        == TaxPeriodLockState::FiledLocked
    {
        return Err(err(
            409,
            "aifina.tax.period_locked",
            format!("{period} main is FILED_LOCKED"),
        ));
    }
    let mut total_ded = Money::zero(cmd.shipment_gross.currency);
    let mut refs = Vec::with_capacity(cmd.cleared_advances.len());
    let mut remaining = Vec::with_capacity(cmd.cleared_advances.len());
    let primary_adv_id = cmd.cleared_advances[0].advance_invoice_id.clone();

    for item in &cmd.cleared_advances {
        if item.clear_vat.currency != cmd.shipment_gross.currency || item.clear_vat.minor <= 0 {
            return Err(err(
                422,
                "aifina.tax.invalid_amount",
                "clearVat must be positive in shipment currency",
            ));
        }
        let adv_inv = repo
            .load_invoice(&item.advance_invoice_id)
            .await?
            .ok_or_else(|| {
                err(
                    404,
                    "aifina.tax.invoice_not_found",
                    format!("advance invoice `{}` not found", item.advance_invoice_id),
                )
            })?;
        refs.push(AdvanceSfLink {
            advance_sf_date: adv_inv.invoice_date,
            advance_sf_no: adv_inv.number,
        });
        let updated = repo
            .clear_advance_ledger(
                RuVatAdvanceLedgerKind::Received76Av,
                &item.advance_invoice_id,
                item.clear_vat.minor,
                now_ms,
            )
            .await?;
        remaining.push((item.advance_invoice_id.clone(), updated.open_vat));
        total_ded = total_ded
            .checked_add(item.clear_vat)
            .map_err(|e| err(422, "aifina.tax.invalid_amount", e))?;
    }
    let plan = plan_advance_clear_books(
        &pack,
        AdvanceClearBookInput {
            org_id: org_id.clone(),
            filing_unit_id: cmd.filing_unit_id,
            tax_event_id: cmd.tax_event_id,
            buyer_party_id: cmd.buyer_party_id,
            source_entry_id: cmd.source_entry_id,
            shipment_sf_no: cmd.shipment_sf_no,
            shipment_sf_date: cmd.shipment_sf_date,
            shipment_gross: cmd.shipment_gross,
            shipment_vat: cmd.shipment_vat,
            shipment_vat_rate_code: cmd.shipment_vat_rate_code.clone(),
            advance_deducted_vat: total_ded,
            primary_advance_invoice_id: primary_adv_id,
            cleared_advance_refs: refs,
            sales_kvo: cmd.sales_kvo,
            advance_deduction_kvo: cmd.advance_deduction_kvo,
            allocation_key: cmd
                .allocation_key
                .unwrap_or_else(|| "__DIRECT__".to_owned()),
            ip_ogrnip: cmd.ip_ogrnip,
            ip_ogrnip_date: cmd.ip_ogrnip_date,
            now_ms,
        },
    )?;
    let purch_rate = RuVatBookLineRate {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        book_kind: "PURCHASE".to_owned(),
        book_row_id: plan.advance_deduction_purchase_row.id.clone(),
        vat_rate_code: cmd.shipment_vat_rate_code,
        base: plan.shipment_invoice.net,
        vat: total_ded,
        created_at_ms: now_ms,
    };
    repo.insert_invoice(&plan.shipment_invoice).await?;
    repo.insert_sales_book_row(&plan.sales_row).await?;
    repo.insert_purchase_book_row(&plan.advance_deduction_purchase_row)
        .await?;
    repo.insert_book_line_rates(&[plan.sales_rate_row, purch_rate])
        .await?;
    Ok(ClearAdvanceVatReceipt {
        aggregate_id: plan.shipment_invoice.id.clone(),
        shipment_invoice_id: plan.shipment_invoice.id,
        sales_book_row_id: plan.sales_row.id,
        purchase_book_row_id: plan.advance_deduction_purchase_row.id,
        line_5b_advance_sf_jcs: plan.shipment_invoice.line_5b_advance_sf_jcs,
        col_11a_advance_sf_line5b: plan.sales_row.col_11a_advance_sf_line5b,
        col_7a_shipment_sf_ref: plan.advance_deduction_purchase_row.col_7a_shipment_sf_ref,
        advance_deducted_vat: total_ded,
        remaining_open_vats: remaining,
    })
}
