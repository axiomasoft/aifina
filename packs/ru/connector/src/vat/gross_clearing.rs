//! Immutable payment-document history for allocations which have no purchase-book deduction.
use super::{
    codec::{map_db_error as db_err, mk_money},
    dispatch_dto::CommittedTaxSource,
    rounded_advance::{mismatch, single},
    sql_repo::{Args, SqlRuVatRepo, VatSqlDriver},
};
use aifina_core::{
    DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails, TaxId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use super::rounded_advance::PaymentDocument;

/// Immutable link from the shipment to a consumed gross-only settlement leg.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrossAllocation {
    #[serde(flatten)]
    payment: PaymentDocument,
    pub(super) settlement_batch_id: PrefixedUlid,
    pub(super) settlement_leg_id: PrefixedUlid,
    advance_invoice_id: TaxId,
    gross: Money,
    functional_gross: Money,
}

/// Read authenticated settlement and shipment sources within the contract lock.
#[expect(async_fn_in_trait, reason = "Transaction-bound settlement port")]
pub trait GrossSettlementPort {
    /// Number of the posted supporting document.
    async fn document_number(&mut self, doc: &DocumentId) -> Result<String, ProblemDetails>;
    /// A batch with an originally zero-VAT advance must include every such leg and actual deduction.
    async fn verify_batch_credits(
        &mut self,
        batch: &PrefixedUlid,
        submitted: &BTreeSet<PrefixedUlid>,
    ) -> Result<(), ProblemDetails>;
    /// Resolve a single unused gross leg for this shipment and its registered advance.
    async fn gross_allocation(
        &mut self,
        batch: &PrefixedUlid,
        item: &PrefixedUlid,
        invoice: &TaxId,
        dimensions: (&PartyId, &PrefixedUlid),
        shipment: &CommittedTaxSource,
        now: i64,
    ) -> Result<GrossAllocation, ProblemDetails>;
    /// Pin the source journal for a shipment whose outgoing tax rounded to zero.
    async fn shipment_obligation(
        &mut self,
        shipment: &CommittedTaxSource,
        dimensions: (&PartyId, &PrefixedUlid),
        now: i64,
    ) -> Result<(JournalEntryId, String), ProblemDetails>;
}

impl<D: VatSqlDriver> GrossSettlementPort for SqlRuVatRepo<D> {
    async fn document_number(&mut self, doc: &DocumentId) -> Result<String, ProblemDetails> {
        single(
            &self
                .0
                .fetch_all(
                    "SELECT number FROM doc_header WHERE org_id=$1 AND id=$2 AND status='POSTED'",
                    Args::default()
                        .ts(&[self.0.org_id().as_str(), doc.as_str()])
                        .0,
                )
                .await?,
        )?
        .s("number")
    }

    async fn verify_batch_credits(
        &mut self,
        batch: &PrefixedUlid,
        submitted: &BTreeSet<PrefixedUlid>,
    ) -> Result<(), ProblemDetails> {
        let credits = self
            .0
            .fetch_all(
                "SELECT l.id, i.orig_vat_minor FROM fin_settlement_leg l
                 JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id
                 WHERE l.org_id=$1 AND l.batch_id=$2 AND l.leg_role='CREDIT_SETTLEMENT'
                   AND (i.orig_vat_minor=0 OR l.delta_vat_minor<0)",
                Args::default()
                    .ts(&[self.0.org_id().as_str(), batch.as_str()])
                    .0,
            )
            .await?;
        let mut has_original_zero = false;
        let mut required = BTreeSet::new();
        for row in credits {
            has_original_zero |= row.i("orig_vat_minor")? == 0;
            required.insert(row.text("id")?.parse().map_err(db_err)?);
        }
        if has_original_zero && &required != submitted {
            return Err(mismatch("incomplete shipment settlement"));
        }
        Ok(())
    }

    async fn gross_allocation(
        &mut self,
        batch: &PrefixedUlid,
        item: &PrefixedUlid,
        invoice: &TaxId,
        (party, contract): (&PartyId, &PrefixedUlid),
        shipment: &CommittedTaxSource,
        now: i64,
    ) -> Result<GrossAllocation, ProblemDetails> {
        let org = self.0.org_id().clone();
        let rows = self
            .0
            .fetch_all(
                include_str!("sql/gross_allocation.sql"),
                Args::default()
                    .ts(&[
                        org.as_str(),
                        batch.as_str(),
                        item.as_str(),
                        party.as_str(),
                        contract.as_str(),
                        shipment.source_doc_id.as_str(),
                    ])
                    .i(now)
                    .ts(&[invoice.as_str(), shipment.filing_unit_id.as_str()])
                    .0,
            )
            .await?;
        let r = single(&rows)?;
        let leg: PrefixedUlid = r.s("leg")?.parse().map_err(db_err)?;
        let gross = mk_money(r.i("gross")?, r.text("currency")?)?;
        let functional_gross = mk_money(r.i("base_gross")?, r.text("functional_currency")?)?;
        if functional_gross.currency != shipment.reporting_vat.currency
            || (gross.currency != shipment.gross.currency
                && functional_gross.currency != shipment.gross.currency)
        {
            return Err(mismatch("settled amount outside shipment valuations"));
        }
        let [payment]: [PaymentDocument; 1] =
            serde_json::from_str(r.text("payment_docs")?).map_err(db_err)?;
        if payment.document_id.as_str() != r.text("payment_doc")?
            || payment.number != r.text("number")?
            || payment.date.to_string() != r.text("economic_date")?
            || payment.source_fact_ref != r.text("source_ref")?
        {
            return Err(mismatch(
                "advance payment reference differs from sealed source",
            ));
        }
        let prior = self
            .0
            .fetch_all(
                "SELECT v.line_5_payment_docs_jcs AS docs FROM tax_event e
            JOIN ru_vat_invoice v ON v.org_id=e.org_id AND v.tax_event_id=e.id
            WHERE e.org_id=$1 AND e.source_doc_id=$2 AND v.invoice_kind='SHIPMENT_UPD1'",
                Args::default()
                    .ts(&[org.as_str(), shipment.source_doc_id.as_str()])
                    .0,
            )
            .await?;
        for row in prior {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Link {
                settlement_leg_id: Option<PrefixedUlid>,
            }
            let links: Vec<Link> = serde_json::from_str(row.text("docs")?).map_err(db_err)?;
            if links
                .iter()
                .any(|l| l.settlement_leg_id.as_ref() == Some(&leg))
            {
                return Err(mismatch("settlement leg already consumed"));
            }
        }
        Ok(GrossAllocation {
            payment,
            settlement_batch_id: batch.clone(),
            settlement_leg_id: leg,
            advance_invoice_id: invoice.clone(),
            gross,
            functional_gross,
        })
    }

    async fn shipment_obligation(
        &mut self,
        shipment: &CommittedTaxSource,
        (party, contract): (&PartyId, &PrefixedUlid),
        now: i64,
    ) -> Result<(JournalEntryId, String), ProblemDetails> {
        let rows = self
            .0
            .fetch_all(
                include_str!("sql/shipment_obligation.sql"),
                Args::default()
                    .ts(&[
                        self.0.org_id().as_str(),
                        shipment.source_doc_id.as_str(),
                        party.as_str(),
                        contract.as_str(),
                    ])
                    .i(shipment.gross.minor)
                    .ts(&[
                        shipment.gross.currency.as_str(),
                        shipment.reporting_vat.currency.as_str(),
                    ])
                    .is(&[now, shipment.reporting_basis.minor])
                    .0,
            )
            .await?;
        let r = single(&rows)?;
        Ok((
            JournalEntryId::parse(r.text("id")?).map_err(db_err)?,
            r.s("number")?,
        ))
    }
}
