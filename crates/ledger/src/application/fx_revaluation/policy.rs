//! Pinned FX policy and contractual quote resolution in the current transaction.

use aifina_core::{BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails};

use super::FxRevaluationService;
use crate::application::settlement_gl::resolve_code;
use crate::domain::coa::BookScope;
use crate::domain::fx::{
    ContractFxRule, ContractUeCalculator, ExchangeQuote, FxClauseMode, MultimodeFxValuation,
    fx_error, gen_fx_id,
};
use crate::ports::fx::{
    ConfigureFxPolicyCommand, FxValuationRepository, PinnedFxConfig, UpsertContractFxRuleCommand,
};

impl<R: FxValuationRepository> FxRevaluationService<'_, R> {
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
