//! Shipment VAT and advance deductions in the same posting transaction.

use aifina_core::{JournalEntryId, Money, OrgId, PrefixedUlid, ProblemDetails, TaxId};
use serde_json::{Value, json};

use super::advance_book_planner::{AdvanceClearBookInput, plan_advance_clear_books};
use super::codec::validate_advance_clear;
use super::dispatch::{gl_leg, nf, rej, require_open_main};
use super::dispatch_dto::{
    ClearAdvanceItem, ClearAdvanceVatCommand, CommittedTaxSource, RuVatDispatchPort, VatGlPosting,
};
use super::vat_books_1137_service::vat_period_for_date;
use crate::ports::{
    AdvanceSfLink, RuVatAdvanceLedgerKind, RuVatBookLineRate, RuVatInvoiceKind, RuVatSheetKind,
};

struct ClearedAdvance {
    invoice: TaxId,
    link: AdvanceSfLink,
    remaining: Money,
    vat: Money,
    base_vat: Money,
    settled: Option<(PrefixedUlid, JournalEntryId, Money)>,
    rate: String,
}

fn amount_err(e: aifina_core::MoneyError) -> ProblemDetails {
    rej("aifina.tax.invalid_amount", e)
}

async fn clear_item<R: RuVatDispatchPort>(
    repo: &mut R,
    cmd: &ClearAdvanceVatCommand,
    shipment: &CommittedTaxSource,
    item: &ClearAdvanceItem,
    now_ms: i64,
) -> Result<ClearedAdvance, ProblemDetails> {
    let kind = RuVatAdvanceLedgerKind::Received76Av;
    let (inv, src) = repo
        .load_invoice_with_meta(&item.advance_invoice_id)
        .await?
        .ok_or_else(|| nf("aifina.tax.invoice_not_found", "advance not found"))?;
    if src.filing_unit_id != cmd.filing_unit_id {
        return Err(rej(
            "aifina.tax.filing_unit_mismatch",
            "advance filing unit mismatch",
        ));
    }
    if !matches!(
        inv.invoice_kind,
        RuVatInvoiceKind::AdvanceAschf | RuVatInvoiceKind::RateTopupKsf
    ) {
        return Err(rej(
            "aifina.tax.invalid_invoice_kind",
            "not an advance invoice",
        ));
    }
    let row = repo
        .load_advance_ledger(kind, &inv.id)
        .await?
        .ok_or_else(|| {
            nf(
                "aifina.tax.advance_ledger_not_found",
                "advance ledger missing",
            )
        })?;
    if inv.counterparty_id != cmd.buyer_party_id {
        return Err(rej(
            "aifina.tax.counterparty_mismatch",
            "advance buyer mismatch",
        ));
    }
    if item.clear_vat.currency != inv.vat.currency {
        return Err(rej(
            "aifina.tax.currency_mismatch",
            "clearVat currency mismatch",
        ));
    }
    if item.clear_vat.minor <= 0 {
        return Err(rej(
            "aifina.tax.invalid_amount",
            "clearVat must be positive",
        ));
    }
    validate_advance_clear(&row, &cmd.buyer_party_id, item.clear_vat)?;
    let (vat, base_vat, settled) = if let Some(batch) = &item.settlement_batch_id {
        let open_item = row.open_item_id.as_ref().ok_or_else(|| {
            rej(
                "aifina.tax.settlement_allocation_mismatch",
                "advance has no linked settlement position",
            )
        })?;
        let pin = repo
            .pinned_settlement(
                batch,
                open_item,
                &cmd.buyer_party_id,
                &cmd.contract_id,
                &cmd.source_doc_id,
            )
            .await?;
        if pin.advance_vat != item.clear_vat
            || pin.functional_vat.currency != shipment.reporting_vat.currency
        {
            return Err(rej(
                "aifina.tax.settlement_allocation_mismatch",
                "settlement VAT does not match advance and functional currency",
            ));
        }
        let (vat, gross) = pin.book_amounts(shipment.gross.currency)?;
        (
            vat,
            pin.functional_vat,
            Some((pin.leg_id, pin.entry_id, gross)),
        )
    } else {
        if row.open_vat.currency != shipment.gross.currency
            || row.open_vat.currency != shipment.reporting_vat.currency
        {
            return Err(rej(
                "aifina.tax.currency_mismatch",
                "FX clear requires settlementBatchId",
            ));
        }
        if row.open_item_id.is_some() {
            return Err(rej(
                "aifina.tax.settlement_allocation_mismatch",
                "linked advance requires settlementBatchId",
            ));
        }
        let used = row.orig_vat.checked_sub(row.open_vat).map_err(amount_err)?;
        (
            item.clear_vat,
            src.reporting_share(used, item.clear_vat)?,
            None,
        )
    };
    let balance = repo
        .clear_advance_ledger(kind, &inv.id, &cmd.buyer_party_id, item.clear_vat, now_ms)
        .await?;
    Ok(ClearedAdvance {
        invoice: inv.id,
        link: AdvanceSfLink {
            advance_sf_date: inv.invoice_date,
            advance_sf_no: inv.number,
        },
        remaining: balance.open_vat,
        vat,
        base_vat,
        settled,
        rate: src.vat_rate_code,
    })
}

pub(super) async fn handle_advance_clear<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: ClearAdvanceVatCommand,
    idem: &str,
    now_ms: i64,
) -> Result<Value, ProblemDetails> {
    let first = cmd
        .cleared_advances
        .first()
        .ok_or_else(|| rej("aifina.tax.invalid_input", "clearedAdvances empty"))?;
    if cmd
        .cleared_advances
        .iter()
        .any(|item| item.settlement_batch_id.is_some())
    {
        repo.lock_advance_contract(&cmd.buyer_party_id, &cmd.contract_id)
            .await?;
    }
    let pack = repo.load_active_ru_pack().await?;
    pack.require_kvo(&cmd.sales_kvo)?;
    pack.require_kvo(&cmd.advance_deduction_kvo)?;
    let src = repo
        .commit_tax_event(
            &cmd.filing_unit_id,
            &cmd.source_doc_id,
            cmd.reporting_period.as_deref(),
            &format!("{idem}:tax"),
            now_ms,
        )
        .await?;
    let period = vat_period_for_date(src.economic_date);
    require_open_main(repo, &cmd.filing_unit_id, &period).await?;
    let mut total_ded = Money::zero(src.gross.currency);
    let mut direct_ded = total_ded;
    let mut direct_base = Money::zero(src.reporting_vat.currency);
    let mut direct_invoice = None;
    let mut allocations = Vec::new();
    let mut remaining = Vec::new();
    let mut refs = Vec::new();
    for item in &cmd.cleared_advances {
        let a = clear_item(repo, &cmd, &src, item, now_ms).await?;
        total_ded = total_ded.checked_add(a.vat).map_err(amount_err)?;
        remaining.push((a.invoice.clone(), a.remaining));
        refs.push(a.link);
        if let Some((leg, entry, gross)) = a.settled {
            allocations.push((a.invoice, a.vat, gross, a.rate, Some((leg, entry))));
        } else {
            direct_ded = direct_ded.checked_add(a.vat).map_err(amount_err)?;
            direct_base = direct_base.checked_add(a.base_vat).map_err(amount_err)?;
            direct_invoice.get_or_insert(a.invoice);
        }
    }
    let vp = pack.coa_code("vat_payable")?;
    let mut legs = vec![gl_leg(
        pack.coa_code("sales_vat")?,
        vp,
        src.vat,
        src.reporting_vat,
        None,
        None,
    )];
    if let Some(invoice) = direct_invoice {
        legs.push(gl_leg(
            vp,
            pack.coa_code("vat_advance_received")?,
            direct_ded,
            direct_base,
            Some(cmd.buyer_party_id.clone()),
            Some(cmd.contract_id),
        ));
        allocations.push((
            invoice,
            direct_ded,
            src.gross,
            src.vat_rate_code.clone(),
            None,
        ));
    }
    let post = VatGlPosting {
        document_id: cmd.source_doc_id,
        economic_date: src.economic_date,
        vat_period: period,
        vat_sheet_kind: RuVatSheetKind::Main,
        legs,
        description: format!("Shipment VAT + 76.AV clear {}", cmd.shipment_sf_no),
    };
    let gl_id = repo.post_vat_gl_entry(&post, now_ms).await?;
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
            shipment_vat_rate_code: src.vat_rate_code,
            advance_deducted_vat: total_ded,
            primary_advance_invoice_id: first.advance_invoice_id.clone(),
            cleared_advance_refs: refs,
            sales_kvo: cmd.sales_kvo,
            advance_deduction_kvo: cmd.advance_deduction_kvo,
            allocation_key: cmd.allocation_key.unwrap_or_else(|| "__DIRECT__".into()),
            ip_ogrnip: cmd.ip_ogrnip,
            ip_ogrnip_date: cmd.ip_ogrnip_date,
            now_ms,
        },
    )?;
    repo.insert_invoice(&plan.shipment_invoice).await?;
    repo.insert_sales_book_row(&plan.sales_row).await?;
    let mut rates = vec![plan.sales_rate_row];
    for (index, (invoice, vat, gross, rate, settlement)) in allocations.into_iter().enumerate() {
        let mut purchase = plan.advance_deduction_purchase_row.clone();
        if index != 0 {
            purchase.id = TaxId::generate();
        }
        purchase.vat_invoice_id = invoice;
        purchase.deductible_vat = vat;
        purchase.purchase_gross = gross;
        let base = if let Some((leg, entry)) = settlement {
            purchase.source_entry_id = entry;
            // Each purchase row and immutable settlement leg are committed in the same TX.
            repo.insert_purchase_book_row(&purchase).await?;
            repo.record_settlement_deduction(&leg, &purchase.id).await?;
            gross.checked_sub(vat).map_err(amount_err)?
        } else {
            repo.insert_purchase_book_row(&purchase).await?;
            plan.shipment_invoice.net
        };
        rates.push(RuVatBookLineRate {
            id: TaxId::generate(),
            org_id: org_id.clone(),
            book_kind: "PURCHASE".into(),
            book_row_id: purchase.id,
            vat_rate_code: rate,
            base,
            vat,
            created_at_ms: now_ms,
        });
    }
    repo.insert_book_line_rates(&rates).await?;
    Ok(json!({
        "aggregateId": plan.shipment_invoice.id, "shipmentInvoiceId": plan.shipment_invoice.id,
        "taxEventId": src.tax_event_id, "sourceEntryId": gl_id,
        "salesBookRowId": plan.sales_row.id, "purchaseBookRowId": plan.advance_deduction_purchase_row.id,
        "line5bAdvanceSfJcs": plan.shipment_invoice.line_5b_advance_sf_jcs,
        "col11aAdvanceSfLine5b": plan.sales_row.col_11a_advance_sf_line5b,
        "col7aShipmentSfRef": plan.advance_deduction_purchase_row.col_7a_shipment_sf_ref,
        "advanceDeductedVat": total_ded, "remainingOpenVats": remaining,
    }))
}
