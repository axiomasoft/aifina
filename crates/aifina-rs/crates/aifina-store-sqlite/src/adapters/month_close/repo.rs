//! SQLite 3.54+ STRICT implementation of `MonthCloseRepository` on [`SqliteSettlementRepository`].

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, JournalEntryId, PrefixedUlid, ProblemDetails, canonicalize_jcs_string,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::dimensions::{ExtraDimTypeCode, canonicalize_extra_dimensions};
use aifina_ledger::domain::month_close::deferred_tax::{
    DeferredTaxBalanceSnap, DeferredTaxItemSnap,
};
use aifina_ledger::domain::month_close::inputs::{
    CostPoolLedgerBalances, PnlAndTaxLedgerFacts, PriorDeferredTaxBalance, Vat170Input,
};
use aifina_ledger::domain::month_close::stages_tax::{Vat170Plan, Vat170ProportionSnapshot};
use aifina_ledger::domain::month_close::{CloseRunStatus, CloseStage};
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, OrgClosePolicyElections, PinnedMonthClosePolicy,
};
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use aifina_ledger::ports::month_close::{
    LoadedCloseBundle, MonthCloseInputs, MonthCloseRepository, MonthCloseRunRecord,
};
use rusqlite::{OptionalExtension, params};

use crate::adapters::coa::SqliteCoaRepository;
use crate::adapters::settlement::SqliteSettlementRepository;

use super::db_err;
use super::ledger_facts::{
    load_cost_pool_balances, load_pnl_and_tax_facts, load_prior_deferred_balances,
    load_year_end_balances,
};
use super::policy_loader::{
    POLICY_KEY, inputs_key, load_close_bundle, load_org_currency, resolve_policy_from_pack,
};
use super::snapshots::{
    ensure_period_soft_closed, finalize_close_run, persist_deferred_balance_snap,
    persist_deferred_item_snap, persist_vat_170_snapshot, upsert_setting,
};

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

impl MonthCloseRepository for SqliteSettlementRepository<'_> {
    async fn resolve_month_close_policy(
        &mut self,
        book: BookScope,
        as_of: BusinessDate,
    ) -> Result<PinnedMonthClosePolicy, ProblemDetails> {
        resolve_policy_from_pack(self.conn, self.ctx.org_id.as_str(), book, as_of)
    }

    async fn save_month_close_elections(
        &mut self,
        elections: &OrgClosePolicyElections,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let jcs = canonicalize_jcs_string(elections).map_err(db_err)?;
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
        data: MonthCloseInputs,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let currency = load_org_currency(self.conn, self.ctx.org_id.as_str())?;
        let jcs = canonicalize_jcs_string(&data).map_err(db_err)?;
        data.into_minor_units(currency)?;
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
        load_close_bundle(
            self.conn,
            self.ctx.org_id.as_str(),
            book,
            period,
            end,
            self.license_admission_epoch,
        )
    }

    async fn load_cost_pool_ledger_balances(
        &mut self,
        book: BookScope,
        period: &str,
        roles: &MonthCloseAccountRoles,
    ) -> Result<CostPoolLedgerBalances, ProblemDetails> {
        load_cost_pool_balances(self.conn, self.ctx.org_id.as_str(), book, period, roles)
    }

    async fn load_pnl_and_tax_ledger_facts(
        &mut self,
        book: BookScope,
        period: &str,
        roles: &MonthCloseAccountRoles,
        special_tax_regime: bool,
    ) -> Result<PnlAndTaxLedgerFacts, ProblemDetails> {
        load_pnl_and_tax_facts(
            self.conn,
            self.ctx.org_id.as_str(),
            book,
            period,
            roles,
            special_tax_regime,
        )
    }

    async fn load_year_end_ledger_balances(
        &mut self,
        book: BookScope,
        year: &str,
        _roles: &MonthCloseAccountRoles,
    ) -> Result<BTreeMap<String, i64>, ProblemDetails> {
        load_year_end_balances(self.conn, self.ctx.org_id.as_str(), book, year)
    }

    async fn load_prior_deferred_balances(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<Vec<PriorDeferredTaxBalance>>, ProblemDetails> {
        load_prior_deferred_balances(self.conn, self.ctx.org_id.as_str(), book, period)
    }

    async fn admit_close_run(&mut self, run: &MonthCloseRunRecord) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "INSERT INTO fin_month_close_run \
                 (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                  input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
                  pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'[]',?10,?11,'RUNNING',?12,NULL)",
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

    async fn record_stage_completed(
        &mut self,
        run_id: &PrefixedUlid,
        stage: CloseStage,
    ) -> Result<(), ProblemDetails> {
        let raw: String = self
            .conn
            .query_row(
                "SELECT completed_stages_jcs FROM fin_month_close_run WHERE org_id=?1 AND id=?2 AND status='RUNNING'",
                params![self.ctx.org_id.as_str(), run_id.as_str()],
                |r| r.get("completed_stages_jcs"),
            )
            .map_err(db_err)?;
        let mut stages: Vec<String> = serde_json::from_str(&raw).map_err(db_err)?;
        let code = stage.as_str().to_owned();
        if !stages.contains(&code) {
            stages.push(code);
            let next = canonicalize_jcs_string(&stages).map_err(db_err)?;
            self.conn
                .execute(
                    "UPDATE fin_month_close_run SET completed_stages_jcs=?3 WHERE org_id=?1 AND id=?2 AND status='RUNNING'",
                    params![self.ctx.org_id.as_str(), run_id.as_str(), next],
                )
                .map_err(db_err)?;
        }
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

    async fn resolve_stage_6v_vat_plan(
        &mut self,
        qtr: &str,
        input: &Vat170Input,
        pol: &PinnedMonthClosePolicy,
        cur: aifina_core::CurrencyCode,
    ) -> Result<Option<Vat170Plan>, ProblemDetails> {
        let org = self.ctx.org_id.as_str();
        let res = crate::adapters::ru_vat::stage_6v::try_resolve_stage_6v_wasm(
            self.conn,
            org,
            qtr,
            input,
            pol,
            cur,
            self.now_ms,
        )?;
        Ok(res.map(|(plan, pending)| {
            self.pending_ru_vat_prop = Some(pending);
            plan
        }))
    }

    async fn resolve_stage_8_current_tax_plan(
        &mut self,
        period: &str,
        pnl: &PnlAndTaxLedgerFacts,
        ebt_nu: i64,
        avail_loss: i64,
        pol: &PinnedMonthClosePolicy,
        cur: aifina_core::CurrencyCode,
    ) -> Result<
        Option<aifina_ledger::domain::month_close::stages_tax::CurrentProfitTaxPlan>,
        ProblemDetails,
    > {
        let inp = aifina_pack_ru_connector::regimes::osno_close_adapter::Stage8CloseInput {
            period,
            pnl,
            ebt_nu,
            avail_loss,
            pol,
            cur,
            now: self.now_ms,
        };
        crate::adapters::ru_regimes::try_resolve_stage_8_wasm(self.conn, self.ctx, inp)
    }

    async fn persist_vat_170_snapshot(
        &mut self,
        run_id: &PrefixedUlid,
        s: &Vat170ProportionSnapshot,
        entry_id: Option<&JournalEntryId>,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        let id = persist_vat_170_snapshot(
            self.conn,
            self.ctx.org_id.as_str(),
            run_id,
            s,
            entry_id,
            now_ms,
        )?;
        if let Some(p) = self.pending_ru_vat_prop.take() {
            crate::adapters::ru_vat::stage_6v::persist_pending_separate_prop(
                self.conn, self.ctx, p, &id, entry_id, now_ms,
            )?;
        }
        Ok(id)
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

    async fn intern_close_extra_dims(
        &mut self,
        extra: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
        now_ms: i64,
    ) -> Result<Option<PrefixedUlid>, ProblemDetails> {
        let Some(canonical) = canonicalize_extra_dimensions(extra)? else {
            return Ok(None);
        };
        let cand = PrefixedUlid::generate("dim").map_err(db_err)?;
        let interned = SqliteCoaRepository::new(self.conn)
            .intern_canonical_set(self.ctx, &canonical, &cand, now_ms)
            .await?;
        Ok(Some(interned.dimension_set_id))
    }
}
