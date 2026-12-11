//! Transfer the signed cut amount through the existing VAT purchase-book writer.
use super::*;
use crate::engines::vat::vat_books_1137_service::vat_period_for_date;
use aifina_core::{BusinessDate, Money};

/// The lot coordinator and purchase-book writer share the same admitted transaction.
pub trait UsnStore: TaxStorePort {
    /// Apply a canonical, server-derived claim using the country VAT repository.
    fn purchase_claim(
        &mut self,
        ctx: &TenantCtx,
        raw: &str,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<()>> + Send;
}
#[derive(Deserialize)]
pub(super) struct Cut {
    pub category: String,
    pub root_cost_lot_id: aifina_core::PrefixedUlid,
    pub operation_date: BusinessDate,
    pub purchase_book_vat: Money,
    pub recognized_vat: Money,
}
pub(super) async fn claim(
    db: &mut impl UsnStore,
    ctx: &TenantCtx,
    lot: &str,
    unit: &TaxId,
    cut: &Cut,
    now: i64,
) -> Result<()> {
    if cut.purchase_book_vat.minor == 0 {
        return Ok(());
    }
    let invoice=one(db,"SELECT DISTINCT i.id,d.economic_date,CAST(d.ext AS TEXT) AS attrs FROM ru_usn_lot_event l JOIN doc_line line ON line.org_id=l.org_id AND line.id=l.source_line_id JOIN doc_header d ON d.org_id=l.org_id AND d.id=line.document_id JOIN tax_event t ON t.org_id=l.org_id AND t.source_doc_id=d.id AND t.filing_unit_id=l.filing_unit_id JOIN ru_vat_invoice i ON i.org_id=l.org_id AND i.tax_event_id=t.id WHERE l.org_id=$1 AND l.lot_lattice_id=$2 AND l.event_kind='RECEIPT' AND t.tenant_id=$3 AND l.filing_unit_id=$4 AND i.direction='RECEIVED' AND i.currency_code=$5",vec![ctx.org_id.as_str().into(),lot.into(),ctx.tenant_id.as_str().into(),unit.as_str().into(),cut.purchase_book_vat.currency.as_str().into()]).await?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct InvoiceDates {
        title_transfer_date: BusinessDate,
        sf_received_at_ms: i64,
        org_tz_offset_minutes: i32,
        kvo_code: String,
    }
    let facts: InvoiceDates = parse(field(&invoice, "attrs")?)?;
    let key = format!("usn-cut-{lot}-{}", cut.operation_date);
    let payload = json!({"filingUnitId":unit,"vatInvoiceId":field(&invoice,"id")?,"originKind":"STANDARD_PURCHASE",
        "titleTransferDate":facts.title_transfer_date,"physicalReceiptDate":field(&invoice,"economic_date")?,
        "sfReceivedAtMs":facts.sf_received_at_ms,"orgTzOffsetMinutes":facts.org_tz_offset_minutes,"kvoCode":facts.kvo_code,
        "targetVatPeriod":vat_period_for_date(cut.operation_date),"targetSheetKind":"main","claimDate":cut.operation_date,
        "claimVat":cut.purchase_book_vat,"allocationKey":key});
    db.purchase_claim(
        ctx,
        &canonicalize_jcs_string(&payload).map_err(invalid)?,
        &key,
        now,
    )
    .await
}
