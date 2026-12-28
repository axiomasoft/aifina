//! Purchase book deduction claims and sales book line recording over [`RuVatDispatchPort`].

#![forbid(unsafe_code)]

use aifina_core::{Money, OrgId, ProblemDetails, TaxId};
use aifina_ledger::domain::settlement::TaxPeriodLockState;
use serde_json::{Value, json};

use crate::engines::ports::{
    RuVatBookLineRate, RuVatDeductionCap, RuVatInvoice, RuVatInvoiceDirection,
    RuVatPurchaseBookRow, RuVatSalesBookRow, RuVatSheetKind,
};
use crate::engines::vat::codec::err_pd as err;
use crate::engines::vat::dispatch_dto::{
    ClaimPurchaseBookCommand, RecordSalesBookCommand, RuVatDispatchPort, VatGlLeg, VatGlPosting,
};
use crate::engines::vat::vat_books_1137_service::{
    DeductionClaimCheck, DeductionOriginKind, FourDateCutoffInput, VatBooks1137Service,
    add_years_inclusive, vat_period_for_date,
};

pub(crate) async fn handle_purchase_claim<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: ClaimPurchaseBookCommand,
    idem: &str,
    now_ms: i64,
) -> Result<Value, ProblemDetails> {
    let pack = repo.load_active_ru_pack().await?;
    pack.require_kvo(&cmd.kvo_code)?;
    let win_years = pack.statutory_limits.deduction_window_years;
    let vp_acc = pack.coa_code("vat_payable")?.to_owned();
    let os_acc = pack.coa_code("vat_input_os")?.to_owned();
    let nma_acc = pack.coa_code("vat_input_nma")?.to_owned();
    let goods_acc = pack.coa_code("vat_input_goods")?.to_owned();

    // Validate filing-unit agreement for an existing invoice BEFORE checking period lock.
    let existing = match (&cmd.vat_invoice_id, &cmd.new_invoice) {
        (Some(id), None) => {
            let Some((inv, source)) = repo.load_invoice_with_meta(id).await? else {
                return Err(err(
                    404,
                    "aifina.tax.invoice_not_found",
                    format!("invoice `{id}` missing"),
                ));
            };
            if source.filing_unit_id != cmd.filing_unit_id {
                return Err(err(
                    422,
                    "aifina.tax.filing_unit_mismatch",
                    format!("invoice `{id}` on `{}`", source.filing_unit_id),
                ));
            }
            let Some(cap) = repo.load_deduction_cap(id).await? else {
                return Err(err(
                    404,
                    "aifina.tax.cap_not_found",
                    format!("cap `{id}` missing"),
                ));
            };
            Some((inv, cap, source))
        }
        (None, Some(_)) => None,
        _ => {
            return Err(err(
                422,
                "aifina.validation.invalid_payload",
                "supply vatInvoiceId or newInvoice",
            ));
        }
    };

    let svc = VatBooks1137Service::new(pack);
    let lock = repo
        .load_vat_period_lock(&cmd.filing_unit_id, &cmd.target_vat_period)
        .await?;
    let dec = svc.evaluate_four_date_cutoff(&FourDateCutoffInput {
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

    let req_acc = cmd.title_transfer_date.max(cmd.physical_receipt_date);
    let (doc, seller, number) = match (&existing, &cmd.new_invoice) {
        (Some((invoice, _, src)), _) => (
            &src.source_doc_id,
            &invoice.counterparty_id,
            &invoice.number,
        ),
        (_, Some(invoice)) => (
            &invoice.source_doc_id,
            &invoice.seller_party_id,
            &invoice.number,
        ),
        _ => {
            return Err(err(
                422,
                "aifina.validation.invalid_payload",
                "missing invoice source",
            ));
        }
    };
    repo.require_purchase_original(doc, seller, number, req_acc)
        .await?;
    let asset_class = repo.asset_purchase_class(doc).await?;
    let (inv, cap, src, origin) = if let Some((i, c, src)) = existing {
        let orig = add_years_inclusive(c.window_expires_on, -win_years)?;
        (i, c, src, orig)
    } else {
        let Some(ni) = cmd.new_invoice else {
            return Err(err(
                422,
                "aifina.validation.invalid_payload",
                "missing newInvoice",
            ));
        };
        let tk = format!("{idem}:tax");
        let src = repo
            .commit_tax_event(
                &cmd.filing_unit_id,
                &ni.source_doc_id,
                ni.reporting_period.as_deref(),
                &tk,
                now_ms,
            )
            .await?;
        let inv = RuVatInvoice {
            id: TaxId::generate(),
            org_id: org_id.clone(),
            tax_event_id: src.tax_event_id.clone(),
            direction: RuVatInvoiceDirection::Received,
            invoice_kind: ni.invoice_kind,
            number: ni.number,
            invoice_date: src.economic_date,
            correction_no: 0,
            correction_date: None,
            orig_vat_invoice_id: ni.orig_vat_invoice_id,
            tax_point_date_override: ni.tax_point_date_override,
            counterparty_id: ni.seller_party_id,
            ip_ogrnip: ni.ip_ogrnip,
            ip_ogrnip_date: ni.ip_ogrnip_date,
            line_5_payment_docs_jcs: "[]".into(),
            line_5a_shipping_docs_jcs: "[]".into(),
            line_5b_advance_sf_jcs: "[]".into(),
            net: src.net,
            vat: src.vat,
            gross: src.gross,
            no_partial_split: ni.no_partial_split || asset_class.is_some(),
            created_at_ms: now_ms,
        };
        let cap = RuVatDeductionCap {
            id: TaxId::generate(),
            org_id: org_id.clone(),
            vat_invoice_id: inv.id.clone(),
            orig_vat: src.vat,
            cum_deducted: Money::zero(src.vat.currency),
            window_expires_on: add_years_inclusive(req_acc, win_years)?,
            no_partial_split: ni.no_partial_split || asset_class.is_some(),
            updated_at_ms: now_ms,
        };
        repo.insert_invoice(&inv).await?;
        repo.init_deduction_cap(&cap).await?;
        (inv, cap, src, req_acc)
    };

    svc.validate_deduction_claim(&DeductionClaimCheck {
        origin_kind: cmd.origin_kind,
        source_period: vat_period_for_date(origin),
        claim_period: dec.resolved_vat_period.clone(),
        orig_acceptance_date: origin,
        window_expires_on: Some(cap.window_expires_on),
        claim_date: cmd.claim_date,
        orig_vat: cap.orig_vat,
        cum_deducted: cap.cum_deducted,
        claim: cmd.claim_vat,
        no_partial_split: cap.no_partial_split || inv.no_partial_split || asset_class.is_some(),
    })?;

    let is_asset = asset_class.is_some()
        || cap.no_partial_split
        || inv.no_partial_split
        || cmd.origin_kind == DeductionOriginKind::FixedOrIntangibleAsset;
    let cr_acc = if let Some(batches) = &cmd.acquiring_batch_ids {
        if batches.is_empty()
            || asset_class.is_some()
            || cmd.kvo_code != "01"
            || cmd.origin_kind != DeductionOriginKind::StandardPurchase
            || cmd.claim_vat != inv.vat
            || cap.cum_deducted.minor != 0
            || inv.direction != RuVatInvoiceDirection::Received
            || inv.invoice_kind != crate::engines::ports::RuVatInvoiceKind::ShipmentUpd1
            || src.gross != inv.gross
            || src.vat != inv.vat
        {
            return Err(err(
                422,
                "aifina.bank.invalid_acquiring_fee",
                "expected one complete bank invoice",
            ));
        }
        repo.bind_fee_batches(&inv, &src, batches).await?;
        "19.04".to_owned()
    } else if is_asset
        && asset_class
            .as_deref()
            .map_or(cmd.is_nma, |class| class == "INTANGIBLE")
    {
        nma_acc
    } else if is_asset {
        os_acc
    } else {
        goods_acc
    };
    let already_sealed = repo.sealed_deductions(&cap, &src).await?;
    let cumulative = cap
        .cum_deducted
        .checked_add(cmd.claim_vat)
        .map_err(crate::engines::vat::codec::map_db_error)?;
    let base_amount = src.deduction_reporting(cumulative, already_sealed)?;
    let post = VatGlPosting {
        document_id: src.source_doc_id,
        economic_date: cmd.claim_date,
        vat_period: dec.resolved_vat_period.clone(),
        vat_sheet_kind: dec.resolved_sheet_kind,
        legs: vec![VatGlLeg {
            debit_account: vp_acc,
            credit_account: cr_acc,
            amount: cmd.claim_vat,
            base_amount,
            party_id: None,
            contract_id: None,
        }],
        description: format!("Purchase VAT {} ({})", inv.number, dec.resolved_vat_period),
    };
    let gl_id = repo.post_vat_gl_entry(&post, now_ms).await?;
    let upd_cap = repo
        .claim_deduction_cap(&inv.id, cmd.claim_vat.minor, now_ms)
        .await?;
    let row = RuVatPurchaseBookRow {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        filing_unit_id: cmd.filing_unit_id,
        vat_period: dec.resolved_vat_period.clone(),
        sheet_kind: dec.resolved_sheet_kind,
        supplement_no: dec.supplement_no,
        kvo_code: cmd.kvo_code,
        vat_invoice_id: inv.id.clone(),
        col_7a_shipment_sf_ref: cmd.col_7a_shipment_sf_ref,
        seller_party_id: inv.counterparty_id,
        accepted_on_date: cmd.claim_date,
        purchase_gross: inv.gross,
        deductible_vat: cmd.claim_vat,
        rnpt_trace_jcs: "[]".into(),
        source_entry_id: gl_id.clone(),
        allocation_key: cmd.allocation_key.unwrap_or_else(|| "__DIRECT__".into()),
        corrects_row_id: cmd.corrects_row_id,
        created_at_ms: now_ms,
    };
    let rate = RuVatBookLineRate {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        book_kind: "PURCHASE".into(),
        book_row_id: row.id.clone(),
        vat_rate_code: src.vat_rate_code,
        base: inv.net,
        vat: cmd.claim_vat,
        created_at_ms: now_ms,
    };
    repo.insert_purchase_book_row(&row).await?;
    repo.insert_book_line_rates(std::slice::from_ref(&rate))
        .await?;
    Ok(json!({
        "aggregateId": row.id, "purchaseBookRowId": row.id, "vatInvoiceId": inv.id,
        "taxEventId": inv.tax_event_id, "sourceEntryId": gl_id,
        "vatPeriod": dec.resolved_vat_period, "sheetKind": dec.resolved_sheet_kind,
        "supplementNo": dec.supplement_no, "claimedVat": cmd.claim_vat,
        "cumDeducted": upd_cap.cum_deducted, "origVat": upd_cap.orig_vat,
    }))
}

pub(crate) async fn handle_sales_record<R: RuVatDispatchPort>(
    repo: &mut R,
    org_id: &OrgId,
    cmd: RecordSalesBookCommand,
    idem: &str,
    now_ms: i64,
) -> Result<Value, ProblemDetails> {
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
    let post_date = cmd
        .issue_invoice
        .as_ref()
        .and_then(|ii| ii.invoice_date)
        .unwrap_or(src.economic_date);
    let post = VatGlPosting {
        document_id: src.source_doc_id,
        economic_date: post_date,
        vat_period: cmd.vat_period.clone(),
        vat_sheet_kind: cmd.sheet_kind,
        legs: vec![VatGlLeg {
            debit_account: pack.coa_code("sales_vat")?.to_owned(),
            credit_account: pack.coa_code("vat_payable")?.to_owned(),
            amount: src.vat,
            base_amount: src.reporting_vat,
            party_id: None,
            contract_id: None,
        }],
        description: format!("Sales VAT KVO {} ({})", cmd.kvo_code, cmd.vat_period),
    };
    let gl_id = repo.post_vat_gl_entry(&post, now_ms).await?;
    let inv_id = if let Some(ii) = cmd.issue_invoice {
        let inv_date = ii.invoice_date.unwrap_or(src.economic_date);
        let inv = RuVatInvoice {
            id: TaxId::generate(),
            org_id: org_id.clone(),
            tax_event_id: src.tax_event_id.clone(),
            direction: RuVatInvoiceDirection::Issued,
            invoice_kind: ii.invoice_kind,
            number: ii.number,
            invoice_date: inv_date,
            correction_no: ii.correction_no,
            correction_date: ii.correction_date,
            orig_vat_invoice_id: ii.orig_vat_invoice_id,
            tax_point_date_override: (inv_date != src.economic_date).then_some(src.economic_date),
            counterparty_id: ii.counterparty_id,
            ip_ogrnip: ii.ip_ogrnip,
            ip_ogrnip_date: ii.ip_ogrnip_date,
            line_5_payment_docs_jcs: "[]".into(),
            line_5a_shipping_docs_jcs: "[]".into(),
            line_5b_advance_sf_jcs: "[]".into(),
            net: src.net,
            vat: src.vat,
            gross: src.gross,
            no_partial_split: false,
            created_at_ms: now_ms,
        };
        repo.insert_invoice(&inv).await?;
        Some(inv.id)
    } else {
        None
    };
    let z = Money::zero(src.gross.currency);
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
        sales_gross: src.gross,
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
        source_entry_id: gl_id.clone(),
        allocation_key: cmd.allocation_key.unwrap_or_else(|| "__DIRECT__".into()),
        corrects_row_id: cmd.corrects_row_id,
        created_at_ms: now_ms,
    };
    let head = src
        .vat_rate_code
        .split('/')
        .next()
        .unwrap_or(&src.vat_rate_code);
    match head {
        "22" => (row.base_22, row.vat_22) = (src.net, src.vat),
        "10" => (row.base_10, row.vat_10) = (src.net, src.vat),
        "7" => (row.base_7, row.vat_7) = (src.net, src.vat),
        "5" => (row.base_5, row.vat_5) = (src.net, src.vat),
        "0" | "WITHOUT_VAT" => row.base_0 = src.net,
        "20" => (row.col_14a_pre2026_base, row.col_17a_pre2026_vat20) = (src.net, src.vat),
        o => {
            return Err(err(
                422,
                "aifina.tax.invalid_vat_rate_code",
                format!("bad rate `{o}`"),
            ));
        }
    }
    let rate = RuVatBookLineRate {
        id: TaxId::generate(),
        org_id: org_id.clone(),
        book_kind: "SALES".into(),
        book_row_id: row.id.clone(),
        vat_rate_code: src.vat_rate_code,
        base: src.net,
        vat: src.vat,
        created_at_ms: now_ms,
    };
    repo.insert_sales_book_row(&row).await?;
    repo.insert_book_line_rates(std::slice::from_ref(&rate))
        .await?;
    Ok(json!({
        "aggregateId": row.id, "salesBookRowId": row.id, "vatInvoiceId": inv_id,
        "taxEventId": src.tax_event_id, "sourceEntryId": gl_id, "vatPeriod": cmd.vat_period,
        "sheetKind": cmd.sheet_kind, "supplementNo": supp, "salesGross": src.gross, "vat": src.vat,
    }))
}
