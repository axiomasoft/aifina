//! Asset schedules included in the month-close snapshot and receipt transaction.
use super::{db_err, policy_loader::load_close_bundle};
use crate::adapters::{settlement::PgSettlementRepository, tax::transaction::Transaction};
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails};
use aifina_ledger::{
    domain::{
        coa::BookScope,
        month_close::{CloseRunStatus, period_end_date},
    },
    ports::month_close::{LoadedCloseBundle, MonthCloseRepository, MonthCloseRunRecord},
};
use aifina_pack_ru_connector::assets_repo::{close_period, load_schedules};
use sqlx::Row;
impl PgSettlementRepository<'_> {
    pub(super) async fn active_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<MonthCloseRunRecord>, ProblemDetails> {
        if book == BookScope::Rsbu {
            let end = period_end_date(period)?;
            let mut db = Transaction(self.conn);
            close_period(&mut db, &self.ctx.org_id, end, self.now_ms).await?;
            aifina_pack_ru_connector::usn::asset_quarter::accrue(
                &mut db,
                &aifina_wasm_host::tax_pack_host::CountryPackHost,
                self.ctx,
                end,
                self.now_ms,
            )
            .await?;
        }
        let org = self.ctx.org_id.as_str();
        let lock_key = format!("mc:{org}:{}:{period}", book.as_str());
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(&lock_key)
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?;
        let row = sqlx::query(
            "SELECT id,is_year_reformation,license_admission_epoch,\
                    input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
                    pbu18_rounded_terms_count,pbu18_identity_residual_minor,started_at,completed_at \
             FROM public.fin_month_close_run \
             WHERE org_id=$1 AND book_code=$2 AND posting_period=$3 AND status='SUCCEEDED' FOR UPDATE",
        )
        .bind(org)
        .bind(book.as_str())
        .bind(period)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        row.map(|r| {
            Ok(MonthCloseRunRecord {
                id: PrefixedUlid::parse(&r.try_get::<String, _>("id").map_err(db_err)?)
                    .map_err(db_err)?,
                book_code: book,
                posting_period: period.to_owned(),
                is_year_reformation: r.try_get("is_year_reformation").map_err(db_err)?,
                license_admission_epoch: r.try_get("license_admission_epoch").map_err(db_err)?,
                input_fingerprint: r.try_get("input_fingerprint").map_err(db_err)?,
                superseded_run_id: r
                    .try_get::<Option<String>, _>("superseded_run_id")
                    .map_err(db_err)?
                    .map(|s| PrefixedUlid::parse(&s))
                    .transpose()
                    .map_err(db_err)?,
                precheck_36_report_jcs: r.try_get("precheck_36_report_jcs").map_err(db_err)?,
                pbu18_rounded_terms_count: i32::try_from(
                    r.try_get::<i64, _>("pbu18_rounded_terms_count")
                        .map_err(db_err)?,
                )
                .map_err(db_err)?,
                pbu18_identity_residual_minor: r
                    .try_get("pbu18_identity_residual_minor")
                    .map_err(db_err)?,
                status: CloseRunStatus::Succeeded,
                started_at: r.try_get("started_at").map_err(db_err)?,
                completed_at: r.try_get("completed_at").map_err(db_err)?,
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
        )
        .await?;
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
