//! Core `SettlementAllocationEngine` orchestrator (`post_invoice` & `post_payment`).

use std::collections::BTreeMap;

use aifina_core::{PartyId, PrefixedUlid, ProblemDetails};

use crate::application::intern_dimension_set::{Blake3DimensionSetService, DimensionSetConfig};
use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_commands::{
    PostSettlementInvoiceCommand, SettlementConfig, SettlementReceipt,
};
use crate::application::settlement_gl::{
    GlContext, build_two_leg_group, rsbu_entry_id, zero_money,
};
use crate::domain::coa::BookScope;
use crate::domain::dimensions::ExtraDimTypeCode;
use crate::domain::settlement::{
    ContractAdvisoryLock, ContractLockKey, OpenItem, OpenItemKind, OpenItemStatus,
    PinnedAdvanceVatCoordinator, SettlementAccountMap, SettlementScopeKey, SettlementSide,
    invalid_settlement, verify_inv_settle_zero,
};
use crate::ports::settlement::{
    AdvanceVatCoordinatorPort, SettlementRepository, SettlementScopeFilter,
};

/// Core settlement clearing orchestrator operating inside the caller's admitted transaction.
pub struct SettlementAllocationEngine<'a, R, V = PinnedAdvanceVatCoordinator> {
    pub(super) repo: &'a mut R,
    pub(super) vat: &'a V,
    pub(super) config: SettlementConfig,
}

impl<'a, R: SettlementRepository, V: AdvanceVatCoordinatorPort>
    SettlementAllocationEngine<'a, R, V>
{
    /// Binds a transaction-scoped repository, advance VAT coordinator, and validated config.
    pub fn new(repo: &'a mut R, vat: &'a V, config: SettlementConfig) -> Self {
        Self { repo, vat, config }
    }

    pub(super) async fn intern_extra_dims(
        &mut self,
        extra: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
        now_ms: i64,
    ) -> Result<Option<PrefixedUlid>, ProblemDetails> {
        if extra.is_empty() {
            return Ok(None);
        }
        let ctx = self.repo.tenant_ctx().clone();
        let cfg = DimensionSetConfig::new(16)?;
        let mut svc = Blake3DimensionSetService::new(self.repo, cfg);
        let interned = svc.intern_dimension_set(&ctx, extra, now_ms).await?;
        Ok(interned.map(|i| i.dimension_set_id))
    }

    pub(super) async fn lock_single_contract(
        &mut self,
        party_id: &PartyId,
        contract_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        let key = ContractLockKey {
            org_id: self.repo.org_id(),
            party_id: party_id.clone(),
            contract_id: contract_id.clone(),
        };
        let ordered = ContractAdvisoryLock::ordered_keys(&[key]);
        self.repo.lock_contracts(&ordered).await
    }

    /// Posts an invoice/bill and clears eligible open advances via `clearing_entry` or `retro_reclass`.
    pub async fn post_invoice(
        &mut self,
        cmd: PostSettlementInvoiceCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        self.post_invoice_inner(cmd, None, now_ms).await
    }

    pub(crate) async fn post_invoice_inner(
        &mut self,
        cmd: PostSettlementInvoiceCommand,
        accounts_override: Option<SettlementAccountMap>,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        if cmd.amount.minor <= 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_amount",
                "invoice amount must be > 0",
            ));
        }
        if cmd.bu_base.currency != cmd.functional_currency
            || cmd.nu_base.currency != cmd.functional_currency
        {
            return Err(invalid_settlement(
                "aifina.ledger.currency_mismatch",
                "base currency mismatch",
            ));
        }
        self.repo
            .verify_scope_ownership(
                &cmd.party_id,
                &cmd.contract_id,
                cmd.agency_principal_party_id.as_ref(),
            )
            .await?;
        let dim_set_id = self.intern_extra_dims(&cmd.extra_dims, now_ms).await?;
        self.lock_single_contract(&cmd.party_id, &cmd.contract_id)
            .await?;
        let accounts = match accounts_override {
            Some(a) => a,
            None => self.require_account_map().await?,
        };

        let filter = SettlementScopeFilter {
            book_code: BookScope::Rsbu,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: Some(cmd.amount.currency),
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let mut replay = if cmd.target_advance_id.is_none() {
            self.maybe_rewind_affected_batches(&filter, cmd.side, cmd.economic_date, true, now_ms)
                .await?
        } else {
            Default::default()
        };

        let (stat_dr, stat_cr, mgmt_dr, mgmt_cr, item_kind) = match cmd.side {
            SettlementSide::Ar => (
                accounts.statutory_ar_code.as_str(),
                accounts.statutory_revenue_code.as_str(),
                accounts.mgmt_ar_code.as_str(),
                accounts.mgmt_revenue_code.as_str(),
                OpenItemKind::ArInvoice,
            ),
            SettlementSide::Ap => (
                accounts.statutory_expense_code.as_str(),
                accounts.statutory_ap_code.as_str(),
                accounts.mgmt_expense_code.as_str(),
                accounts.mgmt_ap_code.as_str(),
                OpenItemKind::ApBill,
            ),
        };
        let gl_ctx = GlContext {
            document_id: Some(cmd.document_id.clone()),
            economic_date: cmd.economic_date,
            occurred_on: cmd.occurred_on,
            functional_currency: cmd.functional_currency,
            party_id: &cmd.party_id,
            contract_id: &cmd.contract_id,
            direction_id: &cmd.direction_id,
            article_id: &cmd.article_id,
            extra_dims: &cmd.extra_dims,
            dimension_set_id: dim_set_id.as_ref(),
            now_ms,
        };
        let inv_group = build_two_leg_group(
            self.repo,
            &gl_ctx,
            stat_dr,
            stat_cr,
            mgmt_dr,
            mgmt_cr,
            cmd.amount,
            cmd.bu_base,
            None,
            None,
            None,
        )
        .await?;
        let sealed_inv =
            PostingPipeline::commit_posting_group(self.repo, inv_group, now_ms).await?;
        let inv_entry_id = rsbu_entry_id(&sealed_inv)?;
        let zero_vat = zero_money(cmd.amount.currency)?;

        let inv_item = OpenItem {
            id: PrefixedUlid::generate("oit")
                .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
            org_id: self.repo.org_id(),
            book_code: BookScope::Rsbu,
            item_kind,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
            source_document_id: cmd.document_id.clone(),
            source_entry_id: inv_entry_id.clone(),
            vat_entry_id: None,
            economic_date: cmd.economic_date,
            currency: cmd.amount.currency,
            fx_settlement_mode: cmd.fx_settlement_mode,
            orig_amount: cmd.amount,
            open_amount: cmd.amount,
            orig_bu_base: cmd.bu_base,
            open_bu_base: cmd.bu_base,
            orig_nu_base: cmd.nu_base,
            open_nu_base: cmd.nu_base,
            vat_rate_code: None,
            vat_rate_num: None,
            vat_rate_den: None,
            vat_rounding_mode: None,
            vat_subaccount_code: None,
            orig_vat: zero_vat,
            open_vat: zero_vat,
            advance_vat_invoice_id: None,
            status: OpenItemStatus::Open,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        inv_item.validate_invariants()?;
        self.repo.insert_open_item(&inv_item).await?;

        let scope = SettlementScopeKey::from_item(&inv_item);
        let mut batch_ids = Vec::new();
        let mut cleared_vat_ids = Vec::new();
        let mut selected_policy = None;
        let mut selected_sheet = None;

        self.replay_open_scope_chronologically(
            &filter,
            &scope,
            cmd.side,
            &accounts,
            &gl_ctx,
            Some(&inv_item.id),
            cmd.target_advance_id.as_ref(),
            cmd.rounding,
            now_ms,
            &mut batch_ids,
            &mut cleared_vat_ids,
            &mut selected_policy,
            &mut selected_sheet,
            &mut replay,
        )
        .await?;

        let reloaded = self.repo.load_scope_open_items(&filter).await?;
        verify_inv_settle_zero(&reloaded)?;

        Ok(SettlementReceipt {
            entry_id: inv_entry_id,
            posting_group_id: sealed_inv.id,
            open_item_id: Some(inv_item.id),
            advance_open_item_id: None,
            batch_ids,
            cleared_advance_vat_invoice_ids: cleared_vat_ids,
            reclass_policy: selected_policy,
            vat_sheet_kind: selected_sheet,
            fx_reval_entry_ids: Vec::new(),
        })
    }
}

pub(crate) fn apply_fx_accounts(
    base: &crate::domain::settlement::SettlementAccountMap,
    fx: &crate::ports::fx::PinnedFxConfig,
    is_ue: bool,
) -> crate::domain::settlement::SettlementAccountMap {
    let mut out = base.clone();
    if is_ue {
        out.statutory_ar_code = fx.accounts.ue_ar_code.clone();
        out.statutory_ar_advance_code = fx.accounts.ue_ar_advance_code.clone();
        out.statutory_ap_code = fx.accounts.ue_ap_code.clone();
        out.statutory_ap_advance_code = fx.accounts.ue_ap_advance_code.clone();
    } else {
        out.statutory_cash_code = fx.accounts.fx_cash_code.clone();
        out.statutory_ar_code = fx.accounts.fx_ar_code.clone();
        out.statutory_ar_advance_code = fx.accounts.fx_ar_advance_code.clone();
        out.statutory_ap_code = fx.accounts.fx_ap_code.clone();
        out.statutory_ap_advance_code = fx.accounts.fx_ap_advance_code.clone();
    }
    out
}

impl<R: crate::ports::fx::FxValuationRepository, V: AdvanceVatCoordinatorPort>
    SettlementAllocationEngine<'_, R, V>
{
    /// FX-aware invoice posting: locks historical prior advances into `B_ship`
    /// and posts to profile-validated FX/UE settlement accounts.
    pub async fn post_invoice_with_fx(
        &mut self,
        mut cmd: PostSettlementInvoiceCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        use crate::application::fx_revaluation::FxRevaluationService;
        use crate::domain::settlement::{
            FxSettlementMode, SettlementMatcher, TelescopicVatAllocator,
        };
        if cmd.amount.currency == cmd.functional_currency
            && cmd.fx_settlement_mode == FxSettlementMode::None
        {
            return self.post_invoice(cmd, now_ms).await;
        }
        let fx_cfg = match self.repo.load_fx_config().await? {
            Some(c) => c,
            None if cmd.fx_settlement_mode != FxSettlementMode::UeContractRate => {
                return self.post_invoice(cmd, now_ms).await;
            }
            None => {
                return Err(crate::domain::fx::fx_error(
                    "aifina.ledger.missing_fx_policy",
                    "ERR_MISSING_FX_POLICY",
                    422,
                ));
            }
        };
        self.repo
            .verify_scope_ownership(
                &cmd.party_id,
                &cmd.contract_id,
                cmd.agency_principal_party_id.as_ref(),
            )
            .await?;
        self.lock_single_contract(&cmd.party_id, &cmd.contract_id)
            .await?;
        let is_ue = cmd.fx_settlement_mode == FxSettlementMode::UeContractRate;
        let accounts = apply_fx_accounts(&self.require_account_map().await?, &fx_cfg, is_ue);
        let filter = SettlementScopeFilter {
            book_code: BookScope::Rsbu,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: Some(cmd.amount.currency),
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let adv_kind = match cmd.side {
            SettlementSide::Ar => OpenItemKind::ArAdvance,
            SettlementSide::Ap => OpenItemKind::ApAdvance,
        };
        let scope = SettlementScopeKey {
            org_id: self.repo.org_id(),
            book_code: BookScope::Rsbu,
            side: cmd.side,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: cmd.amount.currency,
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let all_items = self.repo.load_scope_open_items(&filter).await?;
        let prior_advs = SettlementMatcher::select_candidates(
            &scope,
            adv_kind,
            &all_items,
            cmd.target_advance_id.as_ref(),
        )?;
        let (mut rem, mut hist_bu, mut hist_nu) = (cmd.amount.minor, 0_i64, 0_i64);
        for adv in prior_advs {
            if adv.economic_date <= cmd.economic_date && rem > 0 {
                let take = rem.min(adv.open_amount.minor);
                let take_m = aifina_core::Money::new(take, cmd.amount.currency).map_err(|e| {
                    invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                })?;
                hist_bu += TelescopicVatAllocator::allocate_measure_slice(
                    take_m,
                    adv.open_amount,
                    adv.open_bu_base,
                    cmd.rounding,
                )?
                .minor;
                hist_nu += TelescopicVatAllocator::allocate_measure_slice(
                    take_m,
                    adv.open_amount,
                    adv.open_nu_base,
                    cmd.rounding,
                )?
                .minor;
                rem -= take;
            }
        }
        let (_, rule) = self
            .repo
            .load_contract_fx_rule(&cmd.contract_id, cmd.economic_date, now_ms)
            .await?;
        let quote = FxRevaluationService::new(self.repo)
            .resolve_quote_for_rule(
                cmd.amount.currency,
                cmd.functional_currency,
                cmd.economic_date,
                &rule,
            )
            .await?;
        let uncov = if rem > 0 {
            crate::domain::fx::FxRateResolver::convert_money_to_base(
                aifina_core::Money::new(rem, cmd.amount.currency).map_err(|e| {
                    invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                })?,
                &quote,
                cmd.rounding,
            )?
            .minor
        } else {
            0
        };
        cmd.bu_base = aifina_core::Money::new(hist_bu + uncov, cmd.functional_currency)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        cmd.nu_base = aifina_core::Money::new(hist_nu + uncov, cmd.functional_currency)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        self.post_invoice_inner(cmd, Some(accounts), now_ms).await
    }
}
