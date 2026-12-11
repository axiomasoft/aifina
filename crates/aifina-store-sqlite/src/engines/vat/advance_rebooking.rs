//! Carry an already booked shipment's deduction onto an exact, newly sealed rewind leg.

use super::codec::{err_pd, map_db_error as db_err};
use super::dispatch_dto::RuVatDispatchPort;
use super::settlement_pins::VatSettlementPort;
use super::sql_repo::{Args, SqlRuVatRepo, VatSqlDriver};
use crate::engines::ports::{RuVatAdvanceLedgerKind, RuVatBookLineRate, RuVatRepository};
use aifina_core::{CurrencyCode, DocumentId, PartyId, PrefixedUlid, ProblemDetails, TaxId};

fn mismatch(detail: &str) -> ProblemDetails {
    err_pd(409, "aifina.tax.settlement_allocation_mismatch", detail)
}

impl<D: VatSqlDriver> SqlRuVatRepo<D> {
    /// Rebooks only principal backed by a claim unwound in this transaction for the same obligation.
    pub async fn rebook_advance_deduction(
        &mut self,
        original: &PrefixedUlid,
        replacement: &PrefixedUlid,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let org = self.0.org_id().clone();
        let sql = "SELECT p.id AS prior_purchase,p.filing_unit_id,p.currency_code,n.open_item_id,oi.party_id,oi.contract_id, \
                d.source_document_id,al.vat_invoice_id \
            FROM fin_settlement_leg orig JOIN ru_vat_advance_clear c ON c.org_id=orig.org_id AND c.id=orig.id \
            JOIN ru_vat_purchase_book p ON p.org_id=c.org_id AND p.id=c.purchase_book_id \
            JOIN fin_settlement_leg debt ON debt.org_id=orig.org_id AND debt.batch_id=orig.batch_id AND debt.leg_role='DEBIT_OBLIGATION' \
            JOIN fin_settlement_leg next_debt ON next_debt.org_id=debt.org_id AND next_debt.open_item_id=debt.open_item_id \
                AND next_debt.batch_id=$3 AND next_debt.leg_role='DEBIT_OBLIGATION' \
            JOIN fin_open_item d ON d.org_id=debt.org_id AND d.id=debt.open_item_id AND d.item_kind='AR_INVOICE' \
            JOIN fin_settlement_leg n ON n.org_id=next_debt.org_id AND n.batch_id=next_debt.batch_id AND n.leg_role='CREDIT_SETTLEMENT' \
            JOIN fin_open_item oi ON oi.org_id=n.org_id AND oi.id=n.open_item_id AND oi.item_kind='AR_ADVANCE' \
            LEFT JOIN ru_vat_advance_ledger al ON al.org_id=oi.org_id AND al.open_item_id=oi.id AND al.ledger_kind='RECEIVED_76AV' \
            WHERE orig.org_id=$1 AND orig.batch_id=$2 AND EXISTS(SELECT 1 FROM ru_vat_purchase_book reversal \
                WHERE reversal.org_id=p.org_id AND reversal.corrects_row_id=p.id AND reversal.allocation_key=orig.id \
                      AND reversal.deductible_vat_minor=-p.deductible_vat_minor)";
        let rows = self
            .0
            .fetch_all(
                sql,
                Args::default()
                    .ts(&[org.as_str(), original.as_str(), replacement.as_str()])
                    .0,
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Err(mismatch(
                "replacement must identify one reversed purchase for the same shipment",
            ));
        };
        let invoice = row
            .os("vat_invoice_id")?
            .ok_or_else(|| mismatch("the replacement advance requires a registered VAT invoice"))?;
        let invoice = TaxId::parse(&invoice).map_err(db_err)?;
        let party = PartyId::parse(&row.s("party_id")?).map_err(db_err)?;
        let contract = row.s("contract_id")?.parse().map_err(db_err)?;
        let item = row.s("open_item_id")?.parse().map_err(db_err)?;
        let doc = DocumentId::parse(&row.s("source_document_id")?).map_err(db_err)?;
        let pin = self
            .pinned_settlement(replacement, &item, &party, &contract, &doc)
            .await?;
        let (vat, gross) =
            pin.book_amounts(CurrencyCode::parse(&row.s("currency_code")?).map_err(db_err)?)?;
        let (_, src) = self
            .load_invoice_with_meta(&invoice)
            .await?
            .ok_or_else(|| mismatch("replacement advance invoice missing"))?;
        if src.filing_unit_id.as_str() != row.s("filing_unit_id")? {
            return Err(mismatch(
                "replacement advance belongs to a different filing unit",
            ));
        }
        self.clear_advance_ledger(
            RuVatAdvanceLedgerKind::Received76Av,
            &invoice,
            &party,
            pin.advance_vat,
            now_ms,
        )
        .await?;
        let purchase = TaxId::generate();
        let sql = "INSERT INTO ru_vat_purchase_book \
            (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,col_7a_shipment_sf_ref, \
            seller_party_id,accepted_on_date,currency_code,purchase_gross_minor,deductible_vat_minor,rnpt_trace_jcs, \
            source_entry_id,allocation_key,corrects_row_id,created_at_ms) \
            SELECT $1,p.org_id,p.filing_unit_id,p.vat_period,j.vat_sheet_kind,0,p.kvo_code,$2,p.col_7a_shipment_sf_ref, \
                p.seller_party_id,p.accepted_on_date,p.currency_code,$3,$4,p.rnpt_trace_jcs,j.id,$5,p.id,$6 \
            FROM ru_vat_purchase_book p JOIN fin_journal_entry j ON j.org_id=p.org_id AND j.id=$7 \
                AND j.vat_period=p.vat_period AND j.vat_sheet_kind='main' AND j.book_code='RSBU' \
            JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id WHERE p.org_id=$8 AND p.id=$9";
        let args = Args::default()
            .ts(&[purchase.as_str(), invoice.as_str()])
            .is(&[gross.minor, vat.minor])
            .t(pin.leg_id.as_str())
            .i(now_ms)
            .ts(&[
                pin.entry_id.as_str(),
                org.as_str(),
                &row.s("prior_purchase")?,
            ])
            .0;
        if self.0.exec(sql, args).await? != 1 {
            return Err(mismatch(
                "the replacement VAT entry must be sealed in the original open declaration",
            ));
        }
        self.record_settlement_deduction(&pin.leg_id, &purchase)
            .await?;
        self.insert_book_line_rates(&[RuVatBookLineRate {
            id: TaxId::generate(),
            org_id: org,
            book_kind: "PURCHASE".into(),
            book_row_id: purchase,
            vat_rate_code: src.vat_rate_code,
            base: gross.checked_sub(vat).map_err(db_err)?,
            vat,
            created_at_ms: now_ms,
        }])
        .await
    }
}
