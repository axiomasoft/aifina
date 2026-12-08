//! Sales-book effects of reclassifying a registered advance into postpayment and restoring it.

use super::advance_book_planner::set_sales_rate;
use super::codec::{err_pd, map_db_error as db_err, mk_money};
use super::row_codec::SqlRow;
use super::sql_repo::{Args, SqlRuVatRepo, VatSqlDriver};
use crate::ports::{RuVatBookLineRate, RuVatRepository, RuVatSalesBookRow, RuVatSheetKind};
use aifina_core::{JournalEntryId, Money, PartyId, ProblemDetails, TaxId};
use aifina_ledger::domain::settlement::{AllocationMode, SettlementBatch, TaxPeriodLockState};

fn invalid(detail: &str) -> ProblemDetails {
    err_pd(409, "aifina.tax.settlement_allocation_mismatch", detail)
}

impl<D: VatSqlDriver> SqlRuVatRepo<D> {
    /// Projects the sealed VAT leg of a reclassification or unallocation in the settlement transaction.
    pub async fn project_settlement_vat(
        &mut self,
        batch: &SettlementBatch,
    ) -> Result<(), ProblemDetails> {
        let Some(entry) = &batch.vat_deduction_entry_id else {
            return Ok(());
        };
        if let Some(original) = &batch.reversal_of_batch_id {
            self.restore_settled_advance(original, entry, batch.created_at_ms)
                .await?;
        } else if batch.allocation_mode != AllocationMode::RetroReclass {
            return Ok(());
        }
        let org = self.0.org_id().clone();
        let sql = "SELECT l.id,l.delta_vat_minor,l.delta_amount_minor,oi.currency,oi.source_document_id,oi.vat_subaccount_code, \
            oi.vat_entry_id,al.id AS ledger_id,al.vat_invoice_id,orig.vat_deduction_entry_id AS red_entry,h.id AS old_leg \
            FROM fin_settlement_batch b JOIN fin_settlement_batch orig ON orig.org_id=b.org_id \
                AND orig.id=COALESCE(b.reversal_of_batch_id,b.id) AND orig.allocation_mode='retro_reclass' \
            JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id AND l.delta_vat_minor<>0 \
            JOIN fin_settlement_leg h ON h.org_id=l.org_id AND h.batch_id=orig.id AND h.open_item_id=l.open_item_id \
            JOIN fin_open_item oi ON oi.org_id=l.org_id AND oi.id=l.open_item_id AND oi.item_kind='AR_ADVANCE' \
            JOIN ru_vat_advance_ledger al ON al.org_id=oi.org_id AND al.open_item_id=oi.id AND al.ledger_kind='RECEIVED_76AV' \
            WHERE b.org_id=$1 AND b.id=$2";
        let legs = self
            .0
            .fetch_all(
                sql,
                Args::default().ts(&[org.as_str(), batch.id.as_str()]).0,
            )
            .await?;
        for leg in legs {
            self.correct_reclassified_sale(
                &leg,
                entry,
                batch.reversal_of_batch_id.is_some(),
                batch.created_at_ms,
            )
            .await?;
        }
        Ok(())
    }

    async fn correct_reclassified_sale(
        &mut self,
        leg: &SqlRow,
        entry: &JournalEntryId,
        restore: bool,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let org = self.0.org_id().clone();
        let invoice = leg.s("vat_invoice_id")?;
        let source = if restore {
            leg.s("red_entry")?
        } else {
            leg.s("vat_entry_id")?
        };
        let basis = "SELECT p.id,p.filing_unit_id,p.vat_period,p.kvo_code,p.buyer_party_id,p.col_11a_advance_sf_line5b, \
                p.currency_code,r.vat_rate_code FROM ru_vat_sales_book p JOIN ru_vat_book_line_rate r \
                ON r.org_id=p.org_id AND r.sales_book_id=p.id AND r.book_kind='SALES' \
            WHERE p.org_id=$1 AND p.vat_invoice_id=$2 AND p.source_entry_id=$3 AND \
                (($4::text IS NULL AND p.corrects_row_id IS NULL) OR (p.allocation_key=$4 AND p.corrects_row_id IS NOT NULL))";
        let prior = self
            .0
            .fetch_all(
                basis,
                Args::default()
                    .ts(&[org.as_str(), &invoice, &source])
                    .ot(if restore {
                        Some(leg.s("old_leg")?)
                    } else {
                        None
                    })
                    .0,
            )
            .await?;
        let prior = match prior.as_slice() {
            [] if restore => return Ok(()), // The former reclassification preceded statutory registration.
            [row] => row,
            _ => {
                return Err(invalid(
                    "a registered advance requires one originating sales row and rate",
                ));
            }
        };

        let currency = leg.s("currency")?;
        let sql = "SELECT j.vat_period,j.vat_sheet_kind,CAST(SUM(l.amount_minor) AS BIGINT) AS vat, \
                CAST(SUM(l.base_amount_minor) AS BIGINT) AS reporting_vat \
            FROM fin_journal_entry j JOIN fin_entry_seal seal ON seal.org_id=j.org_id AND seal.entry_id=j.id \
            JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id AND l.side='debit' AND l.currency=$3 \
            JOIN fin_account_version av ON av.org_id=l.org_id AND av.id=l.account_version_id AND av.code=$4 \
            WHERE j.org_id=$1 AND j.id=$2 AND j.document_id=$5 AND j.book_code='RSBU' \
              AND ($6 OR j.reversal_of_id=$7 OR EXISTS(SELECT 1 FROM fin_journal_line s JOIN fin_journal_entry se \
                   ON se.org_id=s.org_id AND se.id=s.entry_id WHERE s.org_id=l.org_id AND s.id=l.storno_of_line_id \
                   AND se.document_id=j.document_id AND s.amount_minor>0 AND s.currency=l.currency)) \
            GROUP BY j.id,j.vat_period,j.vat_sheet_kind";
        let seal = self
            .fetch_opt(
                sql,
                Args::default()
                    .ts(&[
                        org.as_str(),
                        entry.as_str(),
                        &currency,
                        &leg.s("vat_subaccount_code")?,
                        &leg.s("source_document_id")?,
                    ])
                    .b(restore)
                    .t(leg.s("vat_entry_id")?)
                    .0,
            )
            .await?
            .ok_or_else(|| invalid("missing sealed statutory advance VAT reclassification"))?;
        let vat = mk_money(seal.i("vat")?, &currency)?;
        let gross = mk_money(leg.i("delta_amount_minor")?, &currency)?;
        let base = gross.checked_sub(vat).map_err(db_err)?;
        let reporting = seal.i("reporting_vat")?;
        if vat.minor != leg.i("delta_vat_minor")?
            || (vat.minor > 0) != restore
            || (gross.minor > 0) != restore
            || (reporting != 0 && (reporting > 0) != restore)
            || prior.s("currency_code")? != currency
            || seal.s("vat_period")? != prior.s("vat_period")?
        {
            return Err(invalid(
                "sealed VAT reclassification must match the signed settlement and registered advance",
            ));
        }
        let unit = TaxId::parse(&prior.s("filing_unit_id")?).map_err(db_err)?;
        let period = prior.s("vat_period")?;
        let sheet = match seal.s("vat_sheet_kind")?.as_str() {
            "main"
                if self.load_vat_period_lock(&unit, &period).await?
                    != TaxPeriodLockState::FiledLocked =>
            {
                RuVatSheetKind::Main
            }
            "additional_sheet" => RuVatSheetKind::AdditionalSheet,
            _ => {
                return Err(invalid(
                    "the advance correction requires the applicable declaration sheet",
                ));
            }
        };
        let update = "UPDATE ru_vat_advance_ledger SET open_vat_minor=open_vat_minor+$1,updated_at_ms=$2 WHERE org_id=$3 AND id=$4 \
            AND currency_code=$5 AND open_vat_minor+$1>=0 AND open_vat_minor+$1<=orig_vat_minor";
        if self
            .0
            .exec(
                update,
                Args::default()
                    .is(&[vat.minor, now_ms])
                    .ts(&[org.as_str(), &leg.s("ledger_id")?, &currency])
                    .0,
            )
            .await?
            != 1
        {
            return Err(invalid(
                "registered advance balance cannot absorb its VAT reclassification",
            ));
        }
        let zero = Money::zero(vat.currency);
        let mut row = RuVatSalesBookRow {
            id: TaxId::generate(),
            org_id: org.clone(),
            filing_unit_id: unit,
            vat_period: period,
            sheet_kind: sheet,
            supplement_no: i32::from(sheet == RuVatSheetKind::AdditionalSheet),
            kvo_code: prior.s("kvo_code")?,
            vat_invoice_id: Some(TaxId::parse(&invoice).map_err(db_err)?),
            col_11a_advance_sf_line5b: prior.os("col_11a_advance_sf_line5b")?,
            buyer_party_id: Some(PartyId::parse(&prior.s("buyer_party_id")?).map_err(db_err)?),
            sales_gross: gross,
            base_22: zero,
            vat_22: zero,
            base_10: zero,
            vat_10: zero,
            base_7: zero,
            vat_7: zero,
            base_5: zero,
            vat_5: zero,
            base_0: zero,
            col_14a_pre2026_base: zero,
            col_17a_pre2026_vat20: zero,
            rnpt_trace_cost: zero,
            source_entry_id: entry.clone(),
            allocation_key: leg.s("id")?,
            corrects_row_id: Some(TaxId::parse(&prior.s("id")?).map_err(db_err)?),
            created_at_ms: now_ms,
        };
        let rate_code = prior.s("vat_rate_code")?;
        set_sales_rate(&mut row, &rate_code, base, vat)?;
        self.insert_sales_book_row(&row).await?;
        self.insert_book_line_rates(&[RuVatBookLineRate {
            id: TaxId::generate(),
            org_id: org,
            book_kind: "SALES".into(),
            book_row_id: row.id,
            vat_rate_code: rate_code,
            base,
            vat,
            created_at_ms: now_ms,
        }])
        .await
    }
}
