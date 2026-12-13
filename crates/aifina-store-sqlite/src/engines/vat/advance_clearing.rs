//! Shipment VAT and advance deductions in the same posting transaction.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{JournalEntryId, Money, OrgId, PrefixedUlid, ProblemDetails, TaxId};
use serde_json::{Value, json};

use super::advance_book_planner::{
    AdvanceClearBookInput, plan_shipment_books, require_shipment_kvo,
};
use super::codec::validate_advance_clear;
use super::dispatch::{gl_leg, nf, rej, require_open_main};
use super::dispatch_dto::{
    ClearAdvanceItem, ClearAdvanceVatCommand, CommittedTaxSource, RuVatDispatchPort, VatGlPosting,
};
use super::vat_books_1137_service::vat_period_for_date;
use crate::engines::ports::{
    AdvanceSfLink, RuVatAdvanceLedgerKind, RuVatBookLineRate, RuVatInvoiceKind, RuVatSheetKind,
};

enum Allocation {
    Direct,
    Deduction(PrefixedUlid, JournalEntryId, Money),
    Gross(super::gross_clearing::GrossAllocation),
}

struct ClearedAdvance {
    invoice: TaxId,
    link: AdvanceSfLink,
    payment_doc: aifina_core::DocumentId,
    remaining: Money,
    vat: Money,
    base_vat: Money,
    settled: Allocation,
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
    if item.clear_vat.minor == 0 {
        let (Some(batch), Some(open_item)) = (&item.settlement_batch_id, &row.open_item_id) else {
            return Err(rej(
                "aifina.tax.settlement_allocation_mismatch",
                "gross-only clear requires a linked settlement",
            ));
        };
        if row.orig_vat != item.clear_vat
            || row.open_vat != item.clear_vat
            || inv.vat != item.clear_vat
            || src.vat != item.clear_vat
            || src.reporting_vat.minor != 0
            || inv.invoice_kind != RuVatInvoiceKind::AdvanceAschf
        {
            return Err(rej(
                "aifina.tax.settlement_allocation_mismatch",
                "expected original rounded-zero advance",
            ));
        }
        let allocation = repo
            .gross_allocation(
                batch,
                open_item,
                &inv.id,
                (&cmd.buyer_party_id, &cmd.contract_id),
                shipment,
                now_ms,
            )
            .await?;
        return Ok(ClearedAdvance {
            invoice: inv.id,
            link: AdvanceSfLink {
                advance_sf_date: inv.invoice_date,
                advance_sf_no: inv.number,
            },
            payment_doc: src.source_doc_id,
            remaining: row.open_vat,
            vat: Money::zero(shipment.gross.currency),
            base_vat: Money::zero(shipment.reporting_vat.currency),
            settled: Allocation::Gross(allocation),
            rate: src.vat_rate_code,
        });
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
            Allocation::Deduction(pin.leg_id, pin.entry_id, gross),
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
            Allocation::Direct,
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
        payment_doc: src.source_doc_id,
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
    require_shipment_kvo(&pack, &cmd.sales_kvo)?;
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
    let mut positive_docs = BTreeMap::new();
    let mut payments = BTreeMap::new();
    let mut batch_legs = BTreeMap::new();
    for item in &cmd.cleared_advances {
        let a = clear_item(repo, &cmd, &src, item, now_ms).await?;
        let leg = match &a.settled {
            Allocation::Gross(payment) => Some(&payment.settlement_leg_id),
            Allocation::Deduction(leg, ..) => Some(leg),
            Allocation::Direct => None,
        };
        if let (Some(batch), Some(leg)) = (&item.settlement_batch_id, leg)
            && !batch_legs
                .entry(batch)
                .or_insert_with(BTreeSet::new)
                .insert(leg.clone())
        {
            return Err(rej(
                "aifina.tax.settlement_allocation_mismatch",
                "duplicate settlement leg",
            ));
        }
        total_ded = total_ded.checked_add(a.vat).map_err(amount_err)?;
        remaining.push((a.invoice.clone(), a.remaining));
        if !matches!(a.settled, Allocation::Gross(_)) {
            positive_docs.insert(a.payment_doc, a.link.advance_sf_date);
        }
        refs.push(a.link);
        match a.settled {
            Allocation::Gross(payment) => {
                payments.insert(payment.settlement_leg_id.clone(), payment);
            }
            Allocation::Deduction(leg, entry, gross) => {
                allocations.push((a.invoice, a.vat, gross, a.rate, Some((leg, entry))));
            }
            Allocation::Direct => {
                direct_ded = direct_ded.checked_add(a.vat).map_err(amount_err)?;
                direct_base = direct_base.checked_add(a.base_vat).map_err(amount_err)?;
                direct_invoice.get_or_insert(a.invoice);
            }
        }
    }
    for (batch, legs) in batch_legs {
        repo.verify_batch_credits(batch, &legs).await?;
    }
    if !payments.is_empty() && total_ded.minor > 0 && cmd.advance_deduction_kvo != "22" {
        return Err(rej(
            "aifina.tax.settlement_allocation_mismatch",
            "incorrect advance deduction KVO",
        ));
    }
    let vp = pack.coa_code("vat_payable")?;
    let mut legs = Vec::new();
    let obligation = if src.vat.minor == 0 && src.reporting_vat.minor == 0 {
        Some(
            repo.shipment_obligation(&src, (&cmd.buyer_party_id, &cmd.contract_id), now_ms)
                .await?,
        )
    } else {
        if src.vat.minor <= 0 || src.reporting_vat.minor < 0 {
            return Err(rej(
                "aifina.tax.invalid_amount",
                "shipment VAT valuations differ in sign",
            ));
        }
        legs.push(gl_leg(
            pack.coa_code("sales_vat")?,
            vp,
            src.vat,
            src.reporting_vat,
            None,
            None,
        ));
        None
    };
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
        document_id: cmd.source_doc_id.clone(),
        economic_date: src.economic_date,
        vat_period: period,
        vat_sheet_kind: RuVatSheetKind::Main,
        legs,
        description: format!("Shipment VAT + 76.AV clear {}", cmd.shipment_sf_no),
    };
    let posted = if post.legs.is_empty() {
        None
    } else {
        Some(repo.post_vat_gl_entry(&post, now_ms).await?)
    };
    let gl_id = obligation
        .as_ref()
        .map(|(entry, _)| entry)
        .or(posted.as_ref())
        .ok_or_else(|| rej("aifina.tax.invalid_amount", "missing shipment entry"))?
        .clone();
    let mut plan = plan_shipment_books(
        repo,
        &src.source_doc_id,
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
            primary_advance_invoice_id: allocations
                .first()
                .map_or_else(|| first.advance_invoice_id.clone(), |a| a.0.clone()),
            cleared_advance_refs: refs,
            sales_kvo: cmd.sales_kvo,
            advance_deduction_kvo: cmd.advance_deduction_kvo,
            allocation_key: cmd.allocation_key.unwrap_or_else(|| "__DIRECT__".into()),
            ip_ogrnip: cmd.ip_ogrnip,
            ip_ogrnip_date: cmd.ip_ogrnip_date,
            now_ms,
        },
    )
    .await?;
    if !payments.is_empty() {
        let mut docs = payments
            .into_values()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()
            .map_err(super::codec::map_db_error)?;
        for (doc, date) in positive_docs {
            docs.push(
                json!({"documentId":doc,"number":repo.document_number(&doc).await?,"date":date}),
            );
        }
        plan.shipment_invoice.line_5_payment_docs_jcs =
            aifina_core::canonicalize_jcs_string(&docs).map_err(super::codec::map_db_error)?;
        let number = match obligation {
            Some((_, number)) => number,
            None => repo.document_number(&src.source_doc_id).await?,
        };
        plan.shipment_invoice.line_5a_shipping_docs_jcs = aifina_core::canonicalize_jcs_string(&[
            json!({"documentId":src.source_doc_id,"number":number,"date":src.economic_date}),
        ])
        .map_err(super::codec::map_db_error)?;
    }
    repo.insert_invoice(&plan.shipment_invoice).await?;
    repo.insert_sales_book_row(&plan.sales_row).await?;
    let mut rates = vec![plan.sales_rate_row];
    let mut purchase_ids = Vec::new();
    for (index, (invoice, vat, gross, rate, settlement)) in allocations.into_iter().enumerate() {
        let mut purchase = plan
            .advance_deduction_purchase_row
            .clone()
            .ok_or_else(|| rej("aifina.tax.invalid_amount", "missing positive deduction"))?;
        if index != 0 {
            purchase.id = TaxId::generate();
        }
        purchase_ids.push(purchase.id.clone());
        purchase.vat_invoice_id = invoice;
        purchase.deductible_vat = vat;
        purchase.purchase_gross = gross;
        let base = if let Some((leg, entry)) = settlement {
            purchase.source_entry_id = entry;
            purchase.allocation_key = leg.as_str().to_owned();
            // Each purchase row and immutable settlement leg are committed in the same TX.
            repo.insert_purchase_book_row(&purchase).await?;
            repo.record_settlement_deduction(&leg, &purchase.id).await?;
            gross.checked_sub(vat).map_err(amount_err)?
        } else {
            purchase.source_entry_id = posted
                .clone()
                .ok_or_else(|| rej("aifina.tax.invalid_amount", "missing deduction entry"))?;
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
        "salesBookRowId": plan.sales_row.id, "purchaseBookRowId": purchase_ids.first(), "purchaseBookRowIds":purchase_ids,
        "line5bAdvanceSfJcs": plan.shipment_invoice.line_5b_advance_sf_jcs,
        "col11aAdvanceSfLine5b": plan.sales_row.col_11a_advance_sf_line5b,
        "col7aShipmentSfRef": plan.advance_deduction_purchase_row.and_then(|row| row.col_7a_shipment_sf_ref),
        "advanceDeductedVat": total_ded, "remainingOpenVats": remaining,
    }))
}
