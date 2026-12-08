//! Shared CQRS command dispatcher for RU VAT 2026 operational books (`PP No. 26`).

#![forbid(unsafe_code)]

use aifina_core::{
    Money, OrgId, PartyId, PrefixedUlid, ProblemDetails, TaxId, canonicalize_jcs_string,
    scan_json_strict,
};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use serde_json::{Value, json};

use crate::ports::{
    AdvanceSfLink, RuVatAdvanceLedgerKind, RuVatBookLineRate, RuVatInvoiceKind, RuVatSheetKind,
};
use crate::vat::advance_book_planner::{
    AdvanceClearBookInput, AdvanceOpenBookInput, plan_advance_clear_books, plan_advance_open_books,
};
use crate::vat::codec::err_pd as err;
use crate::vat::dispatch_books::{handle_purchase_claim, handle_sales_record};
use crate::vat::dispatch_dto::{
    ClearAdvanceVatCommand, OpenAdvanceVatCommand, RuVatDispatchPort, VatGlLeg, VatGlPosting,
};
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

fn rej(code: &str, msg: impl ToString) -> ProblemDetails {
    err(422, code, msg)
}

fn nf(code: &str, msg: impl ToString) -> ProblemDetails {
    err(404, code, msg)
}

fn parse_cmd<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ProblemDetails> {
    scan_json_strict(raw.as_bytes()).map_err(|e| rej("aifina.validation.invalid_payload", e))?;
    serde_json::from_str(raw).map_err(|e| rej("aifina.validation.invalid_payload", e))
}

fn gl_leg(
    dr: &str,
    cr: &str,
    amount: Money,
    party_id: Option<PartyId>,
    contract_id: Option<PrefixedUlid>,
) -> VatGlLeg {
    VatGlLeg {
        debit_account: dr.to_owned(),
        credit_account: cr.to_owned(),
        amount,
        party_id,
        contract_id,
    }
}

async fn require_open_main<R: RuVatDispatchPort>(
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
        let Some((orig, orig_fu, _)) = repo.load_invoice_with_meta(orig_id).await? else {
            return Err(nf(
                "aifina.tax.invoice_not_found",
                format!("orig `{orig_id}` missing"),
            ));
        };
        if orig_fu != cmd.filing_unit_id {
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
    let leg = gl_leg(
        pack.coa_code("vat_advance_received")?,
        pack.coa_code("vat_payable")?,
        src.vat,
        Some(cmd.buyer_party_id.clone()),
        Some(cmd.contract_id),
    );
    let post = VatGlPosting {
        document_id: Some(cmd.source_doc_id),
        economic_date: src.economic_date,
        vat_period: period.clone(),
        vat_sheet_kind: RuVatSheetKind::Main,
        legs: vec![leg],
        description: format!("Advance VAT {} ({period})", cmd.number),
    };
    let gl_id = repo.post_vat_gl_entry(&post, now_ms).await?;
    let alloc = cmd.allocation_key.unwrap_or_else(|| "__DIRECT__".into());
    let plan = plan_advance_open_books(
        &pack,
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
    repo.insert_invoice(&plan.invoice).await?;
    repo.insert_sales_book_row(&plan.sales_row).await?;
    repo.insert_book_line_rates(std::slice::from_ref(&plan.rate_row))
        .await?;
    repo.upsert_advance_ledger(&plan.ledger_row).await?;
    Ok(json!({
        "aggregateId": plan.invoice.id, "invoiceId": plan.invoice.id,
        "taxEventId": src.tax_event_id, "sourceEntryId": gl_id,
        "salesBookRowId": plan.sales_row.id, "advanceLedgerId": plan.ledger_row.id,
        "vatPeriod": period, "invoiceDate": src.economic_date, "vatRateCode": src.vat_rate_code,
        "gross": plan.invoice.gross, "vat": plan.invoice.vat, "openVat": plan.ledger_row.open_vat,
    }))
}

async fn handle_advance_clear<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: ClearAdvanceVatCommand,
    idem: &str,
    now_ms: i64,
) -> Result<Value, ProblemDetails> {
    if cmd.cleared_advances.is_empty() {
        return Err(rej("aifina.tax.invalid_input", "clearedAdvances empty"));
    }
    let pack = repo.load_active_ru_pack().await?;
    pack.require_kvo(&cmd.sales_kvo)?;
    pack.require_kvo(&cmd.advance_deduction_kvo)?;
    let kind76 = RuVatAdvanceLedgerKind::Received76Av;
    let mut loaded = Vec::with_capacity(cmd.cleared_advances.len());
    for item in &cmd.cleared_advances {
        if item.clear_vat.minor <= 0 {
            return Err(rej("aifina.tax.invalid_amount", "clearVat must be > 0"));
        }
        let Some((adv_inv, adv_fu, _)) = repo
            .load_invoice_with_meta(&item.advance_invoice_id)
            .await?
        else {
            return Err(nf("aifina.tax.invoice_not_found", "advance not found"));
        };
        if adv_fu != cmd.filing_unit_id {
            return Err(rej(
                "aifina.tax.filing_unit_mismatch",
                "advance filing unit mismatch",
            ));
        }
        if !matches!(
            adv_inv.invoice_kind,
            RuVatInvoiceKind::AdvanceAschf | RuVatInvoiceKind::RateTopupKsf
        ) {
            return Err(rej(
                "aifina.tax.invalid_invoice_kind",
                "not an advance invoice",
            ));
        }
        let Some(adv_row) = repo
            .load_advance_ledger(kind76, &item.advance_invoice_id)
            .await?
        else {
            return Err(nf(
                "aifina.tax.advance_ledger_not_found",
                "advance ledger missing",
            ));
        };
        if adv_inv.counterparty_id != cmd.buyer_party_id || adv_row.party_id != cmd.buyer_party_id {
            return Err(rej(
                "aifina.tax.counterparty_mismatch",
                "advance buyer mismatch",
            ));
        }
        if item.clear_vat.currency != adv_row.open_vat.currency
            || item.clear_vat.currency != adv_inv.vat.currency
        {
            return Err(rej(
                "aifina.tax.currency_mismatch",
                "clearVat currency mismatch",
            ));
        }
        if item.clear_vat.minor > adv_row.open_vat.minor {
            return Err(rej("aifina.tax.advance_vat_overdraft", "clearVat > open"));
        }
        loaded.push((item, adv_inv, adv_row));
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
    let shp_ccy = src.gross.currency;
    let (mut total_ded, mut refs, mut rem) = (Money::zero(shp_ccy), Vec::new(), Vec::new());
    let primary_adv = cmd.cleared_advances[0].advance_invoice_id.clone();
    for (item, adv_inv, adv_row) in loaded {
        let same = adv_row.open_vat.currency == shp_ccy;
        let ded = match (same, &item.settlement_batch_id) {
            (true, None) => item.clear_vat,
            (false, None) => {
                return Err(rej(
                    "aifina.tax.currency_mismatch",
                    "FX clear requires settlementBatchId",
                ));
            }
            (_, Some(bid)) => {
                let code = if same {
                    "aifina.tax.settlement_allocation_mismatch"
                } else {
                    "aifina.tax.currency_mismatch"
                };
                let oi = adv_row.open_item_id.as_ref();
                let Some(pin) = repo
                    .load_pinned_settlement_clear(
                        bid,
                        &cmd.buyer_party_id,
                        oi,
                        adv_row.open_vat.currency,
                    )
                    .await?
                else {
                    return Err(rej(code, "pinned settlement allocation missing"));
                };
                if pin.party_id != cmd.buyer_party_id
                    || pin.advance_vat != item.clear_vat
                    || (!same && pin.functional_vat.currency != shp_ccy)
                {
                    return Err(rej(code, "advance clear disagrees with settlement batch"));
                }
                if same {
                    item.clear_vat
                } else {
                    pin.functional_vat
                }
            }
        };
        let upd = repo
            .clear_advance_ledger(
                kind76,
                &item.advance_invoice_id,
                &cmd.buyer_party_id,
                item.clear_vat,
                now_ms,
            )
            .await?;
        refs.push(AdvanceSfLink {
            advance_sf_date: adv_inv.invoice_date,
            advance_sf_no: adv_inv.number,
        });
        rem.push((item.advance_invoice_id.clone(), upd.open_vat));
        total_ded = total_ded
            .checked_add(ded)
            .map_err(|e| rej("aifina.tax.invalid_amount", e))?;
    }
    let vp = pack.coa_code("vat_payable")?;
    let post = VatGlPosting {
        document_id: Some(cmd.source_doc_id),
        economic_date: src.economic_date,
        vat_period: period,
        vat_sheet_kind: RuVatSheetKind::Main,
        legs: vec![
            gl_leg(pack.coa_code("sales_vat")?, vp, src.vat, None, None),
            gl_leg(
                vp,
                pack.coa_code("vat_advance_received")?,
                total_ded,
                Some(cmd.buyer_party_id.clone()),
                Some(cmd.contract_id),
            ),
        ],
        description: format!("Shipment VAT + 76.AV clear {}", cmd.shipment_sf_no),
    };
    let gl_id = repo.post_vat_gl_entry(&post, now_ms).await?;
    let alloc = cmd.allocation_key.unwrap_or_else(|| "__DIRECT__".into());
    let plan = plan_advance_clear_books(
        &pack,
        AdvanceClearBookInput {
            org_id: org_id.clone(),
            filing_unit_id: cmd.filing_unit_id,
            tax_event_id: src.tax_event_id.clone(),
            buyer_party_id: cmd.buyer_party_id,
            source_entry_id: gl_id.clone(),
            shipment_sf_no: cmd.shipment_sf_no,
            shipment_sf_date: src.economic_date,
            shipment_gross: src.gross,
            shipment_vat: src.vat,
            shipment_vat_rate_code: src.vat_rate_code.clone(),
            advance_deducted_vat: total_ded,
            primary_advance_invoice_id: primary_adv,
            cleared_advance_refs: refs,
            sales_kvo: cmd.sales_kvo,
            advance_deduction_kvo: cmd.advance_deduction_kvo,
            allocation_key: alloc,
            ip_ogrnip: cmd.ip_ogrnip,
            ip_ogrnip_date: cmd.ip_ogrnip_date,
            now_ms,
        },
    )?;
    let pr = RuVatBookLineRate {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        book_kind: "PURCHASE".into(),
        book_row_id: plan.advance_deduction_purchase_row.id.clone(),
        vat_rate_code: src.vat_rate_code,
        base: plan.shipment_invoice.net,
        vat: total_ded,
        created_at_ms: now_ms,
    };
    repo.insert_invoice(&plan.shipment_invoice).await?;
    repo.insert_sales_book_row(&plan.sales_row).await?;
    repo.insert_purchase_book_row(&plan.advance_deduction_purchase_row)
        .await?;
    repo.insert_book_line_rates(&[plan.sales_rate_row, pr])
        .await?;
    Ok(json!({
        "aggregateId": plan.shipment_invoice.id, "shipmentInvoiceId": plan.shipment_invoice.id,
        "taxEventId": src.tax_event_id, "sourceEntryId": gl_id,
        "salesBookRowId": plan.sales_row.id, "purchaseBookRowId": plan.advance_deduction_purchase_row.id,
        "line5bAdvanceSfJcs": plan.shipment_invoice.line_5b_advance_sf_jcs,
        "col11aAdvanceSfLine5b": plan.sales_row.col_11a_advance_sf_line5b,
        "col7aShipmentSfRef": plan.advance_deduction_purchase_row.col_7a_shipment_sf_ref,
        "advanceDeductedVat": total_ded, "remainingOpenVats": rem,
    }))
}
