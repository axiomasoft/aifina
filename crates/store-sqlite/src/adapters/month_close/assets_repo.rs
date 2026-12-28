//! Asset schedules included in the month-close snapshot and receipt transaction.
use super::{db_err, policy_loader::load_close_bundle};
use crate::adapters::{settlement::SqliteSettlementRepository, tax::transaction::Transaction};
use aifina_assets::adapters::sql::{close_period, load_schedules};
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails};
use aifina_ledger::{
    domain::{
        coa::BookScope,
        month_close::{CloseRunStatus, period_end_date},
    },
    ports::month_close::{LoadedCloseBundle, MonthCloseRepository, MonthCloseRunRecord},
};
use rusqlite::{OptionalExtension, params};
impl SqliteSettlementRepository<'_> {
    pub(super) async fn accrue_assets_for_admitted_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<(), ProblemDetails> {
        if book == BookScope::Rsbu {
            let end = period_end_date(period)?;
            let mut db = Transaction(self.conn);
            close_period(&mut db, &self.ctx.org_id, end, self.now_ms).await?;
            crate::engines::usn::asset_quarter::accrue(
                &mut db,
                &aifina_tax_host::CountryPackHost,
                self.ctx,
                end,
                self.now_ms,
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn active_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<MonthCloseRunRecord>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,is_year_reformation,license_admission_epoch,\
                        input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
                        pbu18_rounded_terms_count,pbu18_identity_residual_minor,started_at,completed_at \
                 FROM fin_month_close_run \
                 WHERE org_id=?1 AND book_code=?2 AND posting_period=?3 AND status='SUCCEEDED'",
            )
            .map_err(db_err)?;
        let row = stmt
            .query_row(
                params![self.ctx.org_id.as_str(), book.as_str(), period],
                |r| {
                    Ok((
                        r.get::<_, String>("id")?,
                        r.get::<_, i64>("is_year_reformation")?,
                        r.get::<_, i64>("license_admission_epoch")?,
                        r.get::<_, String>("input_fingerprint")?,
                        r.get::<_, Option<String>>("superseded_run_id")?,
                        r.get::<_, String>("precheck_36_report_jcs")?,
                        r.get::<_, i64>("pbu18_rounded_terms_count")?,
                        r.get::<_, i64>("pbu18_identity_residual_minor")?,
                        r.get::<_, i64>("started_at")?,
                        r.get::<_, Option<i64>>("completed_at")?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        row.map(|t| {
            Ok(MonthCloseRunRecord {
                id: PrefixedUlid::parse(&t.0).map_err(db_err)?,
                book_code: book,
                posting_period: period.to_owned(),
                is_year_reformation: t.1 != 0,
                license_admission_epoch: t.2,
                input_fingerprint: t.3,
                superseded_run_id: t
                    .4
                    .map(|s| PrefixedUlid::parse(&s))
                    .transpose()
                    .map_err(db_err)?,
                precheck_36_report_jcs: t.5,
                pbu18_rounded_terms_count: i32::try_from(t.6).map_err(db_err)?,
                pbu18_identity_residual_minor: t.7,
                status: CloseRunStatus::Succeeded,
                started_at: t.8,
                completed_at: t.9,
            })
        })
        .transpose()
    }

    pub(super) async fn asset_close_bundle(
        &mut self,
        book: BookScope,
        period: &str,
        end: BusinessDate,
    ) -> Result<LoadedCloseBundle, ProblemDetails> {
        let mut bundle = load_close_bundle(
            self.conn,
            self.ctx.org_id.as_str(),
            book,
            period,
            end,
            self.license_admission_epoch,
        )?;
        if book == BookScope::Rsbu {
            let policy = self.resolve_month_close_policy(book, end).await?;
            load_schedules(
                &mut Transaction(self.conn),
                &self.ctx.org_id,
                end,
                &mut bundle,
                &policy,
            )
            .await?;
        }
        Ok(bundle)
    }
}
