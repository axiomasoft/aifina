//! Execute spot and month-end revaluations inside the admitted transaction.

mod policy;
mod targets;

use aifina_core::ProblemDetails;

use crate::application::fx_conversion::SpotRevalInput;
use crate::application::fx_posting::{EntryCtx, FactCtx, push_unique};
use crate::domain::coa::{BookScope, FxRevalMode};
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::fx::{
    FxClauseMode, FxRevalTrigger, MultimodeFxValuation, PositionNature, fx_error,
};
use crate::domain::settlement::PeriodLockState;
use crate::ports::fx::{FxRevaluationReceipt, FxValuationRepository, RunFxRevaluationCommand};

/// Application service orchestrating Stage 2 revaluation, settlement FX hooks, and conversions.
pub struct FxRevaluationService<'a, R> {
    pub(crate) repo: &'a mut R,
}

impl<'a, R: FxValuationRepository> FxRevaluationService<'a, R> {
    /// Binds a transaction-scoped FX repository.
    pub fn new(repo: &'a mut R) -> Self {
        Self { repo }
    }

    /// Executes Stage 2 month-end or spot FX revaluation inside the caller's admitted TX.
    pub async fn run_revaluation(
        &mut self,
        cmd: RunFxRevaluationCommand,
        now_ms: i64,
    ) -> Result<FxRevaluationReceipt, ProblemDetails> {
        if !matches!(cmd.book_code, BookScope::Rsbu | BookScope::Mgmt) {
            return Err(fx_error(
                "aifina.ledger.invalid_book_scope",
                "RSBU or MGMT only",
                422,
            ));
        }
        let cfg = self.require_fx_config().await?;
        let d = cmd.eval_date.inner();
        let period = format!("{:04}-{:02}", d.year(), d.month());
        let st = self.repo.load_period_lock(cmd.book_code, &period).await?;
        let soft_ok = cmd.trigger == FxRevalTrigger::MonthEndStage2 && cmd.close_run_id.is_some();
        if st != PeriodLockState::Open && !(soft_ok && st == PeriodLockState::SoftClosed) {
            let msg = format!("ERR_PERIOD_CLOSED: {period}");
            return Err(fx_error("aifina.ledger.period_closed", msg, 409));
        }
        let src = cmd
            .close_run_id
            .as_ref()
            .map(ToString::to_string)
            .or_else(|| cmd.source_id.clone())
            .unwrap_or_else(|| format!("fx:{}:{}", cmd.book_code.as_str(), cmd.eval_date));

        let spot_avs = self.lock_spot_targets(&cmd, now_ms).await?;
        let locked_items = self.lock_open_items(&cmd).await?;

        let mut reversed_count = 0usize;
        if cmd.trigger == FxRevalTrigger::MonthEndStage2 {
            let prior = self
                .repo
                .load_active_stage2_revaluations(cmd.book_code, cmd.eval_date, None)
                .await?;
            if let Some(first) = prior.first() {
                if first.close_run_id == cmd.close_run_id && first.source_id == src {
                    return Ok(FxRevaluationReceipt {
                        entry_id: first
                            .bu_entry_id
                            .clone()
                            .or_else(|| first.nu_entry_id.clone()),
                        close_run_id: cmd.close_run_id,
                        reversed_count: 0,
                        revaluation_ids: prior.iter().map(|r| r.id.clone()).collect(),
                        entry_ids: prior
                            .iter()
                            .flat_map(|r| [r.bu_entry_id.clone(), r.nu_entry_id.clone()])
                            .flatten()
                            .collect(),
                    });
                }
                for fact in prior {
                    let run_id = cmd.close_run_id.clone();
                    self.reverse_fact_with_close_run(
                        &fact,
                        cmd.eval_date,
                        "stage2_rerun_storno",
                        run_id,
                        now_ms,
                    )
                    .await?;
                    reversed_count += 1;
                }
            }
        }

        let (mut reval_ids, mut entry_ids) = (Vec::new(), Vec::new());
        for (t, av) in cmd.spot_targets.iter().zip(&spot_avs) {
            let slots = HotDimensionSlots {
                party_id: t.party_id.clone(),
                contract_id: t.contract_id.clone(),
                direction_id: Some(t.direction_id.clone()),
                article_id: Some(t.article_id.clone()),
                open_item_id: None,
            };
            if let Some((fid, bu, nu)) = self
                .revalue_spot_account(SpotRevalInput {
                    book: cmd.book_code,
                    trigger: cmd.trigger,
                    eval_date: cmd.eval_date,
                    close_run_id: cmd.close_run_id.clone(),
                    source_id: src.clone(),
                    av,
                    f_ccy: t.currency,
                    func_ccy: cmd.functional_currency,
                    slots,
                    policy: &cfg.policy,
                    forced: true,
                    rounding: cmd.rounding,
                    now_ms,
                })
                .await?
            {
                reval_ids.push(fid);
                push_unique(&mut entry_ids, bu, nu);
            }
        }

        if cmd.include_open_items {
            let items = if reversed_count > 0 {
                self.repo
                    .load_open_items_for_reval(cmd.book_code, cmd.eval_date)
                    .await?
            } else {
                locked_items
            };
            for b in items {
                if b.item.currency == cmd.functional_currency
                    || b.item.item_kind.is_advance()
                    || matches!(
                        b.account_version.fx_reval_mode,
                        FxRevalMode::None | FxRevalMode::NonMonetaryHistorical
                    )
                {
                    continue;
                }
                let (_, rule) = self
                    .repo
                    .load_contract_fx_rule(&b.item.contract_id, cmd.eval_date, now_ms)
                    .await?;
                let mode = MultimodeFxValuation::open_item_mode(
                    b.account_version.fx_reval_mode,
                    b.item.fx_settlement_mode,
                    rule.clause_mode,
                );
                if mode == FxRevalMode::ContractDriven
                    && rule.clause_mode == FxClauseMode::FixedRate
                {
                    continue;
                }
                let base_quote = self
                    .load_base_quote_for_rule(
                        b.item.currency,
                        cmd.functional_currency,
                        cmd.eval_date,
                        &rule,
                    )
                    .await?;
                let plan = MultimodeFxValuation::evaluate_period_end(
                    cmd.book_code,
                    mode,
                    b.item.open_amount,
                    b.item.open_bu_base.minor,
                    b.item.open_nu_base.minor,
                    &base_quote,
                    cmd.eval_date,
                    &cfg.policy,
                    Some(&rule),
                    false,
                    cmd.rounding,
                )?;
                if plan.delta_bu_minor == 0 && plan.delta_nu_realized_minor == 0 {
                    continue;
                }
                let slots = HotDimensionSlots {
                    party_id: Some(b.item.party_id.clone()),
                    contract_id: Some(b.item.contract_id.clone()),
                    direction_id: Some(b.direction_id),
                    article_id: Some(b.article_id),
                    open_item_id: Some(b.item.id.clone()),
                };
                let (fid, bu, nu) = self
                    .commit_plan(
                        &EntryCtx {
                            book: cmd.book_code,
                            pos_av: &b.account_version,
                            nature: PositionNature::for_open_item(b.item.item_kind),
                            f_ccy: b.item.currency,
                            func_ccy: cmd.functional_currency,
                            eval_date: cmd.eval_date,
                            slots: &slots,
                            policy: &cfg.policy,
                            now_ms,
                        },
                        &FactCtx {
                            book: cmd.book_code,
                            trigger: cmd.trigger,
                            eval_date: cmd.eval_date,
                            close_run_id: cmd.close_run_id.clone(),
                            source_id: src.clone(),
                            av_id: b.account_version.id.clone(),
                            open_item_id: Some(b.item.id),
                            rule_id: rule.id,
                            quote: &base_quote,
                            foreign: b.item.open_amount,
                            policy: &cfg.policy,
                            now_ms,
                        },
                        &plan,
                    )
                    .await?;
                reval_ids.push(fid);
                push_unique(&mut entry_ids, bu, nu);
            }
        }
        Ok(FxRevaluationReceipt {
            entry_id: entry_ids.first().cloned(),
            close_run_id: cmd.close_run_id,
            reversed_count,
            revaluation_ids: reval_ids,
            entry_ids,
        })
    }
}
