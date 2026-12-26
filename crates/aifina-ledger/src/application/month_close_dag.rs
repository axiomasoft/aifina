//! `MonthCloseDAG` (`Stage 0..11`) transactional orchestrator integrating real P3.6 FX,
//! Hamilton cost closing, Art. 170 VAT proportion, 3-channel PBU 18/02, and year reformation.

use aifina_core::{Money, PrefixedUlid, ProblemDetails, jcs_sha256_hex};

use crate::application::fx_revaluation::FxRevaluationService;
use crate::application::month_close_admission::{
    CloseAdmissionOutcome, CloseAdmissionRejection, ConfirmedMonthCloseInput,
    execute_confirmed_under_lock,
};
use crate::application::month_close_post::{
    ClosePostCtx, build_cost_closing_input, noop_receipt, persist_deferred_snapshots,
    supersede_prior_run, verify_role_accounts,
};
use crate::domain::coa::BookScope;
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::fx::FxRevalTrigger;
use crate::domain::month_close::deferred_tax::{Pbu18BalanceService, Pbu18ReconciliationInput};
use crate::domain::month_close::precheck::{PrecheckAuditEngine, PrecheckReport};
use crate::domain::month_close::readiness::{
    AggregatedMonthCloseReadiness, ReadinessAggregationInput, aggregate_month_close_readiness,
};
use crate::domain::month_close::stages_ops::{
    evaluate_stage_4_normative_expenses, plan_stage_1a_assets, plan_stage_1b_prepaid_deferred,
    plan_stage_1c_vacation_reserve, plan_stage_1d_avco_true_up, plan_stage_3_doubtful_debt,
    plan_stage_5_6_cost_closing, plan_stage_7_financial_result,
};
use crate::domain::month_close::stages_tax::{
    plan_stage_8_current_tax, plan_stage_11_year_reformation, resolve_period_vat_170_plan,
};
use crate::domain::month_close::{
    CloseRunStatus, CloseStage, MonthCloseFingerprintInput, StageDependencyGuard, gen_close_id,
    month_close_err, period_end_date, quarter_for_period, sum_minor,
};
use crate::domain::settlement::PeriodLockState;
use crate::ports::fx::RunFxRevaluationCommand;
use crate::ports::month_close::{
    CloseRunOutcomeKind, ConfigureMonthClosePolicyCommand, MonthCloseReceipt, MonthCloseRepository,
    MonthCloseRunRecord, RunMonthCloseCommand, SetMonthCloseInputsCommand,
};

/// Immutable admission pinned for every stage, including completion after subscription expiry.
struct ExecutionEntitlementLease {
    epoch: i64,
}

impl ExecutionEntitlementLease {
    fn capture(epoch: Option<i64>) -> Result<Self, ProblemDetails> {
        epoch
            .filter(|v| *v > 0)
            .map(|epoch| Self { epoch })
            .ok_or_else(|| {
                month_close_err(
                    "aifina.license.admission_required",
                    "Month close requires a captured license admission epoch",
                    403,
                )
            })
    }
}

/// Single transactional orchestrator for `MonthCloseDAG` (`Stage 0..11`).
pub struct MonthCloseDagOrchestrator<'a, R> {
    repo: &'a mut R,
}

impl<'a, R: MonthCloseRepository> MonthCloseDagOrchestrator<'a, R> {
    /// Binds a transaction-scoped month-close repository.
    pub fn new(repo: &'a mut R) -> Self {
        Self { repo }
    }

    /// Persists org-level accounting policy elections and verifies that the installed CoA profile
    /// and verified tax pack resolve every required close role and statutory rule on `effective_on`.
    pub async fn configure_policy(
        &mut self,
        cmd: ConfigureMonthClosePolicyCommand,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        cmd.elections.validate()?;
        self.repo
            .save_month_close_elections(&cmd.elections, now_ms)
            .await?;
        let pol = self
            .repo
            .resolve_month_close_policy(BookScope::Rsbu, cmd.effective_on)
            .await?;
        verify_role_accounts(self.repo, BookScope::Rsbu, &pol, cmd.effective_on, now_ms).await?;
        gen_close_id("mcp")
    }

    /// Persists structured stage schedules/inputs for `(book, period)`.
    pub async fn set_inputs(
        &mut self,
        cmd: SetMonthCloseInputsCommand,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        let _ = period_end_date(&cmd.posting_period)?;
        let (bk, pp, sd) = (cmd.book_code, &cmd.posting_period, cmd.stage_data);
        self.repo
            .save_month_close_stage_data(bk, pp, sd, now_ms)
            .await?;
        gen_close_id("mci")
    }

    /// Read-only Stage 0 preflight (`MC-01..MC-36`) producing zero GL writes.
    pub async fn preflight(
        &mut self,
        bk: BookScope,
        pp: &str,
    ) -> Result<PrecheckReport, ProblemDetails> {
        let end = period_end_date(pp)?;
        let pol = self.repo.resolve_month_close_policy(bk, end).await?;
        let b = self.repo.load_month_close_bundle(bk, pp, end).await?;
        let sd = b.stage_data.into_minor_units(b.functional_currency)?;
        Ok(PrecheckAuditEngine::from_sources(
            pp,
            end,
            pol.transit_max_business_days,
            &sd.precheck,
            b.live_precheck,
            &sd.assets,
        ))
    }

    /// Read-only multi-source readiness check (`J05b`): never launches the DAG or approves exceptions.
    pub async fn readiness_readonly(
        &mut self,
        mut input: ReadinessAggregationInput<'_>,
    ) -> Result<AggregatedMonthCloseReadiness, ProblemDetails> {
        if !input.permissions.can_view {
            return Err(month_close_err(
                "aifina.auth.permission_denied",
                "ERR_READINESS_VIEW_DENIED",
                403,
            ));
        }
        let report = self
            .preflight(input.book_code, input.posting_period)
            .await?;
        input.ledger_precheck = report;
        aggregate_month_close_readiness(input)
    }

    /// Executes `MonthCloseDAG` only after re-verifying J03 rights, period lock/epoch,
    /// predecessor, policy version, live multi-source readiness, external import boundary,
    /// and warning acknowledgements under the period lock before any fingerprint fast-return.
    pub async fn execute_confirmed(
        &mut self,
        input: ConfirmedMonthCloseInput<'_>,
        now_ms: i64,
    ) -> Result<CloseAdmissionOutcome, CloseAdmissionRejection> {
        execute_confirmed_under_lock(self.repo, input, now_ms).await
    }

    /// Executes the full idempotent `MonthCloseDAG` inside the caller's admitted TX.
    pub async fn execute(
        &mut self,
        cmd: RunMonthCloseCommand,
        now: i64,
    ) -> Result<MonthCloseReceipt, ProblemDetails> {
        self.execute_inner(cmd, now, true).await
    }

    /// Executes a freshly confirmed `MonthCloseDAG` run, bypassing the legacy fingerprint-only
    /// fast return so changed reconciliation/budget slices or legacy v1 runs are superseded cleanly.
    pub(crate) async fn execute_superseding(
        &mut self,
        cmd: RunMonthCloseCommand,
        now: i64,
    ) -> Result<MonthCloseReceipt, ProblemDetails> {
        self.execute_inner(cmd, now, false).await
    }

    async fn execute_inner(
        &mut self,
        cmd: RunMonthCloseCommand,
        now: i64,
        allow_fp_noop: bool,
    ) -> Result<MonthCloseReceipt, ProblemDetails> {
        let (bk, pp) = (cmd.book_code, cmd.posting_period.as_str());
        if !matches!(bk, BookScope::Rsbu | BookScope::Mgmt) {
            return Err(month_close_err(
                "aifina.ledger.invalid_book_scope",
                "RSBU/MGMT only",
                422,
            ));
        }
        if cmd.is_year_reformation && !pp.ends_with("-12") {
            return Err(month_close_err(
                "aifina.ledger.year_reformation_requires_december",
                "Dec only",
                422,
            ));
        }
        let end = period_end_date(pp)?;
        let pol = self.repo.resolve_month_close_policy(bk, end).await?;
        verify_role_accounts(self.repo, bk, &pol, end, now).await?;
        let lock = self.repo.load_period_lock(bk, pp).await?;
        if matches!(
            lock,
            PeriodLockState::HardClosed | PeriodLockState::BfoApprovedSealed
        ) {
            return Err(month_close_err(
                "aifina.ledger.period_closed",
                format!("ERR_PERIOD_CLOSED: {pp}"),
                409,
            ));
        }

        let prior = self.repo.lock_and_load_active_close_run(bk, pp).await?;
        let b = self.repo.load_month_close_bundle(bk, pp, end).await?;
        let execution_lease = ExecutionEntitlementLease::capture(b.license_admission_epoch)?;
        let license_admission_epoch = execution_lease.epoch;
        if let Some(debt) = b.live_precheck.subledger_debt {
            return Err(debt.refusal());
        }
        let cur = b.functional_currency;
        if let Some(req_cur) = cmd.functional_currency
            && req_cur != cur
        {
            return Err(month_close_err(
                "aifina.ledger.currency_mismatch",
                format!("org functional currency is `{cur}`, caller supplied `{req_cur}`"),
                422,
            ));
        }
        let sub_d = jcs_sha256_hex(&b.stage_data).map_err(|e| {
            month_close_err("aifina.ledger.close_fingerprint_failed", e.to_string(), 500)
        })?;
        let fp = MonthCloseFingerprintInput {
            book_code: bk,
            posting_period: pp.to_owned(),
            is_year_reformation: cmd.is_year_reformation,
            regular_watermark_seq: b.regular_watermark_seq,
            regular_entry_count: b.regular_entry_count,
            quarter_vat_turnover: b.quarter_vat_turnover.clone(),
            pack_sha256: pol.pack_sha256.clone(),
            rule_snapshot_hash: pol.rule_snapshot_hash.clone(),
            coa_profile_sha256: b.coa_profile_sha256.clone(),
            fx_rates_digest: b.fx_rates_digest.clone(),
            payroll_register_digest: b.payroll.register_version_digest.clone(),
            subledger_inputs_digest: sub_d,
        }
        .compute_sha256()?;

        let sd = b.stage_data.into_minor_units(cur)?;
        let pre = PrecheckAuditEngine::from_sources(
            pp,
            end,
            pol.transit_max_business_days,
            &sd.precheck,
            b.live_precheck,
            &sd.assets,
        );
        // Never hide a new blocking precheck obstacle behind a matching financial fingerprint.
        pre.require_passed()?;

        if allow_fp_noop
            && let Some(ref prev) = prior
            && prev.input_fingerprint == fp
        {
            return noop_receipt(prev, fp, cur);
        }

        let vat_plan = resolve_period_vat_170_plan(pp, sd.vat_170.as_ref(), &pol, cur)?;
        let rid = gen_close_id("mcr")?;
        let sup_id = prior.as_ref().map(|r| r.id.clone());
        let mut g = StageDependencyGuard::new(pp);
        let pre_jcs = pre.to_jcs()?;
        let rec = MonthCloseRunRecord {
            id: rid.clone(),
            book_code: bk,
            posting_period: pp.to_owned(),
            is_year_reformation: cmd.is_year_reformation,
            license_admission_epoch,
            input_fingerprint: fp.clone(),
            superseded_run_id: sup_id.clone(),
            precheck_36_report_jcs: pre_jcs.clone(),
            pbu18_rounded_terms_count: 0,
            pbu18_identity_residual_minor: 0,
            status: CloseRunStatus::Running,
            started_at: now,
            completed_at: None,
        };
        self.repo.admit_close_run(&rec).await?;
        self.repo.record_precheck_report(&rid, &pre_jcs).await?;
        g.mark_completed(CloseStage::Stage0Precheck)?;
        self.repo
            .record_stage_completed(&rid, CloseStage::Stage0Precheck)
            .await?;
        pre.require_passed()?;

        let rev_cnt = match sup_id {
            Some(ref pid) => supersede_prior_run(self.repo, bk, end, pid, &rid, now).await?,
            None => 0,
        };
        let mut pc = ClosePostCtx {
            run_id: rid.clone(),
            book: bk,
            period_end: end,
            now_ms: now,
            emitted: Vec::new(),
            slots: HotDimensionSlots {
                party_id: None,
                contract_id: None,
                direction_id: sd.default_direction_id.clone(),
                article_id: sd.default_article_id.clone(),
                open_item_id: None,
            },
        };

        let s1a = plan_stage_1a_assets(&sd.assets, &pol.roles, cur)?;
        pc.post(self.repo, &s1a, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage1aAssets)
            .await?;
        let s1b = plan_stage_1b_prepaid_deferred(&sd.prepaids, &pol.roles, cur)?;
        pc.post(self.repo, &s1b, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage1bPrepaidDeferred)
            .await?;
        if let Some(ref v) = sd.vacation_reserve {
            let s1c = plan_stage_1c_vacation_reserve(v, &pol.roles, cur)?;
            pc.post(self.repo, &s1c, false).await?;
        }
        self.mark_stage(&mut g, &rid, CloseStage::Stage1cVacationReserve)
            .await?;
        if let Some(ref a) = sd.avco_true_up {
            let s1d = plan_stage_1d_avco_true_up(a, &pol.roles, cur)?;
            pc.post(self.repo, &s1d, false).await?;
        }
        self.mark_stage(&mut g, &rid, CloseStage::Stage1dAvcoTrueUp)
            .await?;

        if self.repo.load_fx_config().await?.is_some() {
            let fcmd = RunFxRevaluationCommand {
                book_code: bk,
                trigger: FxRevalTrigger::MonthEndStage2,
                eval_date: end,
                functional_currency: cur,
                close_run_id: Some(rid.clone()),
                source_id: Some(rid.to_string()),
                include_open_items: true,
                spot_targets: sd.fx_spot_targets.clone(),
                rounding: pol.rounding,
            };
            let fx = FxRevaluationService::new(self.repo)
                .run_revaluation(fcmd, now)
                .await?;
            pc.emitted.extend(fx.entry_ids);
        }
        self.mark_stage(&mut g, &rid, CloseStage::Stage2FxRevaluation)
            .await?;

        let p3 = plan_stage_3_doubtful_debt(&sd.doubtful_debts, &pol.roles, cur, pol.rounding)?;
        pc.post(self.repo, &p3, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage3DoubtfulDebt)
            .await?;

        let s4 = evaluate_stage_4_normative_expenses(
            &sd.normative_expenses,
            b.payroll.ytd_fot_minor,
            &pol,
            cur,
        )?;
        pc.post(self.repo, &s4.entries, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage4NormativeExpenses)
            .await?;

        if let Some(fallback_vp) = vat_plan
            && let Some(vi) = sd.vat_170.as_ref()
        {
            let qtr = quarter_for_period(pp)?;
            let vp = match &b.quarter_vat_turnover {
                Some(turnover) => {
                    self.repo
                        .resolve_stage_6v_vat_plan(&qtr, vi, &pol, turnover)
                        .await?
                }
                None => fallback_vp,
            };
            let last = pc.post(self.repo, &vp.entries, false).await?;
            self.repo
                .persist_vat_170_snapshot(&rid, &vp.snapshot, last.as_ref(), now)
                .await?;
            self.mark_stage(&mut g, &rid, CloseStage::Stage6vVatProportion)
                .await?;
        }

        // Load live cost-pool balances (already including Stage 1..4 and Stage 6V non-deductible VAT!).
        let pools = self
            .repo
            .load_cost_pool_ledger_balances(bk, pp, &pol.roles)
            .await?;
        let c_in = build_cost_closing_input(pools, &sd.cost_allocation);
        let cp = plan_stage_5_6_cost_closing(&c_in, 0, 0, end, &pol, cur)?;
        let (s5_e, s6_e): (Vec<_>, Vec<_>) = cp
            .entries
            .into_iter()
            .partition(|e| e.stage == CloseStage::Stage5CostPools);
        pc.post(self.repo, &s5_e, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage5CostPools)
            .await?;
        pc.post(self.repo, &s6_e, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage6AdminSelling)
            .await?;

        // Load live P&L (90.*/91.*), signed PERM_* lines, unclassified diffs, and prior YTD tax from GL.
        let pnl = self
            .repo
            .load_pnl_and_tax_ledger_facts(bk, pp, &pol.roles, pol.special_tax_regime)
            .await?;
        let s7 = plan_stage_7_financial_result(
            pnl.sales_bu_minor,
            pnl.sales_nu_minor,
            pnl.other_bu_minor,
            pnl.other_nu_minor,
            &pol.roles,
            cur,
        )?;
        pc.post(self.repo, &s7, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage7FinancialResult)
            .await?;

        let (ebt_bu, ebt_nu) = (
            sum_minor([pnl.sales_bu_minor, pnl.other_bu_minor])?,
            sum_minor([pnl.sales_nu_minor, pnl.other_nu_minor])?,
        );
        let tp = match self
            .repo
            .resolve_stage_8_current_tax_plan(
                pp,
                &pnl,
                ebt_nu,
                sd.available_loss_carryforward_minor,
                &pol,
                cur,
            )
            .await?
        {
            Some(plan) => plan,
            None => plan_stage_8_current_tax(
                pnl.prior_ytd_tax_base_minor,
                ebt_nu,
                pnl.prior_ytd_current_tax_minor,
                sd.available_loss_carryforward_minor,
                &pol,
                cur,
            )?,
        };
        pc.post(self.repo, &tp.entries, false).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage8CurrentTax)
            .await?;

        let prior_dt = self
            .repo
            .load_prior_deferred_balances(bk, pp)
            .await?
            .unwrap_or_else(|| sd.opening_prior_deferred_balances.clone());
        let recon = Pbu18ReconciliationInput {
            ebt_bu_minor: ebt_bu,
            perm_diff_signed_minor: pnl.perm_diff_signed_minor,
            unclassified_bu_nu_pnl_diff_minor: pnl.unclassified_bu_nu_pnl_diff_minor,
            current_tax_6804_minor: tp.period_current_tax_minor,
            prior_period_tax_pnl99_minor: pnl.prior_period_tax_pnl99_minor,
            stage8_rounded_terms_k: tp.rounded_terms_k,
        };
        let dt =
            Pbu18BalanceService::compute(&sd.deferred_tax_objects, &prior_dt, recon, &pol, cur)?;
        persist_deferred_snapshots(self.repo, &mut pc, pp, &dt).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage9DeferredTax)
            .await?;

        self.repo.ensure_period_soft_closed(bk, pp, now).await?;
        self.mark_stage(&mut g, &rid, CloseStage::Stage10Finalize)
            .await?;

        if cmd.is_year_reformation {
            let ytd_bals = self
                .repo
                .load_year_end_ledger_balances(bk, &pp[..4], &pol.roles)
                .await?;
            let rp = plan_stage_11_year_reformation(pp, &ytd_bals, &pol.roles, cur)?;
            pc.post(self.repo, &rp.entries, true).await?;
            self.mark_stage(&mut g, &rid, CloseStage::Stage11YearReformation)
                .await?;
        }
        self.repo
            .finalize_close_run(
                &rid,
                dt.rounded_terms_count,
                dt.identity_residual_minor,
                now,
            )
            .await?;
        let out = if sup_id.is_some() {
            CloseRunOutcomeKind::SupersededAndReexecuted
        } else {
            CloseRunOutcomeKind::ExecutedFresh
        };
        let res_m = Money::new(dt.identity_residual_minor, cur)
            .map_err(|e| month_close_err("aifina.ledger.overflow", e.to_string(), 500))?;
        Ok(MonthCloseReceipt {
            close_run_id: rid,
            outcome: out,
            input_fingerprint: fp,
            superseded_run_id: sup_id,
            reversed_entry_count: rev_cnt,
            emitted_entry_ids: pc.emitted,
            pbu18_rounded_terms_count: dt.rounded_terms_count,
            pbu18_identity_residual: res_m,
            precheck: pre,
        })
    }

    async fn mark_stage(
        &mut self,
        g: &mut StageDependencyGuard,
        rid: &PrefixedUlid,
        stage: CloseStage,
    ) -> Result<(), ProblemDetails> {
        g.mark_completed(stage)?;
        self.repo.record_stage_completed(rid, stage).await
    }
}
