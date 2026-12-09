//! Multi-mode FX revaluation Stage 2, settlement FX hook, and WORM fact reversal service.

use aifina_core::{BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails};

use crate::application::fx_conversion::SpotRevalInput;
use crate::application::fx_posting::{EntryCtx, FactCtx, push_unique};
use crate::application::settlement_gl::resolve_code;
use crate::domain::coa::{AccountVersion, BookScope, FxRevalMode};
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::fx::{
    ContractFxRule, ContractUeCalculator, ExchangeQuote, FxClauseMode, FxRevalTrigger,
    MultimodeFxValuation, PositionNature, fx_error, gen_fx_id,
};
use crate::domain::settlement::{
    ContractAdvisoryLock, ContractLockKey, FxSettlementMode, OpenItem, OpenItemKind,
    PeriodLockState,
};
use crate::ports::fx::{
    ConfigureFxPolicyCommand, FxRevaluationReceipt, FxValuationRepository, PinnedFxConfig,
    RunFxRevaluationCommand, UpsertContractFxRuleCommand,
};

/// Indices of `(account code, currency)` lock keys in canonical byte order, duplicates dropped.
/// Every transaction that takes several spot-account locks must use this order.
fn spot_lock_order(keys: &[(&str, &str)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&a, &b| {
        (keys[a].0.as_bytes(), keys[a].1.as_bytes())
            .cmp(&(keys[b].0.as_bytes(), keys[b].1.as_bytes()))
    });
    order.dedup_by(|a, b| keys[*a] == keys[*b]);
    order
}

/// Application service orchestrating Stage 2 revaluation, settlement FX hooks, and conversions.
pub struct FxRevaluationService<'a, R> {
    pub(crate) repo: &'a mut R,
}

impl<'a, R: FxValuationRepository> FxRevaluationService<'a, R> {
    /// Binds a transaction-scoped FX repository.
    pub fn new(repo: &'a mut R) -> Self {
        Self { repo }
    }

    /// Validates and persists the org's pinned FX policy and FX/UE CoA bindings.
    pub async fn configure_policy(
        &mut self,
        cmd: ConfigureFxPolicyCommand,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        cmd.config.policy.validate()?;
        let (p, a) = (&cmd.config.policy, &cmd.config.accounts);
        let rsbu = [
            &p.fx_gain_account_code,
            &p.fx_loss_account_code,
            &p.oci_equity_account_code,
            &p.fx_transit_account_code,
            &a.fx_cash_code,
            &a.fx_ar_code,
            &a.fx_ar_advance_code,
            &a.fx_ap_code,
            &a.fx_ap_advance_code,
            &a.ue_ar_code,
            &a.ue_ar_advance_code,
            &a.ue_ap_code,
            &a.ue_ap_advance_code,
        ];
        let mgmt = [
            &p.mgmt_fx_gain_account_code,
            &p.mgmt_fx_loss_account_code,
            &p.mgmt_fx_transit_account_code,
        ];
        for (book, code) in rsbu
            .into_iter()
            .map(|c| (BookScope::Rsbu, c))
            .chain(mgmt.into_iter().map(|c| (BookScope::Mgmt, c)))
        {
            if !resolve_code(self.repo, book, code, cmd.effective_on, now_ms)
                .await?
                .is_postable
            {
                return Err(fx_error(
                    "aifina.ledger.invalid_fx_policy",
                    format!("non-postable `{code}`"),
                    422,
                ));
            }
        }
        self.repo.save_fx_config(&cmd.config, now_ms).await?;
        gen_fx_id("fxp")
    }

    /// Validates and persists a versioned contractual FX rule (`fin_contract_fx_rule`).
    pub async fn upsert_contract_rule(
        &mut self,
        cmd: UpsertContractFxRuleCommand,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        cmd.rule.validate()?;
        self.repo.save_contract_fx_rule(&cmd.rule, now_ms).await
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

        let mut spot_avs = Vec::with_capacity(cmd.spot_targets.len());
        for t in &cmd.spot_targets {
            let av = resolve_code(
                self.repo,
                cmd.book_code,
                &t.account_code,
                cmd.eval_date,
                now_ms,
            )
            .await?;
            if av.fx_reval_mode == FxRevalMode::NonMonetaryHistorical {
                return Err(fx_error(
                    "aifina.ledger.non_monetary_reval_forbidden",
                    "ERR_NON_MONETARY_REVAL_FORBIDDEN",
                    422,
                ));
            }
            spot_avs.push(av);
        }
        // Lock all spot accounts in one canonical order before touching any balance. Two runs
        // naming the same accounts in different orders would otherwise take the locks crosswise
        // and deadlock.
        let lock_keys: Vec<(&str, &str)> = cmd
            .spot_targets
            .iter()
            .zip(&spot_avs)
            .map(|(t, av)| (av.code.as_str(), t.currency.as_str()))
            .collect();
        for idx in spot_lock_order(&lock_keys) {
            let (t, av) = (&cmd.spot_targets[idx], &spot_avs[idx]);
            self.repo
                .lock_spot_account(cmd.book_code, &av.code, t.currency)
                .await?;
        }
        for (t, av) in cmd.spot_targets.iter().zip(&spot_avs) {
            self.repo
                .load_spot_account_balance(cmd.book_code, &av.code, t.currency, cmd.eval_date)
                .await?
                .validate_functional_currency(cmd.functional_currency, &av.code)?;
        }

        let mut locked_items = Vec::new();
        if cmd.include_open_items {
            let pre = self
                .repo
                .load_open_items_for_reval(cmd.book_code, cmd.eval_date)
                .await?;
            let keys: Vec<_> = pre
                .iter()
                .map(|b| ContractLockKey {
                    org_id: b.item.org_id.clone(),
                    party_id: b.item.party_id.clone(),
                    contract_id: b.item.contract_id.clone(),
                })
                .collect();
            if !keys.is_empty() {
                self.repo
                    .lock_contracts(&ContractAdvisoryLock::ordered_keys(&keys))
                    .await?;
            }
            locked_items = self
                .repo
                .load_open_items_for_reval(cmd.book_code, cmd.eval_date)
                .await?;
            for b in &locked_items {
                if b.item.item_kind.is_advance()
                    || matches!(
                        b.account_version.fx_reval_mode,
                        FxRevalMode::None | FxRevalMode::NonMonetaryHistorical
                    )
                {
                    continue;
                }
                if b.item.open_bu_base.currency != cmd.functional_currency
                    || b.item.open_nu_base.currency != cmd.functional_currency
                {
                    return Err(fx_error(
                        "aifina.ledger.functional_currency_mismatch",
                        format!(
                            "open item `{}` carried in `{}`/`{}`, cannot revalue into `{}`",
                            b.item.id,
                            b.item.open_bu_base.currency,
                            b.item.open_nu_base.currency,
                            cmd.functional_currency
                        ),
                        422,
                    ));
                }
            }
        }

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
                let mode = effective_mode(&b.account_version, &b.item, &rule);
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
                            nature: item_nature(b.item.item_kind),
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

    pub(crate) async fn require_fx_config(&mut self) -> Result<PinnedFxConfig, ProblemDetails> {
        self.repo.load_fx_config().await?.ok_or_else(|| {
            fx_error(
                "aifina.ledger.missing_fx_policy",
                "ERR_MISSING_FX_POLICY",
                422,
            )
        })
    }

    /// Loads the unadjusted base quote (shifted date or fixed rate) before clause modifiers.
    pub(crate) async fn load_base_quote_for_rule(
        &mut self,
        from: CurrencyCode,
        to: CurrencyCode,
        eval_date: BusinessDate,
        rule: &ContractFxRule,
    ) -> Result<ExchangeQuote, ProblemDetails> {
        if rule.clause_mode == FxClauseMode::FixedRate {
            rule.validate()?;
            return Ok(ExchangeQuote {
                rate_ref: format!("fixed:{}", rule.contract_id),
                currency_from: from,
                currency_to: to,
                rate_date: eval_date,
                rate_nano: rule.fixed_rate_nano.unwrap_or(0),
                unit_scale: 1,
                e_fx: self.repo.load_currency_exponent(from).await?,
                e_func: self.repo.load_currency_exponent(to).await?,
                source: "CONTRACT_FIXED".into(),
            });
        }
        let lookup = ContractUeCalculator::quote_lookup_date(eval_date, rule.rate_date_shift_days)?;
        self.repo.load_exchange_quote(from, to, lookup).await
    }

    /// Resolves effective quote applying any contractual FX clause exactly once.
    pub(crate) async fn resolve_quote_for_rule(
        &mut self,
        from: CurrencyCode,
        to: CurrencyCode,
        eval_date: BusinessDate,
        rule: &ContractFxRule,
    ) -> Result<ExchangeQuote, ProblemDetails> {
        let base = self
            .load_base_quote_for_rule(from, to, eval_date, rule)
            .await?;
        MultimodeFxValuation::effective_quote(&base, Some(rule))
    }
}

pub(crate) fn item_nature(k: OpenItemKind) -> PositionNature {
    match k {
        OpenItemKind::ArInvoice
        | OpenItemKind::ApAdvance
        | OpenItemKind::ApDebitMemo
        | OpenItemKind::ApOverpayment => PositionNature::Asset,
        OpenItemKind::ApBill
        | OpenItemKind::ArAdvance
        | OpenItemKind::ArCreditMemo
        | OpenItemKind::ArOverpayment => PositionNature::Liability,
    }
}

pub(crate) fn effective_mode(
    av: &AccountVersion,
    item: &OpenItem,
    rule: &ContractFxRule,
) -> FxRevalMode {
    if item.fx_settlement_mode == FxSettlementMode::UeContractRate {
        FxRevalMode::ContractDriven
    } else if av.fx_reval_mode == FxRevalMode::ContractDriven
        && rule.clause_mode == FxClauseMode::None
    {
        FxRevalMode::None
    } else {
        av.fx_reval_mode
    }
}

#[cfg(test)]
mod lock_order_tests {
    use super::spot_lock_order;

    #[test]
    fn spot_locks_are_taken_in_one_order_whatever_the_request_order() {
        let a = [("60.01", "USD"), ("52", "EUR"), ("60.01", "EUR")];
        let b = [("60.01", "EUR"), ("60.01", "USD"), ("52", "EUR")];
        let sorted = |keys: &[(&str, &str)]| -> Vec<(String, String)> {
            spot_lock_order(keys)
                .into_iter()
                .map(|i| (keys[i].0.to_owned(), keys[i].1.to_owned()))
                .collect()
        };
        assert_eq!(sorted(&a), sorted(&b));
        assert_eq!(sorted(&a)[0].0, "52");
    }

    #[test]
    fn a_repeated_account_is_locked_once() {
        let keys = [("52", "USD"), ("52", "USD"), ("51", "USD")];
        assert_eq!(spot_lock_order(&keys).len(), 2);
    }
}
