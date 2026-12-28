//! Reverse a booked settlement allocation from its immutable leg and sealed VAT storno.

use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails, TaxId};
use aifina_ledger::domain::settlement::{TaxPeriodLockState, VatSheetKind};

use super::codec::{err_pd, map_db_error};
use super::sql_repo::{Args, SqlRuVatRepo, VatSqlDriver};
use crate::engines::ports::RuVatRepository;

fn invalid(detail: &str) -> ProblemDetails {
    err_pd(409, "aifina.tax.settlement_allocation_mismatch", detail)
}

impl<D: VatSqlDriver> SqlRuVatRepo<D> {
    /// Routes a booked deduction's storno to the original quarter and its applicable sheet.
    pub async fn advance_reversal_sheet(
        &mut self,
        batch: &PrefixedUlid,
    ) -> Result<Option<(String, VatSheetKind)>, ProblemDetails> {
        let sql = "SELECT DISTINCT p.filing_unit_id,p.vat_period FROM fin_settlement_leg l \
            JOIN ru_vat_advance_clear c ON c.org_id=l.org_id AND c.id=l.id \
            JOIN ru_vat_purchase_book p ON p.org_id=c.org_id AND p.id=c.purchase_book_id \
            WHERE l.org_id=$1 AND l.batch_id=$2 \
            UNION SELECT p.filing_unit_id,p.vat_period FROM fin_settlement_batch b \
            JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id \
            JOIN ru_vat_sales_book p ON p.org_id=l.org_id AND p.source_entry_id=b.vat_deduction_entry_id \
                AND p.allocation_key=l.id AND p.corrects_row_id IS NOT NULL \
            WHERE b.org_id=$1 AND b.id=$2 AND b.allocation_mode='retro_reclass'";
        let org = self.0.org_id().clone();
        let rows = self
            .0
            .fetch_all(sql, Args::default().ts(&[org.as_str(), batch.as_str()]).0)
            .await?;
        let row = match rows.as_slice() {
            [] => return Ok(None),
            [row] => row,
            _ => {
                return Err(invalid(
                    "one VAT reversal cannot cover distinct declarations",
                ));
            }
        };
        let unit = TaxId::parse(&row.s("filing_unit_id")?).map_err(map_db_error)?;
        let period = row.s("vat_period")?;
        let filed =
            self.load_vat_period_lock(&unit, &period).await? == TaxPeriodLockState::FiledLocked;
        let financial_lock = self.fetch_opt(
            "SELECT lock_status FROM fin_tax_period_lock WHERE org_id=$1 AND tax_regime='VAT' AND period_id=$2",
            Args::default().ts(&[org.as_str(), &period]).0,
        ).await?.map(|row| row.s("lock_status")).transpose()?;
        let sheet = if filed || financial_lock.as_deref().is_some_and(|s| s != "OPEN") {
            VatSheetKind::AdditionalSheet
        } else {
            VatSheetKind::Main
        };
        Ok(Some((period, sheet)))
    }

    /// Restores original-currency balances and appends exact inverse book/rate rows in the settlement TX.
    pub async fn restore_settled_advance(
        &mut self,
        original: &PrefixedUlid,
        storno: &JournalEntryId,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let org = self.0.org_id().clone();
        let sql = "SELECT l.id AS leg,l.open_item_id,l.delta_vat_minor,oi.currency,p.id,p.vat_invoice_id \
            FROM fin_settlement_leg l JOIN ru_vat_advance_clear c ON c.org_id=l.org_id AND c.id=l.id \
            JOIN ru_vat_purchase_book p ON p.org_id=c.org_id AND p.id=c.purchase_book_id \
            JOIN fin_open_item oi ON oi.org_id=l.org_id AND oi.id=l.open_item_id \
            WHERE l.org_id=$1 AND l.batch_id=$2 ORDER BY l.id";
        let claims = self
            .0
            .fetch_all(
                sql,
                Args::default().ts(&[org.as_str(), original.as_str()]).0,
            )
            .await?;
        for claim in claims {
            let vat = claim.i("delta_vat_minor")?;
            if vat >= 0 {
                return Err(invalid(
                    "a booked advance deduction must reduce the settlement position",
                ));
            }
            let restore = "UPDATE ru_vat_advance_ledger SET open_vat_minor=open_vat_minor-$1,updated_at_ms=$2 \
                WHERE org_id=$3 AND ledger_kind='RECEIVED_76AV' AND vat_invoice_id=$4 AND open_item_id=$5 \
                AND currency_code=$6 AND open_vat_minor<=orig_vat_minor+$1";
            let args = Args::default()
                .is(&[vat, now_ms])
                .ts(&[
                    org.as_str(),
                    &claim.s("vat_invoice_id")?,
                    &claim.s("open_item_id")?,
                    &claim.s("currency")?,
                ])
                .0;
            if self.0.exec(restore, args).await? != 1 {
                return Err(invalid(
                    "the booked advance balance cannot absorb its original settlement leg",
                ));
            }
            let purchase = claim.s("id")?;
            let correction = TaxId::generate();
            let sql = "INSERT INTO ru_vat_purchase_book \
                (id,org_id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id, \
                 col_7a_shipment_sf_ref,seller_party_id,accepted_on_date,currency_code,purchase_gross_minor, \
                 deductible_vat_minor,rnpt_trace_jcs,source_entry_id,allocation_key,corrects_row_id,created_at_ms) \
                SELECT $1,p.org_id,p.filing_unit_id,p.vat_period,j.vat_sheet_kind, \
                   CASE WHEN j.vat_sheet_kind='main' THEN 0 ELSE 1 END,p.kvo_code,p.vat_invoice_id, \
                   p.col_7a_shipment_sf_ref,p.seller_party_id,j.occurred_on,p.currency_code,-p.purchase_gross_minor, \
                   -p.deductible_vat_minor,p.rnpt_trace_jcs,j.id,$2,p.id,$3 \
                FROM ru_vat_purchase_book p JOIN fin_journal_entry j ON j.org_id=p.org_id AND j.id=$4 \
                  AND j.reversal_of_id=p.source_entry_id AND j.vat_period=p.vat_period AND j.book_code='RSBU' \
                  AND j.storno_mode='red_negative' AND j.storno_scope='full' \
                JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id \
                WHERE p.org_id=$5 AND p.id=$6";
            let args = Args::default()
                .ts(&[correction.as_str(), &claim.s("leg")?])
                .i(now_ms)
                .ts(&[storno.as_str(), org.as_str(), &purchase])
                .0;
            if self.0.exec(sql, args).await? != 1 {
                return Err(invalid(
                    "advance correction requires the sealed reversal of the booked VAT entry",
                ));
            }
            self.reverse_purchase_rates(&purchase, &correction, now_ms)
                .await?;
        }
        Ok(())
    }

    async fn reverse_purchase_rates(
        &mut self,
        purchase: &str,
        correction: &TaxId,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let org = self.0.org_id().clone();
        let rows = self.0.fetch_all(
            "SELECT id FROM ru_vat_book_line_rate WHERE org_id=$1 AND purchase_book_id=$2 ORDER BY id",
            Args::default().ts(&[org.as_str(),purchase]).0,
        ).await?;
        if rows.is_empty() {
            return Err(invalid(
                "advance purchase is missing its statutory rate breakdown",
            ));
        }
        for row in rows {
            let sql = "INSERT INTO ru_vat_book_line_rate \
                (id,org_id,book_kind,purchase_book_id,vat_rate_code,currency_code,base_minor,vat_minor,created_at_ms) \
                SELECT $1,org_id,'PURCHASE',$2,vat_rate_code,currency_code,-base_minor,-vat_minor,$3 \
                FROM ru_vat_book_line_rate WHERE org_id=$4 AND id=$5 AND book_kind='PURCHASE'";
            let args = Args::default()
                .ts(&[TaxId::generate().as_str(), correction.as_str()])
                .i(now_ms)
                .ts(&[org.as_str(), &row.s("id")?])
                .0;
            if self.0.exec(sql, args).await? != 1 {
                return Err(invalid("advance purchase rate breakdown is inconsistent"));
            }
        }
        Ok(())
    }
}
