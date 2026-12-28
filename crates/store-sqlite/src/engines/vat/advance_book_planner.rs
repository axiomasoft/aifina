//! Pure operational book projection planners for advance receipt (`ADVANCE_ASCHF` / `RATE_TOPUP_KSF`)
//! and shipment advance clearing (`SHIPMENT_UPD1`, line `5b`, col `11a`, col `7a`).

#![forbid(unsafe_code)]

use aifina_core::{
    BusinessDate, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails, TaxId,
};

use crate::engines::ports::{
    AdvanceSfLink, RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatBookLineRate, RuVatInvoice,
    RuVatInvoiceDirection, RuVatInvoiceKind, RuVatPackConfig, RuVatPurchaseBookRow,
    RuVatSalesBookRow, RuVatSheetKind,
};
use crate::engines::vat::advance_vat_76_coordinator::{
    build_col_7a_shipment_ref, build_line_5b_and_col_11a,
};
use crate::engines::vat::vat_books_1137_service::vat_period_for_date;

/// Pure operational book projection produced on advance receipt (`ADVANCE_ASCHF` or `RATE_TOPUP_KSF`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvanceOpenBookPlan {
    /// Issued advance invoice.
    pub invoice: RuVatInvoice,
    /// Sales book row registered with KVO from `.atcp`.
    pub sales_row: RuVatSalesBookRow,
    /// Rate breakdown row for the sales book.
    pub rate_row: RuVatBookLineRate,
    /// Advance VAT ledger row (`RECEIVED_76AV`).
    pub ledger_row: RuVatAdvanceLedgerRow,
}

/// Inputs for planning an advance receipt / rate-topup KSF operational book projection.
#[derive(Debug, Clone)]
pub struct AdvanceOpenBookInput {
    /// Owning organization.
    pub org_id: OrgId,
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Linked immutable `tax_event` ID.
    pub tax_event_id: TaxId,
    /// Buyer party ID.
    pub buyer_party_id: PartyId,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Invoice kind (`AdvanceAschf` or `RateTopupKsf`).
    pub invoice_kind: RuVatInvoiceKind,
    /// Invoice number.
    pub number: String,
    /// Invoice date.
    pub invoice_date: BusinessDate,
    /// Optional original advance SF ID (for `RateTopupKsf`).
    pub orig_vat_invoice_id: Option<TaxId>,
    /// Settlement position verified against the source advance, when one exists.
    pub open_item_id: Option<PrefixedUlid>,
    /// Gross advance amount.
    pub gross: Money,
    /// Advance VAT amount.
    pub vat: Money,
    /// Normalized VAT rate code from `.atcp`.
    pub vat_rate_code: String,
    /// KVO code from `.atcp`.
    pub kvo_code: String,
    /// Idempotent allocation key.
    pub allocation_key: String,
    /// Optional IP OGRNIP.
    pub ip_ogrnip: Option<String>,
    /// Optional IP OGRNIP date.
    pub ip_ogrnip_date: Option<BusinessDate>,
    /// Timestamp (Unix ms).
    pub now_ms: i64,
}

/// Pure operational book projection produced when clearing customer advances upon shipment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvanceClearBookPlan {
    /// Issued shipment invoice (`SHIPMENT_UPD1`) with populated `line_5b_advance_sf_jcs`.
    pub shipment_invoice: RuVatInvoice,
    /// Sales book row with populated `col_11a_advance_sf_line5b`.
    pub sales_row: RuVatSalesBookRow,
    /// Rate breakdown row for the sales book.
    pub sales_rate_row: RuVatBookLineRate,
    /// Purchase book deduction row with populated `col_7a_shipment_sf_ref`.
    pub advance_deduction_purchase_row: Option<RuVatPurchaseBookRow>,
}

/// Inputs for planning shipment & advance-clearing operational book records.
#[derive(Debug, Clone)]
pub struct AdvanceClearBookInput {
    /// Owning organization.
    pub org_id: OrgId,
    /// Authoritative filing unit (`tax_filing_unit.id`).
    pub filing_unit_id: TaxId,
    /// Linked immutable `tax_event` ID.
    pub tax_event_id: TaxId,
    /// Buyer party ID.
    pub buyer_party_id: PartyId,
    /// Source sealed journal entry ID.
    pub source_entry_id: JournalEntryId,
    /// Shipment invoice number (`УПД 5.03`).
    pub shipment_sf_no: String,
    /// Shipment date.
    pub shipment_sf_date: BusinessDate,
    /// Shipment gross amount.
    pub shipment_gross: Money,
    /// Shipment VAT amount.
    pub shipment_vat: Money,
    /// Normalized shipment VAT rate code from `.atcp`.
    pub shipment_vat_rate_code: String,
    /// Deducted advance VAT amount.
    pub advance_deducted_vat: Money,
    /// Primary cleared advance invoice ID referenced in seller's purchase book.
    pub primary_advance_invoice_id: TaxId,
    /// Cleared advance SF & rate-topup KSF references for line `5б` / col `11а`.
    pub cleared_advance_refs: Vec<AdvanceSfLink>,
    /// Sales KVO from `.atcp`.
    pub sales_kvo: String,
    /// Advance deduction purchase KVO from `.atcp`.
    pub advance_deduction_kvo: String,
    /// Idempotent allocation key.
    pub allocation_key: String,
    /// Optional IP OGRNIP.
    pub ip_ogrnip: Option<String>,
    /// Optional IP OGRNIP date.
    pub ip_ogrnip_date: Option<BusinessDate>,
    /// Timestamp (Unix ms).
    pub now_ms: i64,
}

struct CommonIssue {
    ids: (OrgId, TaxId, TaxId, PartyId, JournalEntryId),
    doc: (RuVatInvoiceKind, String, BusinessDate, Option<TaxId>),
    amounts: (Money, Money, Money),
    codes: (String, String, String),
    ip: (Option<String>, Option<BusinessDate>),
    refs: (String, Option<String>, i64),
}

fn build_issue_and_sales(
    c: CommonIssue,
) -> Result<(RuVatInvoice, RuVatSalesBookRow, RuVatBookLineRate), ProblemDetails> {
    let (
        (org_id, filing_unit_id, tax_event_id, buyer_party_id, source_entry_id),
        (gross, net, vat),
    ) = (c.ids, c.amounts);
    let ((kind, number, date, orig_id), (rate_code, kvo_code, allocation_key)) = (c.doc, c.codes);
    let (inv_id, sales_id, (line_5b, col_11a, now_ms)) =
        (TaxId::generate(), TaxId::generate(), c.refs);
    let invoice = RuVatInvoice {
        id: inv_id.clone(),
        org_id: org_id.clone(),
        tax_event_id,
        direction: RuVatInvoiceDirection::Issued,
        invoice_kind: kind,
        number,
        invoice_date: date,
        correction_no: 0,
        correction_date: None,
        orig_vat_invoice_id: orig_id,
        tax_point_date_override: None,
        counterparty_id: buyer_party_id.clone(),
        ip_ogrnip: c.ip.0,
        ip_ogrnip_date: c.ip.1,
        line_5_payment_docs_jcs: "[]".to_owned(),
        line_5a_shipping_docs_jcs: "[]".to_owned(),
        line_5b_advance_sf_jcs: line_5b,
        net,
        vat,
        gross,
        no_partial_split: false,
        created_at_ms: now_ms,
    };
    let z = Money::zero(gross.currency);
    let mut row = RuVatSalesBookRow {
        id: sales_id.clone(),
        org_id: org_id.clone(),
        filing_unit_id,
        vat_period: vat_period_for_date(date),
        sheet_kind: RuVatSheetKind::Main,
        supplement_no: 0,
        kvo_code,
        vat_invoice_id: Some(inv_id),
        col_11a_advance_sf_line5b: col_11a,
        buyer_party_id: Some(buyer_party_id),
        sales_gross: gross,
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
        source_entry_id,
        allocation_key,
        corrects_row_id: None,
        created_at_ms: now_ms,
    };
    set_sales_rate(&mut row, &rate_code, net, vat)?;
    let rate = RuVatBookLineRate {
        id: TaxId::generate(),
        org_id,
        book_kind: "SALES".to_owned(),
        book_row_id: sales_id,
        vat_rate_code: rate_code,
        base: net,
        vat,
        created_at_ms: now_ms,
    };
    Ok((invoice, row, rate))
}

pub(super) fn set_sales_rate(
    row: &mut RuVatSalesBookRow,
    rate_code: &str,
    net: Money,
    vat: Money,
) -> Result<(), ProblemDetails> {
    match rate_code.split('/').next().unwrap_or(rate_code) {
        "22" => (row.base_22, row.vat_22) = (net, vat),
        "10" => (row.base_10, row.vat_10) = (net, vat),
        "7" => (row.base_7, row.vat_7) = (net, vat),
        "5" => (row.base_5, row.vat_5) = (net, vat),
        "0" | "WITHOUT_VAT" => row.base_0 = net,
        "20" => (row.col_14a_pre2026_base, row.col_17a_pre2026_vat20) = (net, vat),
        other => {
            return Err(err(
                "aifina.tax.invalid_vat_rate_code",
                format!("bad rate `{other}`"),
            ));
        }
    }
    Ok(())
}

/// Plans pure operational records for an advance receipt (`ADVANCE_ASCHF` / `RATE_TOPUP_KSF`).
pub fn plan_advance_open_books(
    pack: &RuVatPackConfig,
    i: AdvanceOpenBookInput,
) -> Result<AdvanceOpenBookPlan, ProblemDetails> {
    pack.require_kvo(&i.kvo_code)?;
    let net = sub_money(i.gross, i.vat)?;
    let (invoice, sales_row, rate_row) = build_issue_and_sales(CommonIssue {
        ids: (
            i.org_id.clone(),
            i.filing_unit_id,
            i.tax_event_id,
            i.buyer_party_id.clone(),
            i.source_entry_id,
        ),
        doc: (
            i.invoice_kind,
            i.number,
            i.invoice_date,
            i.orig_vat_invoice_id,
        ),
        amounts: (i.gross, net, i.vat),
        codes: (i.vat_rate_code, i.kvo_code, i.allocation_key),
        ip: (i.ip_ogrnip, i.ip_ogrnip_date),
        refs: ("[]".to_owned(), None, i.now_ms),
    })?;
    let ledger_row = RuVatAdvanceLedgerRow {
        id: TaxId::generate(),
        org_id: i.org_id,
        ledger_kind: RuVatAdvanceLedgerKind::Received76Av,
        vat_invoice_id: invoice.id.clone(),
        open_item_id: i.open_item_id,
        party_id: i.buyer_party_id,
        orig_vat: i.vat,
        open_vat: i.vat,
        updated_at_ms: i.now_ms,
    };
    Ok(AdvanceOpenBookPlan {
        invoice,
        sales_row,
        rate_row,
        ledger_row,
    })
}

pub(super) fn require_shipment_kvo(
    pack: &RuVatPackConfig,
    code: &str,
) -> Result<(), ProblemDetails> {
    // SHIPMENT_UPD1 is the ordinary shipment in the signed KVO catalog.
    if code != "01"
        || !pack
            .kvo
            .get(code)
            .is_some_and(|k| matches!(k.book.as_str(), "SALES" | "BOTH"))
    {
        return Err(err(
            "aifina.tax.invalid_input",
            "shipment requires sales KVO 01",
        ));
    }
    Ok(())
}

/// Plans shipment `SHIPMENT_UPD1`, sales-book `col_11a`, and purchase-book `col_7a` records.
pub fn plan_advance_clear_books(
    pack: &RuVatPackConfig,
    i: AdvanceClearBookInput,
) -> Result<AdvanceClearBookPlan, ProblemDetails> {
    require_shipment_kvo(pack, &i.sales_kvo)?;
    pack.require_kvo(&i.advance_deduction_kvo)?;
    if i.advance_deducted_vat.currency != i.shipment_gross.currency {
        let m = format!(
            "advance_deducted_vat {} != {}",
            i.advance_deducted_vat.currency, i.shipment_gross.currency
        );
        return Err(err("aifina.tax.currency_mismatch", m));
    }
    let (line_5b, col_11a) = build_line_5b_and_col_11a(&i.cleared_advance_refs)?;
    let col_7a = build_col_7a_shipment_ref(&i.shipment_sf_no, i.shipment_sf_date);
    let net = sub_money(i.shipment_gross, i.shipment_vat)?;
    let (shipment_invoice, sales_row, sales_rate_row) = build_issue_and_sales(CommonIssue {
        ids: (
            i.org_id.clone(),
            i.filing_unit_id.clone(),
            i.tax_event_id,
            i.buyer_party_id.clone(),
            i.source_entry_id.clone(),
        ),
        doc: (
            RuVatInvoiceKind::ShipmentUpd1,
            i.shipment_sf_no,
            i.shipment_sf_date,
            None,
        ),
        amounts: (i.shipment_gross, net, i.shipment_vat),
        codes: (
            i.shipment_vat_rate_code,
            i.sales_kvo,
            i.allocation_key.clone(),
        ),
        ip: (i.ip_ogrnip, i.ip_ogrnip_date),
        refs: (line_5b, col_11a, i.now_ms),
    })?;
    let advance_deduction_purchase_row =
        (i.advance_deducted_vat.minor > 0).then(|| RuVatPurchaseBookRow {
            id: TaxId::generate(),
            org_id: i.org_id,
            filing_unit_id: i.filing_unit_id,
            vat_period: sales_row.vat_period.clone(),
            sheet_kind: RuVatSheetKind::Main,
            supplement_no: 0,
            kvo_code: i.advance_deduction_kvo,
            vat_invoice_id: i.primary_advance_invoice_id,
            col_7a_shipment_sf_ref: Some(col_7a),
            seller_party_id: i.buyer_party_id,
            accepted_on_date: i.shipment_sf_date,
            purchase_gross: i.shipment_gross,
            deductible_vat: i.advance_deducted_vat,
            rnpt_trace_jcs: "[]".to_owned(),
            source_entry_id: i.source_entry_id,
            allocation_key: i.allocation_key,
            corrects_row_id: None,
            created_at_ms: i.now_ms,
        });
    Ok(AdvanceClearBookPlan {
        shipment_invoice,
        sales_row,
        sales_rate_row,
        advance_deduction_purchase_row,
    })
}

/// Apply persisted shipment traces to both books in the clearing transaction.
pub(crate) async fn plan_shipment_books(
    repo: &mut impl super::dispatch_dto::RuVatDispatchPort,
    doc: &aifina_core::DocumentId,
    pack: &RuVatPackConfig,
    input: AdvanceClearBookInput,
) -> Result<AdvanceClearBookPlan, ProblemDetails> {
    let mut plan = plan_advance_clear_books(pack, input)?;
    let cost = &mut plan.sales_row.rnpt_trace_cost;
    let mut codes = Vec::new();
    for (code, net) in repo.shipment_traces(doc).await? {
        *cost = cost
            .checked_add(net)
            .map_err(|e| err("aifina.tax.invalid_amount", e))?;
        codes.push(code);
    }
    if let Some(row) = &mut plan.advance_deduction_purchase_row {
        row.rnpt_trace_jcs = aifina_core::canonicalize_jcs_string(&codes)
            .map_err(|e| err("aifina.tax.invalid_input", e))?;
    }
    Ok(plan)
}

fn sub_money(gross: Money, vat: Money) -> Result<Money, ProblemDetails> {
    gross
        .checked_sub(vat)
        .map_err(|e| err("aifina.tax.invalid_amount", e))
}
fn err(code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(422)
}
