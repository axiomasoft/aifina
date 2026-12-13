//! Single-source Dual-DB `RuVatDispatchPort`, `SemanticQuery`, and Stage 6V SQL queries over [`VatSqlDriver`].

#![forbid(unsafe_code)]

use aifina_core::{
    CurrencyCode, DocumentId, JournalEntryId, Money, PartyId, ProblemDetails, TaxId,
};

use crate::engines::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatInvoice, RuVatPackConfig,
};
use crate::engines::vat::codec::{
    adv_kind_str, err_pd, map_db_error as db_err, validate_advance_clear,
};
use crate::engines::vat::dispatch_dto::{CommittedTaxSource, RuVatDispatchPort, VatGlPosting};
use crate::engines::vat::pack_storage::load_optional_ru_pack;
use crate::engines::vat::row_codec::{adv_from_row, cap_from_row, invoice_from_row};
use crate::engines::vat::sql_repo::{Args, SqlRuVatRepo, VatSqlDriver};

impl<D: VatSqlDriver> RuVatDispatchPort for SqlRuVatRepo<D> {
    async fn bind_fee_batches(
        &mut self,
        invoice: &RuVatInvoice,
        source: &CommittedTaxSource,
        batches: &[aifina_core::PaymentId],
    ) -> Result<(), ProblemDetails> {
        let invalid = || {
            err_pd(
                422,
                "aifina.bank.invalid_acquiring_fee",
                "missing, consumed or incompatible bank invoice",
            )
        };
        let org = invoice.org_id.as_str();
        let mut gross = Money::zero(invoice.gross.currency);
        let mut tax = Money::zero(invoice.vat.currency);
        let ids = batches.iter().collect::<std::collections::BTreeSet<_>>();
        if ids.is_empty() || ids.len() != batches.len() || &invoice.org_id != self.0.org_id() {
            return Err(invalid());
        }
        for id in &ids {
            let row=self.fetch_opt("SELECT b.fee_gross_minor,b.fee_vat_minor FROM bnk_acquiring_batch b
                JOIN tax_filing_unit u ON u.org_id=b.org_id AND u.id=$3
                JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id AND r.deduction_mode IN ('FULL_CREDIT','PROPORTIONAL_CREDIT')
                JOIN doc_header h ON h.org_id=b.org_id AND h.id=$4 AND h.status='POSTED' AND h.party_id=$5 AND h.currency=$6
                WHERE b.org_id=$1 AND b.id=$2 AND b.status='RECONCILED' AND b.currency_code=$6 AND b.fee_upd_invoice_id IS NULL
                AND b.fee_vat_minor>0 AND b.fee_gross_minor=(SELECT SUM(s.fee_gross_minor) FROM bnk_acquiring_slip s
                    JOIN doc_header d ON d.org_id=s.org_id AND d.id=s.fee_document_id AND d.status='POSTED' AND d.party_id=$5
                    WHERE s.org_id=b.org_id AND s.batch_id=b.id AND s.filing_unit_id=$3 AND d.currency=$6 AND substr(d.economic_date,1,7)=$7)
                AND NOT EXISTS(SELECT 1 FROM bnk_acquiring_batch used WHERE used.org_id=b.org_id AND used.fee_upd_invoice_id=$8)",
                Args::default().ts(&[org,id.as_str(),source.filing_unit_id.as_str(),source.source_doc_id.as_str(),invoice.counterparty_id.as_str(),invoice.gross.currency.as_str(),&invoice.invoice_date.to_string()[..7],invoice.id.as_str()]).0).await?.ok_or_else(invalid)?;
            for (sum, key) in [(&mut gross, "fee_gross_minor"), (&mut tax, "fee_vat_minor")] {
                *sum = sum
                    .checked_add(Money::new(row.i(key)?, sum.currency).map_err(db_err)?)
                    .map_err(db_err)?;
            }
        }
        if gross != invoice.gross || tax != invoice.vat {
            return Err(invalid());
        }
        for id in ids {
            if self.0.exec("UPDATE bnk_acquiring_batch SET fee_upd_invoice_id=$3 WHERE org_id=$1 AND id=$2 AND fee_upd_invoice_id IS NULL",
                Args::default().ts(&[org,id.as_str(),invoice.id.as_str()]).0).await?!=1 {return Err(invalid());}
        }
        Ok(())
    }

    async fn require_purchase_original(
        &mut self,
        doc: &DocumentId,
        seller: &PartyId,
        number: &str,
        accepted: aifina_core::BusinessDate,
    ) -> Result<(), ProblemDetails> {
        // Only incoming signature validation promotes an artifact to MCHD_VERIFIED.
        // Receiving the operator message alone already marks the deal EDO.
        let blocked = self
            .fetch_opt(
                "SELECT i.id FROM doc_primary_dedup_idx i
          WHERE i.org_id=$1 AND i.id=$2 AND NOT EXISTS (
            SELECT 1 FROM doc_edo_envelope e JOIN doc_edo_artifact a USING(org_id,id)
            JOIN doc_primary_header h ON h.org_id=e.org_id AND h.id=e.document_id
            WHERE e.org_id=i.org_id AND e.document_id=i.id AND i.original_source='EDO'
            AND i.supplier_party_id=$3 AND i.document_number=$4 AND h.accepted_on=$5
            AND a.edo_state='MCHD_VERIFIED' AND a.custody_refs_jcs<>'[]')",
                Args::default()
                    .ts(&[
                        self.0.org_id().as_str(),
                        doc.as_str(),
                        seller.as_str(),
                        number,
                        &accepted.to_string(),
                    ])
                    .0,
            )
            .await?;
        if blocked.is_some() {
            return Err(err_pd(
                409,
                "aifina.ocr.original_required",
                "verified original and matching acceptance required",
            ));
        }
        Ok(())
    }

    async fn shipment_traces(
        &mut self,
        doc: &DocumentId,
    ) -> Result<Vec<(String, Money)>, ProblemDetails> {
        let sql = "SELECT l.id,t.code,l.net_minor,h.currency_code FROM doc_primary_line l
            JOIN doc_primary_header h ON h.org_id=l.org_id AND h.id=l.document_id
            JOIN doc_line_marking_trace t ON t.org_id=l.org_id AND t.line_id=l.id
            WHERE l.org_id=$1 AND l.document_id=$2 ORDER BY l.line_no,t.trace_no";
        let args = Args::default()
            .ts(&[self.0.org_id().as_str(), doc.as_str()])
            .0;
        let mut traces = Vec::new();
        let mut last = None;
        for r in self.0.fetch_all(sql, args).await? {
            let code = r.s("code")?;
            if crate::engines::upd_503_ukd_502::is_rnpt(&code) {
                let id = r.s("id")?;
                if last.as_ref() == Some(&id) {
                    return Err(err_pd(
                        422,
                        "aifina.tax.invalid_input",
                        "multiple RNPT require line allocations",
                    ));
                }
                last = Some(id);
                traces.push((
                    code,
                    super::codec::mk_money(r.i("net_minor")?, r.text("currency_code")?)?,
                ));
            }
        }
        Ok(traces)
    }
    async fn asset_purchase_class(
        &mut self,
        doc: &DocumentId,
    ) -> Result<Option<String>, ProblemDetails> {
        self.fetch_opt("SELECT a.asset_class FROM cip_cost_item_08 c JOIN (SELECT org_id,id,document_id FROM doc_line UNION ALL SELECT org_id,id,document_id FROM doc_primary_line) l ON l.org_id=c.org_id AND l.id=c.id JOIN fa_asset a ON a.org_id=c.org_id AND a.id=c.asset_id WHERE c.org_id=$1 AND l.document_id=$2 AND c.no_partial_split ORDER BY c.id LIMIT 1",Args::default().ts(&[self.0.org_id().as_str(),doc.as_str()]).0).await?.map(|r|r.s("asset_class")).transpose()
    }
    async fn load_active_ru_pack(&mut self) -> Result<RuVatPackConfig, ProblemDetails> {
        load_optional_ru_pack(&mut self.0).await?.ok_or_else(|| {
            err_pd(
                422,
                "aifina.tax.pack_not_installed",
                "RU VAT pack not installed",
            )
        })
    }

    async fn commit_tax_event(
        &mut self,
        fu: &TaxId,
        doc: &DocumentId,
        period: Option<&str>,
        idem: &str,
        now_ms: i64,
    ) -> Result<CommittedTaxSource, ProblemDetails> {
        let ev_id = self
            .0
            .commit_tax_event_id(fu, doc, period, idem, now_ms)
            .await?;
        let row = self
            .fetch_opt(
                "SELECT id AS tax_event_id, source_doc_id, filing_unit_id, economic_date, reporting_period, context_snapshot_jcs \
                 FROM tax_event WHERE org_id=$1 AND id=$2 AND event_status='COMMITTED'",
                Args::default().ts(&[self.0.org_id().as_str(), ev_id.as_str()]).0,
            )
            .await?
            .ok_or_else(|| db_err("committed tax_event row missing"))?;
        CommittedTaxSource::from_event(&row)
    }

    async fn post_vat_gl_entry(
        &mut self,
        post: &VatGlPosting,
        now_ms: i64,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let row = self
            .fetch_opt(
                "SELECT functional_currency FROM core_organization WHERE id=$1",
                Args::default().t(self.0.org_id().as_str()).0,
            )
            .await?
            .ok_or_else(|| db_err("organization missing"))?;
        let currency = CurrencyCode::parse(row.text("functional_currency")?).map_err(db_err)?;
        if post
            .legs
            .iter()
            .any(|leg| leg.base_amount.currency != currency)
        {
            return Err(err_pd(
                422,
                "aifina.tax.currency_mismatch",
                "VAT valuation differs from functional currency",
            ));
        }
        self.0.seal_vat_gl(post, currency, now_ms).await
    }

    async fn load_invoice_with_meta(
        &mut self,
        id: &TaxId,
    ) -> Result<Option<(RuVatInvoice, CommittedTaxSource)>, ProblemDetails> {
        let sql = "SELECT inv.*, ev.source_doc_id, ev.filing_unit_id, ev.economic_date, ev.reporting_period, ev.context_snapshot_jcs \
            FROM ru_vat_invoice inv JOIN tax_event ev ON ev.org_id=inv.org_id AND ev.id=inv.tax_event_id \
            WHERE inv.org_id=$1 AND inv.id=$2 AND ev.event_status='COMMITTED'";
        let args = Args::default()
            .ts(&[self.0.org_id().as_str(), id.as_str()])
            .0;
        self.fetch_opt(sql, args)
            .await?
            .map(|row| {
                Ok((
                    invoice_from_row(&row)?,
                    CommittedTaxSource::from_event(&row)?,
                ))
            })
            .transpose()
    }

    async fn init_deduction_cap(&mut self, c: &RuVatDeductionCap) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_deduction_cap \
            (id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,no_partial_split,updated_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)";
        let args = Args::default()
            .ts(&[
                c.id.as_str(),
                c.org_id.as_str(),
                c.vat_invoice_id.as_str(),
                c.orig_vat.currency.as_str(),
            ])
            .is(&[c.orig_vat.minor, c.cum_deducted.minor])
            .t(c.window_expires_on.to_string())
            .b(c.no_partial_split)
            .i(c.updated_at_ms)
            .0;
        self.0.exec(sql, args).await?;
        Ok(())
    }

    async fn sealed_deductions(
        &mut self,
        cap: &RuVatDeductionCap,
        source: &CommittedTaxSource,
    ) -> Result<Money, ProblemDetails> {
        self.prior_purchase_reporting(cap, source).await
    }

    async fn load_deduction_cap(
        &mut self,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatDeductionCap>, ProblemDetails> {
        let sql = "SELECT id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,no_partial_split,updated_at_ms \
                   FROM ru_vat_deduction_cap WHERE org_id=$1 AND vat_invoice_id=$2 FOR UPDATE";
        let org = self.0.org_id().clone();
        self.fetch_opt(sql, Args::default().ts(&[org.as_str(), inv_id.as_str()]).0)
            .await?
            .as_ref()
            .map(|r| cap_from_row(r, &org, inv_id))
            .transpose()
    }

    async fn load_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatAdvanceLedgerRow>, ProblemDetails> {
        let sql = "SELECT id,ledger_kind,open_item_id,party_id,currency_code,orig_vat_minor,open_vat_minor,updated_at_ms \
                   FROM ru_vat_advance_ledger WHERE org_id=$1 AND ledger_kind=$2 AND vat_invoice_id=$3 FOR UPDATE";
        let org = self.0.org_id().clone();
        let args = Args::default()
            .ts(&[org.as_str(), adv_kind_str(kind), inv_id.as_str()])
            .0;
        self.fetch_opt(sql, args)
            .await?
            .as_ref()
            .map(|r| adv_from_row(r, &org, inv_id))
            .transpose()
    }

    async fn clear_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
        expected_party: &PartyId,
        clear_vat: Money,
        now_ms: i64,
    ) -> Result<RuVatAdvanceLedgerRow, ProblemDetails> {
        let Some(row) = self.load_advance_ledger(kind, inv_id).await? else {
            return Err(err_pd(
                404,
                "aifina.tax.advance_ledger_not_found",
                "ledger missing",
            ));
        };
        let next = validate_advance_clear(&row, expected_party, clear_vat)?;
        let sql = "UPDATE ru_vat_advance_ledger SET open_vat_minor=open_vat_minor-$4, updated_at_ms=$5 \
                   WHERE org_id=$1 AND ledger_kind=$2 AND vat_invoice_id=$3 AND party_id=$6 AND currency_code=$7 AND open_vat_minor>=$4";
        let args = Args::default()
            .ts(&[
                self.0.org_id().as_str(),
                adv_kind_str(kind),
                inv_id.as_str(),
            ])
            .is(&[clear_vat.minor, now_ms])
            .ts(&[expected_party.as_str(), clear_vat.currency.as_str()])
            .0;
        if self.0.exec(sql, args).await? != 1 {
            return Err(err_pd(422, "aifina.tax.advance_vat_overdraft", "overdraft"));
        }
        Ok(RuVatAdvanceLedgerRow {
            open_vat: Money::new(next, clear_vat.currency).map_err(db_err)?,
            updated_at_ms: now_ms,
            ..row
        })
    }
}
