//! Single-source Dual-DB SQL repository over [`VatSqlDriver`] (`RuVatRepository`).

#![forbid(unsafe_code)]

use aifina_core::{
    CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails,
    TaxId,
};
use aifina_ledger::domain::settlement::TaxPeriodLockState;

use crate::ports::{
    RuVatAdvanceLedgerRow, RuVatBookLineRate, RuVatDeductionCap, RuVatInvoice,
    RuVatPurchaseBookRow, RuVatRepository, RuVatSalesBookRow, RuVatSeparatePropRow,
};
use crate::vat::codec::{
    adv_kind_str, dir_str, err_pd, kind_str, map_db_error as db_err, sheet_str, validate_cap_claim,
};
use crate::vat::dispatch_dto::{RuVatDispatchPort, VatGlPosting};
use crate::vat::row_codec::{SqlParam, SqlRow, invoice_from_row};

#[derive(Default)]
pub(crate) struct Args(pub(crate) Vec<SqlParam>);

impl Args {
    pub(crate) fn ts(mut self, xs: &[&str]) -> Self {
        self.0
            .extend(xs.iter().map(|&s| SqlParam::Text(s.to_owned())));
        self
    }
    pub(crate) fn is(mut self, xs: &[i64]) -> Self {
        self.0.extend(xs.iter().map(|&v| SqlParam::Int(v)));
        self
    }
    pub(crate) fn t(mut self, s: impl Into<String>) -> Self {
        self.0.push(SqlParam::Text(s.into()));
        self
    }
    pub(crate) fn ot(mut self, s: Option<String>) -> Self {
        self.0.push(SqlParam::OptText(s));
        self
    }
    pub(crate) fn ots(mut self, s: Option<&str>) -> Self {
        self.0.push(SqlParam::OptText(s.map(ToOwned::to_owned)));
        self
    }
    pub(crate) fn i(mut self, v: i64) -> Self {
        self.0.push(SqlParam::Int(v));
        self
    }
    pub(crate) fn oi(mut self, v: Option<i64>) -> Self {
        self.0.push(SqlParam::OptInt(v));
        self
    }
    pub(crate) fn b(mut self, v: bool) -> Self {
        self.0.push(SqlParam::Bool(v));
        self
    }
}

/// Minimal Dual-DB SQL & ledger driver port implemented by PG 19 (`sqlx`) and SQLite3MC (`rusqlite`).
#[expect(async_fn_in_trait, reason = "Workspace transaction-bound driver port")]
pub trait VatSqlDriver {
    /// Active organization scope for all queries.
    fn org_id(&self) -> &OrgId;
    /// Serializes purchase-history reads with tax reversals in the same filing unit.
    async fn lock_tax_unit(&mut self, unit: &TaxId) -> Result<(), ProblemDetails>;
    /// Serializes VAT clearing with settlement changes for this canonical contract key.
    async fn lock_settlement_contract(&mut self, key: String) -> Result<(), ProblemDetails>;
    /// Executes a DML statement (`$1..$N` PG placeholders; SQLite translates `$` -> `?`).
    async fn exec(&mut self, sql: &'static str, args: Vec<SqlParam>)
    -> Result<u64, ProblemDetails>;
    /// Executes a `SELECT` returning owned named-column [`SqlRow`]s.
    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails>;
    /// Commits `tax_event` + `tax_ledger_entry` in the active transaction and returns `tax_event.id`.
    async fn commit_tax_event_id(
        &mut self,
        fu: &TaxId,
        doc: &DocumentId,
        period: Option<&str>,
        idem: &str,
        now_ms: i64,
    ) -> Result<TaxId, ProblemDetails>;
    /// Resolves RSBU/MGMT CoA accounts and commits a sealed [`PostingGroup`] in the active transaction.
    async fn seal_vat_gl(
        &mut self,
        post: &VatGlPosting,
        func_ccy: CurrencyCode,
        now_ms: i64,
    ) -> Result<JournalEntryId, ProblemDetails>;
}

/// Driver-agnostic RU VAT repository implementing [`RuVatRepository`] and [`RuVatDispatchPort`].
pub struct SqlRuVatRepo<D>(pub D);

impl<D: VatSqlDriver> SqlRuVatRepo<D> {
    pub(crate) async fn fetch_opt(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Option<SqlRow>, ProblemDetails> {
        Ok(self.0.fetch_all(sql, args).await?.into_iter().next())
    }
}

impl<D: VatSqlDriver> RuVatRepository for SqlRuVatRepo<D> {
    async fn insert_invoice(&mut self, r: &RuVatInvoice) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_invoice \
            (id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
             correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,ip_ogrnip,\
             ip_ogrnip_date,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,line_5b_advance_sf_jcs,\
             currency_code,net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23)";
        let d = r.invoice_date.to_string();
        let args = Args::default()
            .ts(&[
                r.id.as_str(),
                r.org_id.as_str(),
                r.tax_event_id.as_str(),
                dir_str(r.direction),
                kind_str(r.invoice_kind),
                &r.number,
                &d,
            ])
            .i(i64::from(r.correction_no))
            .ot(r.correction_date.map(|x| x.to_string()))
            .ots(r.orig_vat_invoice_id.as_ref().map(TaxId::as_str))
            .ot(r.tax_point_date_override.map(|x| x.to_string()))
            .t(r.counterparty_id.as_str())
            .ot(r.ip_ogrnip.clone())
            .ot(r.ip_ogrnip_date.map(|x| x.to_string()))
            .ts(&[
                &r.line_5_payment_docs_jcs,
                &r.line_5a_shipping_docs_jcs,
                &r.line_5b_advance_sf_jcs,
                r.gross.currency.as_str(),
            ])
            .is(&[r.net.minor, r.vat.minor, r.gross.minor])
            .b(r.no_partial_split)
            .i(r.created_at_ms)
            .0;
        self.0.exec(sql, args).await?;
        Ok(())
    }

    async fn load_invoice(&mut self, id: &TaxId) -> Result<Option<RuVatInvoice>, ProblemDetails> {
        let sql = "SELECT id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
            correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,ip_ogrnip,\
            ip_ogrnip_date,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,line_5b_advance_sf_jcs,\
            currency_code,net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms \
            FROM ru_vat_invoice WHERE org_id=$1 AND id=$2";
        let args = Args::default()
            .ts(&[self.0.org_id().as_str(), id.as_str()])
            .0;
        self.fetch_opt(sql, args)
            .await?
            .as_ref()
            .map(invoice_from_row)
            .transpose()
    }

    async fn insert_purchase_book_row(
        &mut self,
        r: &RuVatPurchaseBookRow,
    ) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_purchase_book \
            (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
             col_7a_shipment_sf_ref,seller_party_id,accepted_on_date,currency_code,purchase_gross_minor,\
             deductible_vat_minor,rnpt_trace_jcs,source_entry_id,allocation_key,corrects_row_id,created_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)";
        let d = r.accepted_on_date.to_string();
        let args = Args::default()
            .ts(&[
                r.id.as_str(),
                r.org_id.as_str(),
                r.filing_unit_id.as_str(),
                &r.vat_period,
                sheet_str(r.sheet_kind),
            ])
            .i(i64::from(r.supplement_no))
            .ts(&[&r.kvo_code, r.vat_invoice_id.as_str()])
            .ot(r.col_7a_shipment_sf_ref.clone())
            .ts(&[
                r.seller_party_id.as_str(),
                &d,
                r.deductible_vat.currency.as_str(),
            ])
            .is(&[r.purchase_gross.minor, r.deductible_vat.minor])
            .ts(&[
                &r.rnpt_trace_jcs,
                r.source_entry_id.as_str(),
                &r.allocation_key,
            ])
            .ots(r.corrects_row_id.as_ref().map(TaxId::as_str))
            .i(r.created_at_ms)
            .0;
        self.0.exec(sql, args).await?;
        Ok(())
    }

    async fn insert_sales_book_row(&mut self, r: &RuVatSalesBookRow) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_sales_book \
            (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
             col_11a_advance_sf_line5b,buyer_party_id,currency_code,sales_gross_minor,base_22_minor,vat_22_minor,\
             base_10_minor,vat_10_minor,base_7_minor,vat_7_minor,base_5_minor,vat_5_minor,base_0_minor,\
             col_14a_pre2026_base_minor,col_17a_pre2026_vat20_minor,rnpt_trace_cost_minor,source_entry_id,\
             allocation_key,corrects_row_id,created_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,$28)";
        let args = Args::default()
            .ts(&[
                r.id.as_str(),
                r.org_id.as_str(),
                r.filing_unit_id.as_str(),
                &r.vat_period,
                sheet_str(r.sheet_kind),
            ])
            .i(i64::from(r.supplement_no))
            .t(&r.kvo_code)
            .ots(r.vat_invoice_id.as_ref().map(TaxId::as_str))
            .ot(r.col_11a_advance_sf_line5b.clone())
            .ots(r.buyer_party_id.as_ref().map(PartyId::as_str))
            .t(r.sales_gross.currency.as_str())
            .is(&[
                r.sales_gross.minor,
                r.base_22.minor,
                r.vat_22.minor,
                r.base_10.minor,
                r.vat_10.minor,
                r.base_7.minor,
                r.vat_7.minor,
                r.base_5.minor,
                r.vat_5.minor,
                r.base_0.minor,
                r.col_14a_pre2026_base.minor,
                r.col_17a_pre2026_vat20.minor,
                r.rnpt_trace_cost.minor,
            ])
            .ts(&[r.source_entry_id.as_str(), &r.allocation_key])
            .ots(r.corrects_row_id.as_ref().map(TaxId::as_str))
            .i(r.created_at_ms)
            .0;
        self.0.exec(sql, args).await?;
        Ok(())
    }

    async fn insert_book_line_rates(
        &mut self,
        rs: &[RuVatBookLineRate],
    ) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_book_line_rate \
            (id,org_id,book_kind,sales_book_id,purchase_book_id,vat_rate_code,currency_code,base_minor,vat_minor,created_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)";
        for r in rs {
            let (s, p) = if r.book_kind == "SALES" {
                (Some(r.book_row_id.as_str()), None)
            } else {
                (None, Some(r.book_row_id.as_str()))
            };
            let args = Args::default()
                .ts(&[r.id.as_str(), r.org_id.as_str(), &r.book_kind])
                .ots(s)
                .ots(p)
                .ts(&[&r.vat_rate_code, r.vat.currency.as_str()])
                .is(&[r.base.minor, r.vat.minor, r.created_at_ms])
                .0;
            self.0.exec(sql, args).await?;
        }
        Ok(())
    }

    async fn claim_deduction_cap(
        &mut self,
        inv_id: &TaxId,
        claim: i64,
        now_ms: i64,
    ) -> Result<RuVatDeductionCap, ProblemDetails> {
        let Some(cap) = self.load_deduction_cap(inv_id).await? else {
            return Err(err_pd(404, "aifina.tax.cap_not_found", "cap missing"));
        };
        let next = validate_cap_claim(&cap, claim)?;
        let sql = "UPDATE ru_vat_deduction_cap SET cum_deducted_minor=cum_deducted_minor+$3, updated_at_ms=$4 \
                   WHERE org_id=$1 AND vat_invoice_id=$2 AND cum_deducted_minor+$3 <= orig_vat_minor";
        let args = Args::default()
            .ts(&[self.0.org_id().as_str(), inv_id.as_str()])
            .is(&[claim, now_ms])
            .0;
        if self.0.exec(sql, args).await? != 1 {
            return Err(err_pd(
                422,
                "aifina.tax.vat_deduction_cap_exceeded",
                "cap exceeded",
            ));
        }
        Ok(RuVatDeductionCap {
            cum_deducted: Money::new(next, cap.orig_vat.currency).map_err(db_err)?,
            updated_at_ms: now_ms,
            ..cap
        })
    }

    async fn upsert_advance_ledger(
        &mut self,
        r: &RuVatAdvanceLedgerRow,
    ) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_advance_ledger \
            (id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,currency_code,orig_vat_minor,open_vat_minor,updated_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT (org_id,ledger_kind,vat_invoice_id) \
            DO UPDATE SET open_vat_minor=excluded.open_vat_minor,updated_at_ms=excluded.updated_at_ms";
        let args = Args::default()
            .ts(&[
                r.id.as_str(),
                r.org_id.as_str(),
                adv_kind_str(r.ledger_kind),
                r.vat_invoice_id.as_str(),
            ])
            .ots(r.open_item_id.as_ref().map(PrefixedUlid::as_str))
            .ts(&[r.party_id.as_str(), r.orig_vat.currency.as_str()])
            .is(&[r.orig_vat.minor, r.open_vat.minor, r.updated_at_ms])
            .0;
        self.0.exec(sql, args).await?;
        Ok(())
    }

    async fn insert_separate_prop(
        &mut self,
        r: &RuVatSeparatePropRow,
    ) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_separate_prop \
            (id,org_id,vat_period,stage_6v_snap_id,currency_code,exp_total_minor,exp_exempt_minor,\
             ratio_exempt_ppm,is_within_5pct_barrier,deductible_share_nano,pool_19_total_minor,\
             vat_deducted_minor,vat_to_cost_minor,adjustment_entry_id,created_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)";
        let args = Args::default()
            .ts(&[r.id.as_str(), r.org_id.as_str(), &r.vat_period])
            .ots(r.stage_6v_snap_id.as_ref().map(PrefixedUlid::as_str))
            .t(r.pool_19_total.currency.as_str())
            .is(&[r.exp_total.minor, r.exp_exempt.minor, r.ratio_exempt_ppm])
            .b(r.is_within_5pct_barrier)
            .is(&[
                r.deductible_share_nano,
                r.pool_19_total.minor,
                r.vat_deducted.minor,
                r.vat_to_cost.minor,
            ])
            .ots(r.adjustment_entry_id.as_ref().map(JournalEntryId::as_str))
            .i(r.created_at_ms)
            .0;
        self.0.exec(sql, args).await?;
        Ok(())
    }

    async fn load_vat_period_lock(
        &mut self,
        fu: &TaxId,
        p: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails> {
        let sql = "SELECT lock_status FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND reporting_period=$3";
        let row = self
            .fetch_opt(
                sql,
                Args::default()
                    .ts(&[self.0.org_id().as_str(), fu.as_str(), p])
                    .0,
            )
            .await?;
        let locked = row
            .and_then(|r| r.os("lock_status").ok().flatten())
            .as_deref()
            == Some("FILED_LOCKED");
        Ok(if locked {
            TaxPeriodLockState::FiledLocked
        } else {
            TaxPeriodLockState::Open
        })
    }
}
