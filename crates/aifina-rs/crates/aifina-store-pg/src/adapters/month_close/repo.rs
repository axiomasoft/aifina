//! PostgreSQL 19 implementation of `MonthCloseRepository` on [`PgSettlementRepository`].

use aifina_core::{
    BusinessDate, JournalEntryId, PrefixedUlid, ProblemDetails, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::CloseRunStatus;
use aifina_ledger::domain::month_close::deferred_tax::{
    DeferredTaxBalanceSnap, DeferredTaxItemSnap,
};
use aifina_ledger::domain::month_close::inputs::PayrollCloseSummary;
use aifina_ledger::domain::month_close::stages_tax::Vat170ProportionSnapshot;
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;
use aifina_ledger::ports::month_close::{
    LoadedCloseBundle, MonthCloseRepository, MonthCloseRunRecord, MonthCloseStageData,
};
use aifina_ledger::ports::periods::PinnedPolicyRepository;
use sqlx::Row;

use crate::adapters::settlement::PgSettlementRepository;

use super::db_err;
use super::snapshots::{
    persist_deferred_balance_snap, persist_deferred_item_snap, persist_vat_170_snapshot,
    upsert_setting,
};

const POLICY_KEY: &str = "ledger.month_close_policy";

fn inputs_key(book: BookScope, period: &str) -> String {
    format!("ledger.month_close_inputs.{}.{period}", book.as_str())
}

fn parse_status(raw: &str) -> Result<CloseRunStatus, ProblemDetails> {
    match raw {
        "RUNNING" => Ok(CloseRunStatus::Running),
        "SUCCEEDED" => Ok(CloseRunStatus::Succeeded),
        "SUPERSEDED" => Ok(CloseRunStatus::Superseded),
        "FAILED_ROLLED_BACK" => Ok(CloseRunStatus::FailedRolledBack),
        o => Err(db_err(format!("invalid close status `{o}`"))),
    }
}

fn parse_book(raw: &str) -> Result<BookScope, ProblemDetails> {
    match raw {
        "RSBU" => Ok(BookScope::Rsbu),
        "MGMT" => Ok(BookScope::Mgmt),
        "MGMT_ELIM" => Ok(BookScope::MgmtElim),
        o => Err(db_err(format!("invalid book_code `{o}`"))),
    }
}

fn end_epoch_ms(d: BusinessDate) -> Result<i64, ProblemDetails> {
    d.inner()
        .at(23, 59, 59, 999_000_000)
        .in_tz("UTC")
        .map(|z| z.timestamp().as_millisecond())
        .map_err(db_err)
}

impl MonthCloseRepository for PgSettlementRepository<'_> {
    async fn load_month_close_policy(
        &mut self,
    ) -> Result<Option<PinnedMonthClosePolicy>, ProblemDetails> {
        let raw: Option<String> =
            sqlx::query_scalar("SELECT value FROM public.org_setting WHERE org_id=$1 AND key=$2")
                .bind(self.ctx.org_id.as_str())
                .bind(POLICY_KEY)
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(db_err)?;
        raw.map(|s| serde_json::from_str(&s).map_err(db_err))
            .transpose()
    }

    async fn save_month_close_policy(
        &mut self,
        policy: &PinnedMonthClosePolicy,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let jcs = canonicalize_jcs_string(policy).map_err(db_err)?;
        upsert_setting(
            self.conn,
            self.ctx.org_id.as_str(),
            POLICY_KEY,
            &jcs,
            now_ms,
        )
        .await
    }

    async fn save_month_close_stage_data(
        &mut self,
        book: BookScope,
        period: &str,
        data: &MonthCloseStageData,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let jcs = canonicalize_jcs_string(data).map_err(db_err)?;
        upsert_setting(
            self.conn,
            self.ctx.org_id.as_str(),
            &inputs_key(book, period),
            &jcs,
            now_ms,
        )
        .await
    }

    async fn lock_and_load_active_close_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<MonthCloseRunRecord>, ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let lock_key = format!("mc:{org}:{}:{period}", book.as_str());
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(&lock_key)
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?;
        let row = sqlx::query(
            "SELECT id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                    input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
                    pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at \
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
                book_code: parse_book(&r.try_get::<String, _>("book_code").map_err(db_err)?)?,
                posting_period: r.try_get("posting_period").map_err(db_err)?,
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
                status: parse_status(&r.try_get::<String, _>("status").map_err(db_err)?)?,
                started_at: r.try_get("started_at").map_err(db_err)?,
                completed_at: r.try_get("completed_at").map_err(db_err)?,
            })
        })
        .transpose()
    }

    async fn load_month_close_bundle(
        &mut self,
        book: BookScope,
        period: &str,
        end: BusinessDate,
    ) -> Result<LoadedCloseBundle, ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let coa_sha: String = sqlx::query_scalar(
            "SELECT profile_sha256 FROM public.fin_coa_profile WHERE org_id=$1 AND book_scope IN ($2,'SHARED') ORDER BY updated_at DESC LIMIT 1",
        )
        .bind(org)
        .bind(book.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?
        .unwrap_or_else(|| "0".repeat(64));
        let wm = sqlx::query(
            "SELECT COALESCE(MAX(sequence), 0)::bigint AS max_seq, COUNT(*)::bigint AS cnt \
             FROM public.fin_journal_entry \
             WHERE org_id=$1 AND book_code=$2 AND posting_period=$3 \
               AND entry_kind NOT IN ('month_close','year_reformation') AND close_run_id IS NULL",
        )
        .bind(org)
        .bind(book.as_str())
        .bind(period)
        .fetch_one(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let fx_rows = sqlx::query(
            "SELECT currency_from,currency_to,rate_date,rate_nano,unit_scale \
             FROM public.ref_exchange_rate WHERE rate_date <= $1 \
             ORDER BY currency_from,currency_to,rate_date,created_at",
        )
        .bind(end_epoch_ms(end)?)
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let fx_vec: Vec<(String, String, i64, i64, i64)> = fx_rows
            .iter()
            .map(|r| {
                Ok((
                    r.try_get("currency_from").map_err(db_err)?,
                    r.try_get("currency_to").map_err(db_err)?,
                    r.try_get("rate_date").map_err(db_err)?,
                    r.try_get("rate_nano").map_err(db_err)?,
                    r.try_get("unit_scale").map_err(db_err)?,
                ))
            })
            .collect::<Result<_, ProblemDetails>>()?;
        let fx_rates_digest = jcs_sha256_hex(&fx_vec).map_err(db_err)?;
        let year_prefix = format!("{}-%", &period[..4]);
        let pay_rows = sqlx::query(
            "SELECT id,in_period_month,amount_minor FROM public.pay_calc_register \
             WHERE org_id=$1 AND in_period_month LIKE $2 AND in_period_month <= $3 \
             ORDER BY in_period_month, id",
        )
        .bind(org)
        .bind(&year_prefix)
        .bind(period)
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let (mut ytd, mut per, mut pvec) = (0i64, 0i64, Vec::with_capacity(pay_rows.len()));
        for r in &pay_rows {
            let id: String = r.try_get("id").map_err(db_err)?;
            let m: String = r.try_get("in_period_month").map_err(db_err)?;
            let a: i64 = r.try_get("amount_minor").map_err(db_err)?;
            ytd = ytd.saturating_add(a);
            if m == period {
                per = per.saturating_add(a);
            }
            pvec.push((id, m, a));
        }
        let pay_digest = jcs_sha256_hex(&pvec).map_err(db_err)?;
        let sd_raw: Option<String> =
            sqlx::query_scalar("SELECT value FROM public.org_setting WHERE org_id=$1 AND key=$2")
                .bind(org)
                .bind(inputs_key(book, period))
                .fetch_optional(&mut *self.conn)
                .await
                .map_err(db_err)?;
        let stage_data = sd_raw
            .map(|s| serde_json::from_str(&s).map_err(db_err))
            .transpose()?
            .unwrap_or_default();
        let (_, epoch) = self.read_book_period_state(book, period).await?;
        Ok(LoadedCloseBundle {
            coa_profile_sha256: coa_sha,
            regular_watermark_seq: wm.try_get("max_seq").map_err(db_err)?,
            regular_entry_count: wm.try_get("cnt").map_err(db_err)?,
            fx_rates_digest,
            payroll: PayrollCloseSummary {
                ytd_fot_minor: ytd,
                period_gross_minor: per,
                register_version_digest: pay_digest,
            },
            stage_data,
            license_admission_epoch: epoch,
        })
    }

    async fn admit_close_run(&mut self, run: &MonthCloseRunRecord) -> Result<(), ProblemDetails> {
        sqlx::query(
            "INSERT INTO public.fin_month_close_run \
             (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
              input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
              pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,'RUNNING',$12,NULL)",
        )
        .bind(run.id.as_str())
        .bind(self.ctx.org_id.as_str())
        .bind(run.book_code.as_str())
        .bind(&run.posting_period)
        .bind(run.is_year_reformation)
        .bind(run.license_admission_epoch)
        .bind(&run.input_fingerprint)
        .bind(run.superseded_run_id.as_ref().map(PrefixedUlid::as_str))
        .bind(&run.precheck_36_report_jcs)
        .bind(i64::from(run.pbu18_rounded_terms_count))
        .bind(run.pbu18_identity_residual_minor)
        .bind(run.started_at)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        self.active_close_run_id = Some(run.id.clone());
        Ok(())
    }

    async fn record_precheck_report(
        &mut self,
        run_id: &PrefixedUlid,
        jcs: &str,
    ) -> Result<(), ProblemDetails> {
        sqlx::query(
            "UPDATE public.fin_month_close_run SET precheck_36_report_jcs=$3 \
             WHERE org_id=$1 AND id=$2 AND status='RUNNING'",
        )
        .bind(self.ctx.org_id.as_str())
        .bind(run_id.as_str())
        .bind(jcs)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn load_close_run_entry_ids(
        &mut self,
        run_id: &PrefixedUlid,
    ) -> Result<Vec<JournalEntryId>, ProblemDetails> {
        let rows = sqlx::query(
            "SELECT DISTINCT ON (posting_group_id) id FROM public.fin_journal_entry \
             WHERE org_id=$1 AND close_run_id=$2 AND reversal_of_id IS NULL \
             ORDER BY posting_group_id, id",
        )
        .bind(self.ctx.org_id.as_str())
        .bind(run_id.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        rows.iter()
            .map(|r| {
                JournalEntryId::parse(&r.try_get::<String, _>("id").map_err(db_err)?)
                    .map_err(db_err)
            })
            .collect()
    }

    async fn mark_close_run_superseded(
        &mut self,
        prior_run_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        sqlx::query(
            "UPDATE public.fin_month_close_run SET status='SUPERSEDED' \
             WHERE org_id=$1 AND id=$2 AND status='SUCCEEDED'",
        )
        .bind(self.ctx.org_id.as_str())
        .bind(prior_run_id.as_str())
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn persist_vat_170_snapshot(
        &mut self,
        run_id: &PrefixedUlid,
        s: &Vat170ProportionSnapshot,
        entry_id: Option<&JournalEntryId>,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        persist_vat_170_snapshot(
            self.conn,
            self.ctx.org_id.as_str(),
            run_id,
            s,
            entry_id,
            now_ms,
        )
        .await
    }

    async fn persist_deferred_item_snap(
        &mut self,
        run_id: &PrefixedUlid,
        it: &DeferredTaxItemSnap,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        persist_deferred_item_snap(self.conn, self.ctx.org_id.as_str(), run_id, it, now_ms).await
    }

    async fn persist_deferred_balance_snap(
        &mut self,
        run_id: &PrefixedUlid,
        period: &str,
        b: &DeferredTaxBalanceSnap,
        entry_id: Option<&JournalEntryId>,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        persist_deferred_balance_snap(
            self.conn,
            self.ctx.org_id.as_str(),
            run_id,
            period,
            b,
            entry_id,
            now_ms,
        )
        .await
    }

    async fn ensure_period_soft_closed(
        &mut self,
        book: BookScope,
        period: &str,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let rid = self
            .active_close_run_id
            .as_ref()
            .ok_or_else(|| db_err("ERR_CLOSE_RUN_NOT_RUNNING"))?;
        sqlx::query("SELECT axioma.ensure_period_soft_closed_from_run($1, $2, $3, $4)")
            .bind(rid.as_str())
            .bind(book.as_str())
            .bind(period)
            .bind(now_ms)
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn finalize_close_run(
        &mut self,
        run_id: &PrefixedUlid,
        k: i32,
        residual: i64,
        completed_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        sqlx::query("SELECT axioma.finalize_month_close_run($1, $2, $3, $4)")
            .bind(run_id.as_str())
            .bind(k)
            .bind(residual)
            .bind(completed_at_ms)
            .execute(&mut *self.conn)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}
