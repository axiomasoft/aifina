//! Purchase book deduction claims and sales book line recording over [`RuVatDispatchPort`].

#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, Money, OrgId, ProblemDetails, TaxId};
use aifina_ledger::domain::settlement::TaxPeriodLockState;

use crate::ports::{
    RuVatBookLineRate, RuVatDeductionCap, RuVatInvoice, RuVatInvoiceDirection,
    RuVatPurchaseBookRow, RuVatSalesBookRow, RuVatSheetKind,
};
use crate::vat::dispatch_dto::{
    ClaimPurchaseBookCommand, ClaimPurchaseBookReceipt, RecordSalesBookCommand,
    RecordSalesBookReceipt, RuVatDispatchPort,
};
use crate::vat::vat_books_1137_service::{
    DeductionClaimCheck, FourDateCutoffInput, VatBooks1137Service, vat_period_for_date,
};

fn err(status: u16, code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(status)
}

fn add_years_inclusive(date: BusinessDate, years: i32) -> Result<BusinessDate, ProblemDetails> {
    let d = date.inner();
    let ty = i32::from(d.year())
        .checked_add(years)
        .and_then(|y| i16::try_from(y).ok())
        .ok_or_else(|| err(422, "aifina.tax.invalid_input", "year overflow"))?;
    let r = if d.month() == 2 && d.day() == 29 {
        BusinessDate::new(ty, 2, 29).or_else(|_| BusinessDate::new(ty, 2, 28))
    } else {
        BusinessDate::new(ty, d.month(), d.day())
    };
    r.map_err(|e| err(422, "aifina.tax.invalid_input", e))
}

pub(crate) async fn handle_purchase_claim<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: ClaimPurchaseBookCommand,
    now_ms: i64,
) -> Result<ClaimPurchaseBookReceipt, ProblemDetails> {
    let pack = repo.load_active_ru_pack().await?;
    pack.require_kvo(&cmd.kvo_code)?;
    let win_years = pack.statutory_limits.deduction_window_years;
    let svc = VatBooks1137Service::new(pack);
    let lock = repo
        .load_vat_period_lock(&cmd.filing_unit_id, &cmd.target_vat_period)
        .await?;
    let decision = svc.evaluate_four_date_cutoff(&FourDateCutoffInput {
        title_transfer_date: cmd.title_transfer_date,
        physical_receipt_date: cmd.physical_receipt_date,
        sf_received_at_ms: cmd.sf_received_at_ms,
        org_tz_offset_minutes: cmd.org_tz_offset_minutes,
        buyer_consent_at_ms: cmd.buyer_consent_at_ms,
        is_ukd_decrease: cmd.is_ukd_decrease,
        target_vat_period: cmd.target_vat_period.clone(),
        target_sheet_kind: cmd.target_sheet_kind,
        period_lock_status: lock,
    })?;
    let orig_accept = cmd.title_transfer_date.max(cmd.physical_receipt_date);
    let (inv, cap) = match (cmd.vat_invoice_id, cmd.new_invoice) {
        (Some(id), None) => {
            let inv = repo.load_invoice(&id).await?.ok_or_else(|| {
                err(
                    404,
                    "aifina.tax.invoice_not_found",
                    format!("invoice `{id}` not found"),
                )
            })?;
            let cap = repo.load_deduction_cap(&id).await?.ok_or_else(|| {
                err(
                    404,
                    "aifina.tax.cap_not_found",
                    format!("deduction cap `{id}` not found"),
                )
            })?;
            (inv, cap)
        }
        (None, Some(ni)) => {
            if ni
                .net
                .checked_add(ni.vat)
                .map_err(|e| err(422, "aifina.tax.invalid_amount", e))?
                != ni.gross
            {
                return Err(err(
                    422,
                    "aifina.tax.invalid_amount",
                    "net + vat must equal gross",
                ));
            }
            let inv = RuVatInvoice {
                id: TaxId::generate(),
                org_id: org_id.clone(),
                tax_event_id: ni.tax_event_id,
                direction: RuVatInvoiceDirection::Received,
                invoice_kind: ni.invoice_kind,
                number: ni.number,
                invoice_date: ni.invoice_date,
                correction_no: 0,
                correction_date: None,
                orig_vat_invoice_id: ni.orig_vat_invoice_id,
                tax_point_date_override: ni.tax_point_date_override,
                counterparty_id: ni.seller_party_id,
                ip_ogrnip: ni.ip_ogrnip,
                ip_ogrnip_date: ni.ip_ogrnip_date,
                line_5_payment_docs_jcs: "[]".to_owned(),
                line_5a_shipping_docs_jcs: "[]".to_owned(),
                line_5b_advance_sf_jcs: "[]".to_owned(),
                net: ni.net,
                vat: ni.vat,
                gross: ni.gross,
                no_partial_split: ni.no_partial_split,
                created_at_ms: now_ms,
            };
            let cap = RuVatDeductionCap {
                id: TaxId::generate(),
                org_id: org_id.clone(),
                vat_invoice_id: inv.id.clone(),
                orig_vat: ni.vat,
                cum_deducted: Money::zero(ni.vat.currency),
                window_expires_on: add_years_inclusive(orig_accept, win_years)?,
                no_partial_split: ni.no_partial_split,
                updated_at_ms: now_ms,
            };
            repo.insert_invoice(&inv).await?;
            repo.init_deduction_cap(&cap).await?;
            (inv, cap)
        }
        _ => {
            return Err(err(
                422,
                "aifina.validation.invalid_payload",
                "supply exactly one of vatInvoiceId or newInvoice",
            ));
        }
    };
    svc.validate_deduction_claim(&DeductionClaimCheck {
        origin_kind: cmd.origin_kind.into(),
        source_period: vat_period_for_date(orig_accept),
        claim_period: decision.resolved_vat_period.clone(),
        orig_acceptance_date: orig_accept,
        claim_date: cmd.claim_date,
        orig_vat: cap.orig_vat,
        cum_deducted: cap.cum_deducted,
        claim: cmd.claim_vat,
        no_partial_split: cap.no_partial_split || inv.no_partial_split,
    })?;
    let updated_cap = repo
        .claim_deduction_cap(&inv.id, cmd.claim_vat.minor, now_ms)
        .await?;
    let row = RuVatPurchaseBookRow {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        filing_unit_id: cmd.filing_unit_id,
        vat_period: decision.resolved_vat_period.clone(),
        sheet_kind: decision.resolved_sheet_kind,
        supplement_no: decision.supplement_no,
        kvo_code: cmd.kvo_code,
        vat_invoice_id: inv.id.clone(),
        col_7a_shipment_sf_ref: cmd.col_7a_shipment_sf_ref,
        seller_party_id: inv.counterparty_id,
        accepted_on_date: cmd.claim_date,
        purchase_gross: inv.gross,
        deductible_vat: cmd.claim_vat,
        rnpt_trace_jcs: "[]".to_owned(),
        source_entry_id: cmd.source_entry_id,
        allocation_key: cmd
            .allocation_key
            .unwrap_or_else(|| "__DIRECT__".to_owned()),
        corrects_row_id: cmd.corrects_row_id,
        created_at_ms: now_ms,
    };
    let rate = RuVatBookLineRate {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        book_kind: "PURCHASE".to_owned(),
        book_row_id: row.id.clone(),
        vat_rate_code: cmd.vat_rate_code,
        base: inv.net,
        vat: cmd.claim_vat,
        created_at_ms: now_ms,
    };
    repo.insert_purchase_book_row(&row).await?;
    repo.insert_book_line_rates(std::slice::from_ref(&rate))
        .await?;
    Ok(ClaimPurchaseBookReceipt {
        aggregate_id: row.id.clone(),
        purchase_book_row_id: row.id,
        vat_invoice_id: inv.id,
        vat_period: decision.resolved_vat_period,
        sheet_kind: decision.resolved_sheet_kind,
        supplement_no: decision.supplement_no,
        claimed_vat: cmd.claim_vat,
        cum_deducted: updated_cap.cum_deducted,
        orig_vat: updated_cap.orig_vat,
    })
}

pub(crate) async fn handle_sales_record<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: RecordSalesBookCommand,
    now_ms: i64,
) -> Result<RecordSalesBookReceipt, ProblemDetails> {
    let pack = repo.load_active_ru_pack().await?;
    pack.require_kvo(&cmd.kvo_code)?;
    let supp = match cmd.sheet_kind {
        RuVatSheetKind::Main => {
            if repo
                .load_vat_period_lock(&cmd.filing_unit_id, &cmd.vat_period)
                .await?
                == TaxPeriodLockState::FiledLocked
            {
                return Err(err(
                    409,
                    "aifina.tax.period_locked",
                    format!("{} main is FILED_LOCKED", cmd.vat_period),
                ));
            }
            0
        }
        RuVatSheetKind::AdditionalSheet => cmd.supplement_no.max(1),
    };
    if cmd.base.currency != cmd.sales_gross.currency || cmd.vat.currency != cmd.sales_gross.currency
    {
        return Err(err(
            422,
            "aifina.tax.currency_mismatch",
            "salesGross, base, and vat must share currency",
        ));
    }
    let inv_id = if let Some(ii) = cmd.issue_invoice {
        let inv = RuVatInvoice {
            id: TaxId::generate(),
            org_id: org_id.clone(),
            tax_event_id: ii.tax_event_id,
            direction: RuVatInvoiceDirection::Issued,
            invoice_kind: ii.invoice_kind,
            number: ii.number,
            invoice_date: ii.invoice_date,
            correction_no: ii.correction_no,
            correction_date: ii.correction_date,
            orig_vat_invoice_id: ii.orig_vat_invoice_id,
            tax_point_date_override: ii.tax_point_date_override,
            counterparty_id: ii.counterparty_id,
            ip_ogrnip: ii.ip_ogrnip,
            ip_ogrnip_date: ii.ip_ogrnip_date,
            line_5_payment_docs_jcs: "[]".to_owned(),
            line_5a_shipping_docs_jcs: "[]".to_owned(),
            line_5b_advance_sf_jcs: "[]".to_owned(),
            net: cmd.base,
            vat: cmd.vat,
            gross: cmd.sales_gross,
            no_partial_split: false,
            created_at_ms: now_ms,
        };
        repo.insert_invoice(&inv).await?;
        Some(inv.id)
    } else {
        None
    };
    let z = Money::zero(cmd.sales_gross.currency);
    let mut row = RuVatSalesBookRow {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        filing_unit_id: cmd.filing_unit_id,
        vat_period: cmd.vat_period.clone(),
        sheet_kind: cmd.sheet_kind,
        supplement_no: supp,
        kvo_code: cmd.kvo_code,
        vat_invoice_id: inv_id.clone(),
        col_11a_advance_sf_line5b: None,
        buyer_party_id: cmd.buyer_party_id,
        sales_gross: cmd.sales_gross,
        base_22: z,
        vat_22: z,
        base_10: z,
        vat_10: z,
        base_7: z,
        vat_7: z,
        base_5: z,
        vat_5: z,
        base_0: z,
        col_14a_pre2026_base: z,
        col_17a_pre2026_vat20: z,
        rnpt_trace_cost: z,
        source_entry_id: cmd.source_entry_id,
        allocation_key: cmd
            .allocation_key
            .unwrap_or_else(|| "__DIRECT__".to_owned()),
        corrects_row_id: cmd.corrects_row_id,
        created_at_ms: now_ms,
    };
    match cmd
        .vat_rate_code
        .split('/')
        .next()
        .unwrap_or(&cmd.vat_rate_code)
    {
        "22" => (row.base_22, row.vat_22) = (cmd.base, cmd.vat),
        "10" => (row.base_10, row.vat_10) = (cmd.base, cmd.vat),
        "7" => (row.base_7, row.vat_7) = (cmd.base, cmd.vat),
        "5" => (row.base_5, row.vat_5) = (cmd.base, cmd.vat),
        "0" | "WITHOUT_VAT" => row.base_0 = cmd.base,
        "20" => (row.col_14a_pre2026_base, row.col_17a_pre2026_vat20) = (cmd.base, cmd.vat),
        other => {
            return Err(err(
                422,
                "aifina.tax.invalid_vat_rate_code",
                format!("unsupported VAT rate code `{other}`"),
            ));
        }
    }
    let rate = RuVatBookLineRate {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        book_kind: "SALES".to_owned(),
        book_row_id: row.id.clone(),
        vat_rate_code: cmd.vat_rate_code,
        base: cmd.base,
        vat: cmd.vat,
        created_at_ms: now_ms,
    };
    repo.insert_sales_book_row(&row).await?;
    repo.insert_book_line_rates(std::slice::from_ref(&rate))
        .await?;
    Ok(RecordSalesBookReceipt {
        aggregate_id: row.id.clone(),
        sales_book_row_id: row.id,
        vat_invoice_id: inv_id,
        vat_period: cmd.vat_period,
        sheet_kind: cmd.sheet_kind,
        supplement_no: supp,
        sales_gross: cmd.sales_gross,
        vat: cmd.vat,
    })
}
