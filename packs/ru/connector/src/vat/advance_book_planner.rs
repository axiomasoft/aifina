//! Pure operational book projection planners for advance receipt (`ADVANCE_ASCHF` / `RATE_TOPUP_KSF`)
//! and shipment advance clearing (`SHIPMENT_UPD1`, line `5b`, col `11a`, col `7a`).

#![forbid(unsafe_code)]

use aifina_core::{BusinessDate, JournalEntryId, Money, OrgId, PartyId, ProblemDetails, TaxId};

use crate::ports::{
    AdvanceSfLink, RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatBookLineRate, RuVatInvoice,
    RuVatInvoiceDirection, RuVatInvoiceKind, RuVatPackConfig, RuVatPurchaseBookRow,
    RuVatSalesBookRow, RuVatSheetKind,
};
use crate::vat::advance_vat_76_coordinator::{
    build_col_7a_shipment_ref, build_line_5b_and_col_11a,
};
use crate::vat::vat_books_1137_service::vat_period_for_date;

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
    pub advance_deduction_purchase_row: RuVatPurchaseBookRow,
}

/// Inputs for planning shipment & advance-clearing operational book records.
#[derive(Debug, Clone)]
pub struct AdvanceClearBookInput {
    /// Owning organization.
    pub org_id: OrgId,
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

/// Plans pure operational records for an advance receipt (`ADVANCE_ASCHF` / `RATE_TOPUP_KSF`).
pub fn plan_advance_open_books(
    pack: &RuVatPackConfig,
    input: AdvanceOpenBookInput,
) -> Result<AdvanceOpenBookPlan, ProblemDetails> {
    pack.require_kvo(&input.kvo_code)?;
    let net = sub_money(input.gross, input.vat)?;
    let (inv_id, sales_id) = (TaxId::generate(), TaxId::generate());
    let invoice = issued_invoice(
        inv_id.clone(),
        input.org_id.clone(),
        input.tax_event_id,
        input.invoice_kind,
        input.number,
        input.invoice_date,
        input.orig_vat_invoice_id,
        input.buyer_party_id.clone(),
        input.ip_ogrnip,
        input.ip_ogrnip_date,
        "[]".to_owned(),
        (net, input.vat, input.gross),
        input.now_ms,
    );
    let sales_row = build_sales_row(
        sales_id.clone(),
        input.org_id.clone(),
        vat_period_for_date(input.invoice_date),
        input.kvo_code,
        Some(inv_id.clone()),
        None,
        Some(input.buyer_party_id.clone()),
        (input.gross, net, input.vat),
        &input.vat_rate_code,
        input.source_entry_id,
        input.allocation_key,
        input.now_ms,
    )?;
    let rate_row = sales_rate(
        input.org_id.clone(),
        sales_id,
        input.vat_rate_code,
        net,
        input.vat,
        input.now_ms,
    );
    let ledger_row = RuVatAdvanceLedgerRow {
        id: TaxId::generate(),
        org_id: input.org_id,
        ledger_kind: RuVatAdvanceLedgerKind::Received76Av,
        vat_invoice_id: inv_id,
        open_item_id: None,
        party_id: input.buyer_party_id,
        orig_vat: input.vat,
        open_vat: input.vat,
        updated_at_ms: input.now_ms,
    };
    Ok(AdvanceOpenBookPlan {
        invoice,
        sales_row,
        rate_row,
        ledger_row,
    })
}

/// Plans shipment `SHIPMENT_UPD1`, sales-book `col_11a`, and purchase-book `col_7a` records.
pub fn plan_advance_clear_books(
    pack: &RuVatPackConfig,
    input: AdvanceClearBookInput,
) -> Result<AdvanceClearBookPlan, ProblemDetails> {
    pack.require_kvo(&input.sales_kvo)?;
    pack.require_kvo(&input.advance_deduction_kvo)?;
    let (line_5b_jcs, col_11a) = build_line_5b_and_col_11a(&input.cleared_advance_refs)?;
    let col_7a = build_col_7a_shipment_ref(&input.shipment_sf_no, input.shipment_sf_date);
    let net = sub_money(input.shipment_gross, input.shipment_vat)?;
    let (ship_inv_id, sales_id) = (TaxId::generate(), TaxId::generate());
    let period = vat_period_for_date(input.shipment_sf_date);
    let shipment_invoice = issued_invoice(
        ship_inv_id.clone(),
        input.org_id.clone(),
        input.tax_event_id,
        RuVatInvoiceKind::ShipmentUpd1,
        input.shipment_sf_no,
        input.shipment_sf_date,
        None,
        input.buyer_party_id.clone(),
        input.ip_ogrnip,
        input.ip_ogrnip_date,
        line_5b_jcs,
        (net, input.shipment_vat, input.shipment_gross),
        input.now_ms,
    );
    let sales_row = build_sales_row(
        sales_id.clone(),
        input.org_id.clone(),
        period.clone(),
        input.sales_kvo,
        Some(ship_inv_id),
        col_11a,
        Some(input.buyer_party_id.clone()),
        (input.shipment_gross, net, input.shipment_vat),
        &input.shipment_vat_rate_code,
        input.source_entry_id.clone(),
        input.allocation_key.clone(),
        input.now_ms,
    )?;
    let sales_rate_row = sales_rate(
        input.org_id.clone(),
        sales_id,
        input.shipment_vat_rate_code,
        net,
        input.shipment_vat,
        input.now_ms,
    );
    let advance_deduction_purchase_row = RuVatPurchaseBookRow {
        id: TaxId::generate(),
        org_id: input.org_id,
        vat_period: period,
        sheet_kind: RuVatSheetKind::Main,
        supplement_no: 0,
        kvo_code: input.advance_deduction_kvo,
        vat_invoice_id: input.primary_advance_invoice_id,
        col_7a_shipment_sf_ref: Some(col_7a),
        seller_party_id: input.buyer_party_id,
        accepted_on_date: input.shipment_sf_date,
        purchase_gross: input.shipment_gross,
        deductible_vat: input.advance_deducted_vat,
        rnpt_trace_jcs: "[]".to_owned(),
        source_entry_id: input.source_entry_id,
        allocation_key: input.allocation_key,
        corrects_row_id: None,
        created_at_ms: input.now_ms,
    };
    Ok(AdvanceClearBookPlan {
        shipment_invoice,
        sales_row,
        sales_rate_row,
        advance_deduction_purchase_row,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Shared issued invoice constructor"
)]
fn issued_invoice(
    id: TaxId,
    org_id: OrgId,
    tax_event_id: TaxId,
    invoice_kind: RuVatInvoiceKind,
    number: String,
    invoice_date: BusinessDate,
    orig_vat_invoice_id: Option<TaxId>,
    counterparty_id: PartyId,
    ip_ogrnip: Option<String>,
    ip_ogrnip_date: Option<BusinessDate>,
    line_5b_advance_sf_jcs: String,
    amounts: (Money, Money, Money),
    created_at_ms: i64,
) -> RuVatInvoice {
    RuVatInvoice {
        id,
        org_id,
        tax_event_id,
        direction: RuVatInvoiceDirection::Issued,
        invoice_kind,
        number,
        invoice_date,
        correction_no: 0,
        correction_date: None,
        orig_vat_invoice_id,
        tax_point_date_override: None,
        counterparty_id,
        ip_ogrnip,
        ip_ogrnip_date,
        line_5_payment_docs_jcs: "[]".to_owned(),
        line_5a_shipping_docs_jcs: "[]".to_owned(),
        line_5b_advance_sf_jcs,
        net: amounts.0,
        vat: amounts.1,
        gross: amounts.2,
        no_partial_split: false,
        created_at_ms,
    }
}

fn sales_rate(
    org_id: OrgId,
    book_row_id: TaxId,
    vat_rate_code: String,
    base: Money,
    vat: Money,
    created_at_ms: i64,
) -> RuVatBookLineRate {
    RuVatBookLineRate {
        id: TaxId::generate(),
        org_id,
        book_kind: "SALES".to_owned(),
        book_row_id,
        vat_rate_code,
        base,
        vat,
        created_at_ms,
    }
}

fn sub_money(gross: Money, vat: Money) -> Result<Money, ProblemDetails> {
    gross.checked_sub(vat).map_err(|e| {
        ProblemDetails::from_code("aifina.tax.invalid_amount", e.to_string()).with_status(422)
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal constructor populating RuVatSalesBookRow and rate bucket"
)]
fn build_sales_row(
    id: TaxId,
    org_id: OrgId,
    vat_period: String,
    kvo_code: String,
    vat_invoice_id: Option<TaxId>,
    col_11a_advance_sf_line5b: Option<String>,
    buyer_party_id: Option<PartyId>,
    amounts: (Money, Money, Money),
    rate_code: &str,
    source_entry_id: JournalEntryId,
    allocation_key: String,
    created_at_ms: i64,
) -> Result<RuVatSalesBookRow, ProblemDetails> {
    let (sales_gross, base, vat) = amounts;
    let z = Money::zero(sales_gross.currency);
    let mut row = RuVatSalesBookRow {
        id,
        org_id,
        vat_period,
        sheet_kind: RuVatSheetKind::Main,
        supplement_no: 0,
        kvo_code,
        vat_invoice_id,
        col_11a_advance_sf_line5b,
        buyer_party_id,
        sales_gross,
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
        created_at_ms,
    };
    match rate_code.split('/').next().unwrap_or(rate_code) {
        "22" => (row.base_22, row.vat_22) = (base, vat),
        "10" => (row.base_10, row.vat_10) = (base, vat),
        "7" => (row.base_7, row.vat_7) = (base, vat),
        "5" => (row.base_5, row.vat_5) = (base, vat),
        "0" | "WITHOUT_VAT" => row.base_0 = base,
        "20" => (row.col_14a_pre2026_base, row.col_17a_pre2026_vat20) = (base, vat),
        other => {
            return Err(ProblemDetails::from_code(
                "aifina.tax.invalid_vat_rate_code",
                format!("unsupported vat_rate_code `{other}`"),
            )
            .with_status(422));
        }
    }
    Ok(row)
}
