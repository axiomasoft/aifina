//! FX & UE aware payment settlement hook delegating core clearing to `post_payment_inner`.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, ProblemDetails, RoundingMode,
};

use crate::application::fx_posting::{EntryCtx, FactCtx};
use crate::application::fx_revaluation::{FxRevaluationService, effective_mode, item_nature};
use crate::application::settlement_allocation_engine::{
    SettlementAllocationEngine, apply_fx_accounts,
};
use crate::application::settlement_commands::{PostSettlementPaymentCommand, SettlementReceipt};
use crate::application::settlement_payment::PaymentFxOverride;
use crate::application::settlement_payment_clearing::split_measure;
use crate::domain::coa::BookScope;
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::fx::{
    ContractUeCalculator, FxRateResolver, FxRevalTrigger, MultimodeFxValuation, RevalPlan,
};
use crate::domain::settlement::{
    FxSettlementMode, OpenItem, OpenItemKind, SettlementMatcher, SettlementScopeKey,
    SettlementSide, invalid_settlement,
};
use crate::ports::fx::FxValuationRepository;
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementScopeFilter};

impl<R: FxValuationRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    /// FX & UE aware payment posting: revalues open obligations under contract lock before clearing.
    pub async fn post_payment_with_fx(
        &mut self,
        mut cmd: PostSettlementPaymentCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        if cmd.amount.minor <= 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_amount",
                "payment amount must be > 0",
            ));
        }
        self.repo
            .verify_scope_ownership(
                &cmd.party_id,
                &cmd.contract_id,
                cmd.agency_principal_party_id.as_ref(),
            )
            .await?;
        let (contract_ccy, rule) = self
            .repo
            .load_contract_fx_rule(&cmd.contract_id, cmd.economic_date, now_ms)
            .await?;
        if cmd.amount.currency == cmd.functional_currency
            && cmd.fx_settlement_mode == FxSettlementMode::None
            && contract_ccy == cmd.functional_currency
        {
            return self.post_payment(cmd, now_ms).await;
        }
        let fx_cfg = FxRevaluationService::new(self.repo)
            .require_fx_config()
            .await?;
        self.lock_single_contract(&cmd.party_id, &cmd.contract_id)
            .await?;
        let is_ue = (contract_ccy != cmd.functional_currency
            && cmd.amount.currency == cmd.functional_currency)
            || cmd.fx_settlement_mode == FxSettlementMode::UeContractRate;
        let obl_ccy = if is_ue {
            contract_ccy
        } else {
            cmd.amount.currency
        };
        let accounts = apply_fx_accounts(&self.require_account_map().await?, &fx_cfg, is_ue);
        let quote = FxRevaluationService::new(self.repo)
            .resolve_quote_for_rule(obl_ccy, cmd.functional_currency, cmd.economic_date, &rule)
            .await?;
        let obl_kind = match cmd.side {
            SettlementSide::Ar => OpenItemKind::ArInvoice,
            SettlementSide::Ap => OpenItemKind::ApBill,
        };
        let filter = SettlementScopeFilter {
            book_code: BookScope::Rsbu,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: Some(obl_ccy),
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let scope = SettlementScopeKey {
            org_id: self.repo.org_id(),
            book_code: BookScope::Rsbu,
            side: cmd.side,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: obl_ccy,
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let all_items = self.repo.load_scope_open_items(&filter).await?;
        let open_obls = SettlementMatcher::select_candidates(
            &scope,
            obl_kind,
            &all_items,
            cmd.target_invoice_id.as_ref(),
        )?;
        let (pay_in_obl, total_base) = if is_ue {
            let eligible_minor: i64 = open_obls
                .iter()
                .filter(|o| o.economic_date <= cmd.economic_date)
                .map(|o| o.open_amount.minor)
                .sum();
            let open_hint = (eligible_minor > 0)
                .then(|| Money::new(eligible_minor, obl_ccy))
                .transpose()
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            (
                ContractUeCalculator::convert_payment_to_ue(
                    cmd.amount,
                    &quote,
                    open_hint,
                    cmd.is_final_payment,
                    cmd.rounding,
                )?,
                cmd.amount,
            )
        } else {
            (
                cmd.amount,
                FxRateResolver::convert_money_to_base(cmd.amount, &quote, cmd.rounding)?,
            )
        };
        let (mut rem, mut direct_matches) = (pay_in_obl.minor, Vec::new());
        for obl in &open_obls {
            if obl.economic_date <= cmd.economic_date && rem > 0 {
                let take = rem.min(obl.open_amount.minor);
                direct_matches.push((
                    *obl,
                    Money::new(take, obl_ccy).map_err(|e| {
                        invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                    })?,
                ));
                rem -= take;
            }
        }
        let batch_id = PrefixedUlid::generate("sbt")
            .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
        let (mut primary_fx, mut fx_ids, mut slices) = (None, Vec::new(), BTreeMap::new());
        let direct_minor: i64 = direct_matches.iter().map(|(_, m)| m.minor).sum();
        let (direct_base, _) = split_measure(
            Money::new(direct_minor, obl_ccy)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?,
            pay_in_obl,
            total_base,
            cmd.functional_currency,
            cmd.rounding,
        )?;
        let base_shares = if !direct_matches.is_empty() && direct_base.minor > 0 {
            let weights: Vec<(&str, i128)> = direct_matches
                .iter()
                .map(|(obl, m)| (obl.id.as_str(), i128::from(m.minor)))
                .collect();
            Some(
                crate::domain::settlement::TelescopicVatAllocator::allocate_batch_shares(
                    direct_base,
                    &weights,
                )?,
            )
        } else {
            None
        };
        let multi_match = direct_matches.len() > 1;
        for (obl, take_m) in direct_matches {
            let pay_ov = if is_ue || multi_match {
                base_shares
                    .as_ref()
                    .and_then(|shares| shares.get(obl.id.as_str()).copied())
            } else {
                None
            };
            let (plan, fx_eid) = FxRevaluationService::new(self.repo)
                .revalue_for_settlement(
                    obl,
                    take_m,
                    cmd.economic_date,
                    cmd.functional_currency,
                    format!("settle:{batch_id}"),
                    pay_ov,
                    cmd.rounding,
                    now_ms,
                )
                .await?;
            if let Some(eid) = fx_eid {
                if primary_fx.is_none() {
                    primary_fx = Some(eid.clone());
                }
                fx_ids.push(eid);
            }
            let bu_s = Money::new(plan.settled_bu_minor, cmd.functional_currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            let nu_s = Money::new(plan.settled_nu_hist_minor, cmd.functional_currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            slices.insert(obl.id.clone(), (bu_s, nu_s));
        }
        cmd.bu_base = total_base;
        cmd.nu_base = total_base;
        cmd.fx_settlement_mode = if is_ue {
            FxSettlementMode::UeContractRate
        } else {
            FxSettlementMode::MonetarySpot
        };
        let ov = PaymentFxOverride {
            accounts,
            batch_id,
            obligation_amount: pay_in_obl,
            fx_realized_entry_id: primary_fx,
            fx_reval_entry_ids: fx_ids,
            settled_slices: slices,
        };
        self.post_payment_inner(cmd, Some(ov), now_ms).await
    }
}

impl<R: FxValuationRepository> FxRevaluationService<'_, R> {
    #[expect(clippy::too_many_arguments, reason = "internal settlement FX hook")]
    pub(crate) async fn revalue_for_settlement(
        &mut self,
        item: &OpenItem,
        pay_foreign: Money,
        eval_date: BusinessDate,
        func_ccy: CurrencyCode,
        source_id: String,
        pay_override: Option<Money>,
        rounding: RoundingMode,
        now_ms: i64,
    ) -> Result<(RevalPlan, Option<JournalEntryId>), ProblemDetails> {
        let cfg = self.require_fx_config().await?;
        let b = self.repo.load_open_item_basis(item).await?;
        let (_, rule) = self
            .repo
            .load_contract_fx_rule(&item.contract_id, eval_date, now_ms)
            .await?;
        let mode = effective_mode(&b.account_version, item, &rule);
        let base_quote = self
            .load_base_quote_for_rule(item.currency, func_ccy, eval_date, &rule)
            .await?;
        let plan = MultimodeFxValuation::evaluate_settlement(
            item.book_code,
            mode,
            item.open_amount,
            pay_foreign,
            item.open_bu_base,
            item.open_nu_base,
            &base_quote,
            eval_date,
            &cfg.policy,
            Some(&rule),
            pay_override,
            rounding,
        )?;
        let slots = HotDimensionSlots {
            party_id: Some(item.party_id.clone()),
            contract_id: Some(item.contract_id.clone()),
            direction_id: Some(b.direction_id),
            article_id: Some(b.article_id),
            open_item_id: Some(item.id.clone()),
        };
        if plan.delta_bu_minor != 0
            || plan.delta_nu_realized_minor != 0
            || plan.delta_nu_base_minor != 0
        {
            let (_, bu, nu) = self
                .commit_plan(
                    &EntryCtx {
                        book: item.book_code,
                        pos_av: &b.account_version,
                        nature: item_nature(item.item_kind),
                        f_ccy: item.currency,
                        func_ccy,
                        eval_date,
                        slots: &slots,
                        policy: &cfg.policy,
                        now_ms,
                    },
                    &FactCtx {
                        book: item.book_code,
                        trigger: FxRevalTrigger::TxSettlement,
                        eval_date,
                        close_run_id: None,
                        source_id,
                        av_id: b.account_version.id.clone(),
                        open_item_id: Some(item.id.clone()),
                        rule_id: rule.id,
                        quote: &base_quote,
                        foreign: item.open_amount,
                        policy: &cfg.policy,
                        now_ms,
                    },
                    &plan,
                )
                .await?;
            return Ok((plan, bu.or(nu)));
        }
        Ok((plan, None))
    }
}
