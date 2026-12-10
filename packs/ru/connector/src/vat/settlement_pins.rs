//! Open-item provenance for advance VAT and single-use settlement deductions.

use aifina_core::{
    CurrencyCode, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid, ProblemDetails, TaxId,
};

use super::codec::{err_pd, map_db_error as db_err, mk_money};
use super::dispatch_dto::{CommittedTaxSource, PinnedSettlementClear};
use super::sql_repo::{Args, SqlRuVatRepo, VatSqlDriver};

fn mismatch(detail: &str) -> ProblemDetails {
    err_pd(422, "aifina.tax.settlement_allocation_mismatch", detail)
}

impl PinnedSettlementClear {
    pub(super) fn book_amounts(
        &self,
        currency: CurrencyCode,
    ) -> Result<(Money, Money), ProblemDetails> {
        if self.advance_vat.currency == currency {
            Ok((self.advance_vat, self.gross))
        } else if self.functional_vat.currency == currency {
            Ok((self.functional_vat, self.functional_gross))
        } else {
            Err(err_pd(
                422,
                "aifina.tax.currency_mismatch",
                "shipment currency absent from pinned allocation",
            ))
        }
    }
}

/// Evidence available to the registration transaction.
pub enum AdvanceEvidence<'a> {
    /// Existing VAT-debit pin, or a standalone positive advance.
    VatDebit(&'a str, Option<&'a PrefixedUlid>),
    /// Authenticated capture and cutoff supplied by the internal writer.
    #[non_exhaustive]
    Capture(
        &'a super::rounded_advance::RoundedAdvanceCapture<'a>,
        &'a aifina_core::TenantCtx,
        i64,
    ),
}

/// Proven source of the advance sales-book row.
pub enum AdvancePosition {
    /// Original or standalone sealed VAT entry.
    VatDebit(Option<PrefixedUlid>, JournalEntryId),
    /// Rounded-zero lot, sealed cash entry and verified payment document.
    RoundedCash(
        PrefixedUlid,
        JournalEntryId,
        super::rounded_advance::PaymentDocument,
    ),
}

/// Provenance of an advance and its settlement legs inside the active posting transaction.
#[expect(async_fn_in_trait, reason = "Transaction-bound settlement port")]
pub trait VatSettlementPort {
    /// Locks the same settlement contract before touching the VAT event or advance balance.
    async fn lock_advance_contract(
        &mut self,
        party: &PartyId,
        contract: &PrefixedUlid,
    ) -> Result<(), ProblemDetails>;

    /// Finds the actual RSBU advance and its original sealed VAT entry for this source document.
    async fn advance_position(
        &mut self,
        src: &CommittedTaxSource,
        party: &PartyId,
        contract: &PrefixedUlid,
        evidence: AdvanceEvidence<'_>,
    ) -> Result<Option<AdvancePosition>, ProblemDetails>;

    /// Reads the exact cleared position, shipment obligation and sealed statutory VAT allocation.
    async fn pinned_settlement(
        &mut self,
        batch: &PrefixedUlid,
        item: &PrefixedUlid,
        party: &PartyId,
        contract: &PrefixedUlid,
        shipment: &DocumentId,
    ) -> Result<PinnedSettlementClear, ProblemDetails>;

    /// Claims the immutable settlement leg for a single purchase-book row.
    async fn record_settlement_deduction(
        &mut self,
        leg: &PrefixedUlid,
        purchase_row: &TaxId,
    ) -> Result<(), ProblemDetails>;
}

impl<D: VatSqlDriver> VatSettlementPort for SqlRuVatRepo<D> {
    async fn lock_advance_contract(
        &mut self,
        party: &PartyId,
        contract: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        let key = aifina_ledger::domain::settlement::ContractLockKey {
            org_id: self.0.org_id().clone(),
            party_id: party.clone(),
            contract_id: contract.clone(),
        };
        self.0
            .lock_settlement_contract(key.canonical_string())
            .await
    }

    async fn advance_position(
        &mut self,
        src: &CommittedTaxSource,
        party: &PartyId,
        contract: &PrefixedUlid,
        evidence: AdvanceEvidence<'_>,
    ) -> Result<Option<AdvancePosition>, ProblemDetails> {
        let (vat_subaccount, requested) = match evidence {
            AdvanceEvidence::Capture(cap, ctx, now) => {
                return self
                    .rounded_position(src, party, contract, cap, ctx, now)
                    .await
                    .map(Some);
            }
            AdvanceEvidence::VatDebit(account, item) => (account, item),
        };
        if src.vat.minor <= 0 || src.reporting_vat.minor < 0 {
            return Err(mismatch(
                "rounded-zero advance requires authenticated capture evidence",
            ));
        }
        let sql = "SELECT oi.id,oi.party_id,oi.contract_id,oi.currency,oi.orig_vat_minor,oi.orig_amount_minor, \
                   je.id AS vat_entry,je.functional_currency,jl.amount_minor,jl.base_amount_minor \
            FROM fin_open_item oi \
            LEFT JOIN fin_entry_seal seal ON seal.org_id=oi.org_id AND seal.entry_id=oi.vat_entry_id \
            LEFT JOIN fin_journal_entry je ON je.org_id=oi.org_id AND je.id=seal.entry_id AND je.book_code='RSBU' AND je.document_id=oi.source_document_id \
            LEFT JOIN fin_journal_line jl ON jl.org_id=oi.org_id AND jl.entry_id=je.id AND jl.side='debit' AND jl.currency=oi.currency \
                AND oi.vat_subaccount_code=$4 AND EXISTS(SELECT 1 FROM fin_account_version av \
                    WHERE av.org_id=jl.org_id AND av.id=jl.account_version_id AND av.code=oi.vat_subaccount_code) \
            WHERE oi.org_id=$1 AND oi.source_document_id=$2 AND oi.book_code='RSBU' AND oi.item_kind='AR_ADVANCE' \
              AND ($3::text IS NULL OR oi.id=$3) LIMIT 2";
        let args = Args::default()
            .ts(&[self.0.org_id().as_str(), src.source_doc_id.as_str()])
            .ots(requested.map(PrefixedUlid::as_str))
            .t(vat_subaccount)
            .0;
        let rows = self.0.fetch_all(sql, args).await?;
        if rows.is_empty() && requested.is_none() {
            return Ok(None);
        }
        let [row] = rows.as_slice() else {
            return Err(mismatch(
                "advance document must identify exactly one settlement position",
            ));
        };
        if row.s("party_id")? != party.as_str()
            || row.s("contract_id")? != contract.as_str()
            || row.s("currency")? != src.vat.currency.as_str()
            || row.i("orig_amount_minor")? != src.gross.minor
            || row.i("orig_vat_minor")? != src.vat.minor
            || row.os("functional_currency")?.as_deref()
                != Some(src.reporting_vat.currency.as_str())
            || row.oi("amount_minor")? != Some(src.vat.minor)
            || row.oi("base_amount_minor")? != Some(src.reporting_vat.minor)
        {
            return Err(mismatch(
                "settlement advance and its sealed VAT must match the committed tax event",
            ));
        }
        Ok(Some(AdvancePosition::VatDebit(
            Some(row.s("id")?.parse().map_err(db_err)?),
            JournalEntryId::parse(&row.s("vat_entry")?).map_err(db_err)?,
        )))
    }

    async fn pinned_settlement(
        &mut self,
        batch: &PrefixedUlid,
        item: &PrefixedUlid,
        party: &PartyId,
        contract: &PrefixedUlid,
        shipment: &DocumentId,
    ) -> Result<PinnedSettlementClear, ProblemDetails> {
        let sql = "SELECT l.id, je.id AS vat_entry, oi.currency, je.functional_currency, \
                   -l.delta_vat_minor AS vat, -l.delta_amount_minor AS gross, \
                   -l.delta_bu_base_minor AS base_gross, jl.base_amount_minor AS base_vat \
            FROM fin_settlement_batch b JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id \
            JOIN fin_open_item oi ON oi.org_id=l.org_id AND oi.id=l.open_item_id \
            JOIN fin_entry_seal seal ON seal.org_id=b.org_id AND seal.entry_id=b.vat_deduction_entry_id \
            JOIN fin_journal_entry je ON je.org_id=b.org_id AND je.id=seal.entry_id AND je.book_code='RSBU' \
            JOIN fin_journal_line jl ON jl.org_id=je.org_id AND jl.entry_id=je.id AND jl.side='credit' \
            JOIN fin_account_version av ON av.org_id=jl.org_id AND av.id=jl.account_version_id AND av.code=oi.vat_subaccount_code \
            WHERE b.org_id=$1 AND b.id=$2 AND b.book_code='RSBU' AND b.batch_kind='CLEARING' \
              AND l.open_item_id=$3 AND l.leg_role='CREDIT_SETTLEMENT' AND l.delta_amount_minor<0 AND l.delta_vat_minor<0 AND oi.item_kind='AR_ADVANCE' \
              AND oi.party_id=$4 AND oi.contract_id=$5 AND jl.amount_minor=-l.delta_vat_minor AND jl.currency=oi.currency \
              AND (jl.open_item_id=l.open_item_id OR (jl.open_item_id IS NULL AND 1=(SELECT COUNT(*) FROM fin_settlement_leg a \
                   WHERE a.org_id=b.org_id AND a.batch_id=b.id AND a.delta_vat_minor<0))) \
              AND EXISTS(SELECT 1 FROM fin_settlement_leg s JOIN fin_open_item d ON d.org_id=s.org_id AND d.id=s.open_item_id \
                   WHERE s.org_id=b.org_id AND s.batch_id=b.id AND d.item_kind='AR_INVOICE' AND d.source_document_id=$6 \
                     AND d.party_id=oi.party_id AND d.contract_id=oi.contract_id AND s.leg_role='DEBIT_OBLIGATION' AND s.delta_amount_minor<0 \
                     AND NOT EXISTS(SELECT 1 FROM fin_settlement_leg x WHERE x.org_id=b.org_id AND x.batch_id=b.id \
                         AND x.leg_role=s.leg_role AND x.open_item_id<>s.open_item_id)) \
              AND NOT EXISTS(SELECT 1 FROM fin_settlement_batch rev WHERE rev.org_id=b.org_id AND rev.reversal_of_batch_id=b.id) \
              AND NOT EXISTS(SELECT 1 FROM ru_vat_advance_clear used WHERE used.org_id=l.org_id AND used.id=l.id) LIMIT 2";
        let args = Args::default()
            .ts(&[
                self.0.org_id().as_str(),
                batch.as_str(),
                item.as_str(),
                party.as_str(),
                contract.as_str(),
                shipment.as_str(),
            ])
            .0;
        let rows = self.0.fetch_all(sql, args).await?;
        let [r] = rows.as_slice() else {
            return Err(mismatch(
                "no single unused sealed VAT allocation matches the advance and shipment",
            ));
        };
        let (ccy, base_ccy) = (r.s("currency")?, r.s("functional_currency")?);
        Ok(PinnedSettlementClear {
            leg_id: r.s("id")?.parse().map_err(db_err)?,
            entry_id: JournalEntryId::parse(&r.s("vat_entry")?).map_err(db_err)?,
            gross: mk_money(r.i("gross")?, &ccy)?,
            functional_gross: mk_money(r.i("base_gross")?, &base_ccy)?,
            advance_vat: mk_money(r.i("vat")?, &ccy)?,
            functional_vat: mk_money(r.i("base_vat")?, &base_ccy)?,
        })
    }

    async fn record_settlement_deduction(
        &mut self,
        leg: &PrefixedUlid,
        purchase_row: &TaxId,
    ) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_advance_clear (org_id,id,purchase_book_id) VALUES ($1,$2,$3) ON CONFLICT(org_id,id) DO NOTHING";
        let args = Args::default()
            .ts(&[
                self.0.org_id().as_str(),
                leg.as_str(),
                purchase_row.as_str(),
            ])
            .0;
        if self.0.exec(sql, args).await? != 1 {
            return Err(mismatch("settlement leg already consumed"));
        }
        Ok(())
    }
}
