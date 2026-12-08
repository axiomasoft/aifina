//! SQLite 3.54+ STRICT implementation of `MonthCloseRepository` on [`SqliteSettlementRepository`].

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
use rusqlite::{OptionalExtension, params};

use crate::adapters::settlement::SqliteSettlementRepository;

use super::db_err;
use super::snapshots::{
    ensure_period_soft_closed, finalize_close_run, persist_deferred_balance_snap,
    persist_deferred_item_snap, persist_vat_170_snapshot, upsert_setting,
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

impl MonthCloseRepository for SqliteSettlementRepository<'_> {
    async fn load_month_close_policy(
        &mut self,
    ) -> Result<Option<PinnedMonthClosePolicy>, ProblemDetails> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM org_setting WHERE org_id=?1 AND key=?2",
                params![self.ctx.org_id.as_str(), POLICY_KEY],
                |r| r.get("value"),
            )
            .optional()
            .map_err(db_err)?;
        raw.as_deref()
            .map(|s| serde_json::from_str(s).map_err(db_err))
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
    }

    async fn lock_and_load_active_close_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<MonthCloseRunRecord>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                        input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
                        pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at \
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
                        r.get::<_, String>("book_code")?,
                        r.get::<_, String>("posting_period")?,
                        r.get::<_, i64>("is_year_reformation")?,
                        r.get::<_, i64>("license_admission_epoch")?,
                        r.get::<_, String>("input_fingerprint")?,
                        r.get::<_, Option<String>>("superseded_run_id")?,
                        r.get::<_, String>("precheck_36_report_jcs")?,
                        r.get::<_, i64>("pbu18_rounded_terms_count")?,
                        r.get::<_, i64>("pbu18_identity_residual_minor")?,
                        r.get::<_, String>("status")?,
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
                book_code: parse_book(&t.1)?,
                posting_period: t.2,
                is_year_reformation: t.3 != 0,
                license_admission_epoch: t.4,
                input_fingerprint: t.5,
                superseded_run_id: t
                    .6
                    .map(|s| PrefixedUlid::parse(&s))
                    .transpose()
                    .map_err(db_err)?,
                precheck_36_report_jcs: t.7,
                pbu18_rounded_terms_count: i32::try_from(t.8).map_err(db_err)?,
                pbu18_identity_residual_minor: t.9,
                status: parse_status(&t.10)?,
                started_at: t.11,
                completed_at: t.12,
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
        let coa_sha: String = self
            .conn
            .query_row(
                "SELECT profile_sha256 FROM fin_coa_profile WHERE org_id=?1 AND book_scope IN (?2,'SHARED') ORDER BY updated_at DESC LIMIT 1",
                params![org, book.as_str()],
                |r| r.get("profile_sha256"),
            )
            .optional()
            .map_err(db_err)?
            .unwrap_or_else(|| "0".repeat(64));
        let (max_seq, cnt): (i64, i64) = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) AS max_seq, COUNT(*) AS cnt \
                 FROM fin_journal_entry \
                 WHERE org_id=?1 AND book_code=?2 AND posting_period=?3 \
                   AND entry_kind NOT IN ('month_close','year_reformation') AND close_run_id IS NULL",
                params![org, book.as_str(), period],
                |r| Ok((r.get("max_seq")?, r.get("cnt")?)),
            )
            .map_err(db_err)?;
        let mut fx_stmt = self
            .conn
            .prepare(
                "SELECT currency_from,currency_to,rate_date,rate_nano,unit_scale \
                 FROM ref_exchange_rate WHERE rate_date <= ?1 \
                 ORDER BY currency_from,currency_to,rate_date,created_at",
            )
            .map_err(db_err)?;
        let fx_vec: Vec<(String, String, i64, i64, i64)> = fx_stmt
            .query_map(params![end_epoch_ms(end)?], |r| {
                Ok((
                    r.get("currency_from")?,
                    r.get("currency_to")?,
                    r.get("rate_date")?,
                    r.get("rate_nano")?,
                    r.get("unit_scale")?,
                ))
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;
        let fx_rates_digest = jcs_sha256_hex(&fx_vec).map_err(db_err)?;
        let year_prefix = format!("{}-%", &period[..4]);
        let mut p_stmt = self
            .conn
            .prepare(
                "SELECT id,in_period_month,amount_minor FROM pay_calc_register \
                 WHERE org_id=?1 AND in_period_month LIKE ?2 AND in_period_month <= ?3 \
                 ORDER BY in_period_month, id",
            )
            .map_err(db_err)?;
        let pay_rows: Vec<(String, String, i64)> = p_stmt
            .query_map(params![org, year_prefix, period], |r| {
                Ok((
                    r.get("id")?,
                    r.get("in_period_month")?,
                    r.get("amount_minor")?,
                ))
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;
        let (mut ytd, mut per) = (0i64, 0i64);
        for (_, m, a) in &pay_rows {
            ytd = ytd.saturating_add(*a);
            if m == period {
                per = per.saturating_add(*a);
            }
        }
        let pay_digest = jcs_sha256_hex(&pay_rows).map_err(db_err)?;
        let sd_raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM org_setting WHERE org_id=?1 AND key=?2",
                params![org, inputs_key(book, period)],
                |r| r.get("value"),
            )
            .optional()
            .map_err(db_err)?;
        let stage_data = sd_raw
            .as_deref()
            .map(|s| serde_json::from_str(s).map_err(db_err))
            .transpose()?
            .unwrap_or_default();
        let (_, epoch) = self.read_book_period_state(book, period).await?;
        Ok(LoadedCloseBundle {
            coa_profile_sha256: coa_sha,
            regular_watermark_seq: max_seq,
            regular_entry_count: cnt,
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
        self.conn
            .execute(
                "INSERT INTO fin_month_close_run \
                 (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                  input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
                  pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'RUNNING',?12,NULL)",
                params![
                    run.id.as_str(),
                    self.ctx.org_id.as_str(),
                    run.book_code.as_str(),
                    run.posting_period,
                    i64::from(run.is_year_reformation),
                    run.license_admission_epoch,
                    run.input_fingerprint,
                    run.superseded_run_id.as_ref().map(PrefixedUlid::as_str),
                    run.precheck_36_report_jcs,
                    i64::from(run.pbu18_rounded_terms_count),
                    run.pbu18_identity_residual_minor,
                    run.started_at,
                ],
            )
            .map_err(db_err)?;
        self.active_close_run_id = Some(run.id.clone());
        Ok(())
    }

    async fn record_precheck_report(
        &mut self,
        run_id: &PrefixedUlid,
        jcs: &str,
    ) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "UPDATE fin_month_close_run SET precheck_36_report_jcs=?3 WHERE org_id=?1 AND id=?2 AND status='RUNNING'",
                params![self.ctx.org_id.as_str(), run_id.as_str(), jcs],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn load_close_run_entry_ids(
        &mut self,
        run_id: &PrefixedUlid,
    ) -> Result<Vec<JournalEntryId>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT MIN(id) AS id FROM fin_journal_entry \
                 WHERE org_id=?1 AND close_run_id=?2 AND reversal_of_id IS NULL \
                 GROUP BY posting_group_id ORDER BY MIN(id)",
            )
            .map_err(db_err)?;
        let rows: Vec<String> = stmt
            .query_map(params![self.ctx.org_id.as_str(), run_id.as_str()], |r| {
                r.get("id")
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;
        rows.iter()
            .map(|s| JournalEntryId::parse(s).map_err(db_err))
            .collect()
    }

    async fn mark_close_run_superseded(
        &mut self,
        prior_run_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "UPDATE fin_month_close_run SET status='SUPERSEDED' WHERE org_id=?1 AND id=?2 AND status='SUCCEEDED'",
                params![self.ctx.org_id.as_str(), prior_run_id.as_str()],
            )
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
    }

    async fn persist_deferred_item_snap(
        &mut self,
        run_id: &PrefixedUlid,
        it: &DeferredTaxItemSnap,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        persist_deferred_item_snap(self.conn, self.ctx.org_id.as_str(), run_id, it, now_ms)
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
    }

    async fn ensure_period_soft_closed(
        &mut self,
        book: BookScope,
        period: &str,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        ensure_period_soft_closed(
            self.conn,
            self.ctx.org_id.as_str(),
            self.ctx.actor_id.as_str(),
            book.as_str(),
            period,
            now_ms,
        )
    }

    async fn finalize_close_run(
        &mut self,
        run_id: &PrefixedUlid,
        k: i32,
        residual: i64,
        completed_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        finalize_close_run(
            self.conn,
            self.ctx.org_id.as_str(),
            run_id,
            k,
            residual,
            completed_at_ms,
        )
    }
}
