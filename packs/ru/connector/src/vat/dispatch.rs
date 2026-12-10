//! Shared CQRS command dispatcher for RU VAT 2026 operational books (`PP No. 26`).

#![forbid(unsafe_code)]

use aifina_core::{
    Money, OrgId, PartyId, PrefixedUlid, ProblemDetails, TaxId, canonicalize_jcs_string,
    scan_json_strict,
};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use serde_json::{Value, json};

use super::settlement_pins::{AdvanceEvidence, AdvancePosition};
use crate::ports::{RuVatInvoiceKind, RuVatSheetKind};
use crate::vat::advance_book_planner::{AdvanceOpenBookInput, plan_advance_open_books};
use crate::vat::advance_clearing::handle_advance_clear;
use crate::vat::codec::err_pd as err;
use crate::vat::dispatch_books::{handle_purchase_claim, handle_sales_record};
use crate::vat::dispatch_dto::{OpenAdvanceVatCommand, RuVatDispatchPort, VatGlLeg, VatGlPosting};
use crate::vat::vat_books_1137_service::vat_period_for_date;

/// Registered RBAC capability required by each RU VAT operational write command.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    matches!(
        key,
        "ru.vat.advance.open"
            | "ru.vat.advance.clear"
            | "ru.vat.purchase_book.claim"
            | "ru.vat.sales_book.record"
    )
    .then_some("tax.calculation.run")
}

/// Registered RBAC capability required by each RU VAT semantic query view.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    matches!(
        key,
        "ru.vat.invoice"
            | "ru.vat.purchase_book"
            | "ru.vat.sales_book"
            | "ru.vat.advance_ledger"
            | "ru.vat.deduction_cap"
            | "ru.vat.separate_prop"
    )
    .then_some("tax.register.read")
}

pub(super) fn rej(code: &str, msg: impl ToString) -> ProblemDetails {
    err(422, code, msg)
}

pub(super) fn nf(code: &str, msg: impl ToString) -> ProblemDetails {
    err(404, code, msg)
}

fn parse_cmd<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ProblemDetails> {
    scan_json_strict(raw.as_bytes()).map_err(|e| rej("aifina.validation.invalid_payload", e))?;
    serde_json::from_str(raw).map_err(|e| rej("aifina.validation.invalid_payload", e))
}

pub(super) fn gl_leg(
    dr: &str,
    cr: &str,
    amount: Money,
    base_amount: Money,
    party_id: Option<PartyId>,
    contract_id: Option<PrefixedUlid>,
) -> VatGlLeg {
    VatGlLeg {
        debit_account: dr.to_owned(),
        credit_account: cr.to_owned(),
        amount,
        base_amount,
        party_id,
        contract_id,
    }
}

pub(super) async fn require_open_main<R: RuVatDispatchPort>(
    repo: &mut R,
    fu: &TaxId,
    period: &str,
) -> Result<(), ProblemDetails> {
    if repo.load_vat_period_lock(fu, period).await? == TaxPeriodLockState::FiledLocked {
        return Err(err(
            409,
            "aifina.tax.period_locked",
            format!("{period} main is FILED_LOCKED"),
        ));
    }
    Ok(())
}

/// Dispatches a registered RU VAT command inside the caller's active Dual-DB transaction.
pub async fn dispatch<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    key: &str,
    payload_jcs: &str,
    idem: &str,
    now_ms: i64,
) -> Result<Option<String>, ProblemDetails> {
    let val = match key {
        "ru.vat.advance.open" => {
            handle_advance_open(repo, org_id, parse_cmd(payload_jcs)?, idem, now_ms).await?
        }
        "ru.vat.advance.clear" => {
            handle_advance_clear(repo, org_id, parse_cmd(payload_jcs)?, idem, now_ms).await?
        }
        "ru.vat.purchase_book.claim" => {
            handle_purchase_claim(repo, org_id, parse_cmd(payload_jcs)?, idem, now_ms).await?
        }
        "ru.vat.sales_book.record" => {
            handle_sales_record(repo, org_id, parse_cmd(payload_jcs)?, idem, now_ms).await?
        }
        _ => return Ok(None),
    };
    let jcs = canonicalize_jcs_string(&val).map_err(|e| err(500, "aifina.tax.jcs_error", e))?;
    Ok(Some(jcs))
}

async fn handle_advance_open<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: OpenAdvanceVatCommand,
    idem: &str,
    now_ms: i64,
) -> Result<Value, ProblemDetails> {
    if !matches!(
        cmd.invoice_kind,
        RuVatInvoiceKind::AdvanceAschf | RuVatInvoiceKind::RateTopupKsf
    ) {
        return Err(rej(
            "aifina.tax.invalid_invoice_kind",
            "requires ADVANCE_ASCHF or RATE_TOPUP_KSF",
        ));
    }
    let pack = repo.load_active_ru_pack().await?;
    pack.require_kvo(&cmd.kvo_code)?;
    if let Some(ref orig_id) = cmd.orig_vat_invoice_id {
        let Some((orig, orig_source)) = repo.load_invoice_with_meta(orig_id).await? else {
            return Err(nf(
                "aifina.tax.invoice_not_found",
                format!("orig `{orig_id}` missing"),
            ));
        };
        if orig_source.filing_unit_id != cmd.filing_unit_id {
            return Err(rej(
                "aifina.tax.filing_unit_mismatch",
                "orig filing unit mismatch",
            ));
        }
        if orig.counterparty_id != cmd.buyer_party_id {
            return Err(rej(
                "aifina.tax.counterparty_mismatch",
                "orig buyer mismatch",
            ));
        }
    }
    let tk = format!("{idem}:tax");
    let src = repo
        .commit_tax_event(
            &cmd.filing_unit_id,
            &cmd.source_doc_id,
            cmd.reporting_period.as_deref(),
            &tk,
            now_ms,
        )
        .await?;
    let period = vat_period_for_date(src.economic_date);
    require_open_main(repo, &cmd.filing_unit_id, &period).await?;
    let position = repo
        .advance_position(
            &src,
            &cmd.buyer_party_id,
            &cmd.contract_id,
            AdvanceEvidence::VatDebit(
                pack.coa_code("vat_advance_received")?,
                cmd.open_item_id.as_ref(),
            ),
        )
        .await?;
    let position = if let Some(pin) = position {
        pin
    } else {
        let leg = gl_leg(
            pack.coa_code("vat_advance_received")?,
            pack.coa_code("vat_payable")?,
            src.vat,
            src.reporting_vat,
            Some(cmd.buyer_party_id.clone()),
            Some(cmd.contract_id.clone()),
        );
        let post = VatGlPosting {
            document_id: cmd.source_doc_id.clone(),
            economic_date: src.economic_date,
            vat_period: period.clone(),
            vat_sheet_kind: RuVatSheetKind::Main,
            legs: vec![leg],
            description: format!("Advance VAT {} ({period})", cmd.number),
        };
        AdvancePosition::VatDebit(None, repo.post_vat_gl_entry(&post, now_ms).await?)
    };
    write_advance_books(repo, org_id, cmd, &pack, &src, position, now_ms).await
}

pub(super) async fn write_advance_books<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: OpenAdvanceVatCommand,
    pack: &crate::ports::RuVatPackConfig,
    src: &super::dispatch_dto::CommittedTaxSource,
    position: AdvancePosition,
    now_ms: i64,
) -> Result<Value, ProblemDetails> {
    let (open_item_id, gl_id, payment_docs) = match position {
        AdvancePosition::VatDebit(item, entry) => (item, entry, None),
        AdvancePosition::RoundedCash(item, entry, doc) => (Some(item), entry, Some(doc.jcs()?)),
    };
    let alloc = cmd.allocation_key.unwrap_or_else(|| "__DIRECT__".into());
    let mut plan = plan_advance_open_books(
        pack,
        AdvanceOpenBookInput {
            org_id: org_id.clone(),
            filing_unit_id: cmd.filing_unit_id,
            tax_event_id: src.tax_event_id.clone(),
            buyer_party_id: cmd.buyer_party_id,
            source_entry_id: gl_id.clone(),
            invoice_kind: cmd.invoice_kind,
            number: cmd.number,
            invoice_date: src.economic_date,
            orig_vat_invoice_id: cmd.orig_vat_invoice_id,
            open_item_id,
            gross: src.gross,
            vat: src.vat,
            vat_rate_code: src.vat_rate_code.clone(),
            kvo_code: cmd.kvo_code,
            allocation_key: alloc,
            ip_ogrnip: cmd.ip_ogrnip,
            ip_ogrnip_date: cmd.ip_ogrnip_date,
            now_ms,
        },
    )?;
    if let Some(docs) = payment_docs {
        plan.invoice.line_5_payment_docs_jcs = docs;
    }
    repo.insert_invoice(&plan.invoice).await?;
    repo.insert_sales_book_row(&plan.sales_row).await?;
    repo.insert_book_line_rates(std::slice::from_ref(&plan.rate_row))
        .await?;
    repo.upsert_advance_ledger(&plan.ledger_row).await?;
    Ok(json!({
        "aggregateId": plan.invoice.id, "invoiceId": plan.invoice.id,
        "taxEventId": src.tax_event_id, "sourceEntryId": gl_id,
        "salesBookRowId": plan.sales_row.id, "advanceLedgerId": plan.ledger_row.id,
        "vatPeriod": plan.sales_row.vat_period, "invoiceDate": src.economic_date, "vatRateCode": src.vat_rate_code,
        "gross": plan.invoice.gross, "vat": plan.invoice.vat, "openVat": plan.ledger_row.open_vat,
    }))
}
