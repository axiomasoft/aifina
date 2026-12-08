//! PostgreSQL 19 implementation of `MonthCloseRepository` on [`PgSettlementRepository`].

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
use sqlx::Row;

use crate::adapters::coa::PgCoaRepository;
use crate::adapters::settlement::PgSettlementRepository;

use super::db_err;
use super::ledger_facts::{
    load_cost_pool_balances, load_pnl_and_tax_facts, load_prior_deferred_balances,
    load_year_end_balances,
};
use super::policy_loader::{
    POLICY_KEY, inputs_key, load_close_bundle, load_org_currency, resolve_policy_from_pack,
};
use super::snapshots::{
    persist_deferred_balance_snap, persist_deferred_item_snap, persist_vat_170_snapshot,
    upsert_setting,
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

impl MonthCloseRepository for PgSettlementRepository<'_> {
    async fn resolve_month_close_policy(
        &mut self,
        book: BookScope,
        as_of: BusinessDate,
    ) -> Result<PinnedMonthClosePolicy, ProblemDetails> {
        resolve_policy_from_pack(self.conn, self.ctx.org_id.as_str(), book, as_of).await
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
        .await
    }

    async fn save_month_close_stage_data(
        &mut self,
        book: BookScope,
        period: &str,
        data: MonthCloseInputs,
        now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let currency = load_org_currency(self.conn, self.ctx.org_id.as_str()).await?;
        let jcs = canonicalize_jcs_string(&data).map_err(db_err)?;
        data.into_minor_units(currency)?;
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
        load_close_bundle(
            self.conn,
            self.ctx.org_id.as_str(),
            book,
            period,
            end,
            self.license_admission_epoch,
        )
        .await
    }

    async fn load_cost_pool_ledger_balances(
        &mut self,
        book: BookScope,
        period: &str,
        roles: &MonthCloseAccountRoles,
    ) -> Result<CostPoolLedgerBalances, ProblemDetails> {
        load_cost_pool_balances(self.conn, self.ctx.org_id.as_str(), book, period, roles).await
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
        .await
    }

    async fn load_year_end_ledger_balances(
        &mut self,
        book: BookScope,
        year: &str,
        _roles: &MonthCloseAccountRoles,
    ) -> Result<BTreeMap<String, i64>, ProblemDetails> {
        load_year_end_balances(self.conn, self.ctx.org_id.as_str(), book, year).await
    }

    async fn load_prior_deferred_balances(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<Vec<PriorDeferredTaxBalance>>, ProblemDetails> {
        load_prior_deferred_balances(self.conn, self.ctx.org_id.as_str(), book, period).await
    }

    async fn admit_close_run(&mut self, run: &MonthCloseRunRecord) -> Result<(), ProblemDetails> {
        sqlx::query(
            "INSERT INTO public.fin_month_close_run \
             (id,org_id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
              input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
              pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'[]',$10,$11,'RUNNING',$12,NULL)",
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

    async fn record_stage_completed(
        &mut self,
        run_id: &PrefixedUlid,
        stage: CloseStage,
    ) -> Result<(), ProblemDetails> {
        sqlx::query("SELECT axioma.record_month_close_stage($1, $2)")
            .bind(run_id.as_str())
            .bind(stage.as_str())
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

    async fn resolve_stage_6v_vat_plan(
        &mut self,
        qtr: &str,
        input: &Vat170Input,
        pol: &PinnedMonthClosePolicy,
        cur: aifina_core::CurrencyCode,
    ) -> Result<Option<Vat170Plan>, ProblemDetails> {
        let res = crate::adapters::ru_vat::stage_6v::try_resolve_stage_6v_wasm(
            self.conn,
            self.ctx.org_id.as_str(),
            qtr,
            input,
            pol,
            cur,
            self.now_ms,
        )
        .await?;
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
        crate::adapters::ru_regimes::try_resolve_stage_8_wasm(self.conn, self.ctx, inp).await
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
        )
        .await?;
        if let Some(pending) = self.pending_ru_vat_prop.take() {
            crate::adapters::ru_vat::stage_6v::persist_pending_separate_prop(
                self.conn, self.ctx, pending, &id, entry_id, now_ms,
            )
            .await?;
        }
        Ok(id)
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

    async fn intern_close_extra_dims(
        &mut self,
        extra: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
        now_ms: i64,
    ) -> Result<Option<PrefixedUlid>, ProblemDetails> {
        let Some(canonical) = canonicalize_extra_dimensions(extra)? else {
            return Ok(None);
        };
        let cand = PrefixedUlid::generate("dim").map_err(db_err)?;
        let interned = PgCoaRepository::new(self.conn)
            .intern_canonical_set(self.ctx, &canonical, &cand, now_ms)
            .await?;
        Ok(Some(interned.dimension_set_id))
    }
}
