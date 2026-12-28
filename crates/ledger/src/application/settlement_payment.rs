//! Payment settlement orchestration (`Mode 1: direct_on_pay` + advance tail `R > 0`).

use std::collections::BTreeMap;

use aifina_core::{JournalEntryId, Money, PrefixedUlid, ProblemDetails};

use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_commands::{PostSettlementPaymentCommand, SettlementReceipt};
use crate::application::settlement_gl::{
    GlContext, PaymentGlAmounts, build_advance_vat_group, build_payment_group, rsbu_entry_id,
    zero_money,
};
use crate::application::settlement_payment_clearing::{build_payment_open_item, split_measure};
use crate::domain::coa::BookScope;
use crate::domain::settlement::{
    AllocationMode, OpenItem, OpenItemKind, SettlementBatch, SettlementBatchKind, SettlementLeg,
    SettlementMatcher, SettlementScopeKey, SettlementSide, TelescopicVatAllocator,
    invalid_settlement, verify_inv_settle_zero,
};
use crate::ports::settlement::{
    AdvanceVatCoordinatorPort, SettlementRepository, SettlementScopeFilter,
};

pub(crate) struct PaymentFxOverride {
    pub(crate) accounts: crate::domain::settlement::SettlementAccountMap,
    pub(crate) batch_id: PrefixedUlid,
    pub(crate) obligation_amount: Money,
    pub(crate) fx_realized_entry_id: Option<JournalEntryId>,
    pub(crate) fx_reval_entry_ids: Vec<JournalEntryId>,
    pub(crate) settled_slices: BTreeMap<PrefixedUlid, (Money, Money)>,
}

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    /// Posts a payment: Mode 1 (`direct_on_pay`) against open invoices + advance tail `R > 0`.
    pub async fn post_payment(
        &mut self,
        cmd: PostSettlementPaymentCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        self.post_payment_inner(cmd, None, now_ms).await
    }

    pub(crate) async fn post_payment_inner(
        &mut self,
        cmd: PostSettlementPaymentCommand,
        mut fx_ov: Option<PaymentFxOverride>,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        if cmd.amount.minor <= 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_amount",
                "payment amount must be > 0",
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
        let accounts = match &fx_ov {
            Some(ov) => ov.accounts.clone(),
            None => self.require_account_map().await?,
        };

        let (obl_kind, overpay_kind, adv_kind) = match cmd.side {
            SettlementSide::Ar => (
                OpenItemKind::ArInvoice,
                OpenItemKind::ArOverpayment,
                OpenItemKind::ArAdvance,
            ),
            SettlementSide::Ap => (
                OpenItemKind::ApBill,
                OpenItemKind::ApOverpayment,
                OpenItemKind::ApAdvance,
            ),
        };
        let cash_amount = cmd.amount;
        let match_amount = fx_ov.as_ref().map_or(cmd.amount, |o| o.obligation_amount);
        let filter = SettlementScopeFilter {
            book_code: BookScope::Rsbu,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: Some(match_amount.currency),
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let scope = SettlementScopeKey {
            org_id: self.repo.org_id(),
            book_code: BookScope::Rsbu,
            side: cmd.side,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: match_amount.currency,
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let mut replay = if cmd.target_invoice_id.is_none() {
            self.maybe_rewind_affected_batches(&filter, cmd.side, cmd.economic_date, false, now_ms)
                .await?
        } else {
            Default::default()
        };

        let all_items = self.repo.load_scope_open_items(&filter).await?;
        let open_obligations = SettlementMatcher::select_candidates(
            &scope,
            obl_kind,
            &all_items,
            cmd.target_invoice_id.as_ref(),
        )?;

        let mut remaining = match_amount.minor;
        let mut direct_matches: Vec<(&OpenItem, Money)> = Vec::new();
        let mut later_obligations: Vec<&OpenItem> = Vec::new();
        let mut direct_minor: i64 = 0;
        for obl in &open_obligations {
            if obl.economic_date <= cmd.economic_date {
                if remaining > 0 {
                    let take = remaining.min(obl.open_amount.minor);
                    let take_m = Money::new(take, match_amount.currency).map_err(|e| {
                        invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                    })?;
                    replay.consume_direct(&obl.id, take);
                    direct_matches.push((obl, take_m));
                    direct_minor += take;
                    remaining -= take;
                }
            } else {
                later_obligations.push(obl);
            }
        }
        if direct_matches.len() + 1 > usize::from(self.config.max_legs_per_batch) {
            return Err(invalid_settlement(
                "aifina.ledger.max_legs_exceeded",
                "direct_on_pay exceeds max_legs_per_batch",
            ));
        }

        let direct_amount = Money::new(direct_minor, match_amount.currency)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        let advance_amount = Money::new(remaining, match_amount.currency)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        let (direct_base, advance_base) = split_measure(
            direct_amount,
            match_amount,
            cmd.bu_base,
            cmd.functional_currency,
            cmd.rounding,
        )?;
        let (direct_nu, advance_nu) = split_measure(
            direct_amount,
            match_amount,
            cmd.nu_base,
            cmd.functional_currency,
            cmd.rounding,
        )?;

        // Validate advance VAT basis BEFORE any DB write when R > 0.
        let vat_plan = if advance_amount.minor > 0 {
            Some(self.vat.on_advance_opened(
                cmd.side,
                advance_amount,
                cmd.occurred_on,
                cmd.advance_vat_basis.as_ref(),
                &accounts,
            )?)
        } else {
            None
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
        let pay_group = build_payment_group(
            self.repo,
            &gl_ctx,
            cmd.side,
            &accounts,
            PaymentGlAmounts {
                cash_amount,
                direct_amount,
                direct_base,
                advance_amount,
                advance_base,
            },
        )
        .await?;
        let sealed_pay =
            PostingPipeline::commit_posting_group(self.repo, pay_group, now_ms).await?;
        let pay_entry_id = rsbu_entry_id(&sealed_pay)?;

        let zero_vat = zero_money(match_amount.currency)?;
        let mut batch_ids = Vec::new();
        let mut cleared_vat_ids = Vec::new();
        let mut selected_policy = None;
        let mut selected_sheet = None;
        let mut primary_open_item_id = None;
        let mut advance_open_item_id = None;

        if !direct_matches.is_empty() {
            let overpay_id = PrefixedUlid::generate("oit")
                .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
            let overpay_item = build_payment_open_item(
                self.repo.org_id(),
                &cmd,
                overpay_id.clone(),
                overpay_kind,
                pay_entry_id.clone(),
                None,
                direct_amount,
                direct_base,
                direct_nu,
                zero_vat,
                now_ms,
            );
            overpay_item.validate_invariants()?;
            self.repo.insert_open_item(&overpay_item).await?;
            primary_open_item_id = Some(overpay_id.clone());

            let batch_id = match &fx_ov {
                Some(ov) => ov.batch_id.clone(),
                None => PrefixedUlid::generate("sbt")
                    .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
            };
            let expected_legs = u16::try_from(1 + direct_matches.len()).map_err(|_| {
                invalid_settlement("aifina.ledger.max_legs_exceeded", "too many legs")
            })?;
            let batch = SettlementBatch {
                id: batch_id.clone(),
                org_id: self.repo.org_id(),
                book_code: BookScope::Rsbu,
                batch_kind: SettlementBatchKind::Clearing,
                allocation_mode: AllocationMode::DirectOnPay,
                expected_legs,
                reversal_of_batch_id: None,
                clearing_entry_id: pay_entry_id.clone(),
                vat_deduction_entry_id: None,
                fx_realized_entry_id: fx_ov.as_ref().and_then(|o| o.fx_realized_entry_id.clone()),
                write_off_reason: None,
                created_at_ms: now_ms,
            };
            let neg = crate::domain::settlement::neg_money;
            let mut legs = Vec::with_capacity(usize::from(expected_legs));
            legs.push(SettlementLeg {
                id: PrefixedUlid::generate("slg")
                    .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                org_id: self.repo.org_id(),
                batch_id: batch_id.clone(),
                leg_no: 1,
                open_item_id: overpay_id,
                leg_role: overpay_kind.clearing_leg_role(),
                delta_amount: neg(direct_amount)?,
                delta_bu_base: neg(direct_base)?,
                delta_nu_base: neg(direct_nu)?,
                delta_vat: zero_vat,
                created_at_ms: now_ms,
            });
            for (idx, (obl, take_m)) in direct_matches.into_iter().enumerate() {
                let (bu_s, nu_s) = if let Some(pair) = fx_ov
                    .as_ref()
                    .and_then(|o| o.settled_slices.get(&obl.id).copied())
                {
                    pair
                } else {
                    (
                        TelescopicVatAllocator::allocate_measure_slice(
                            take_m,
                            obl.open_amount,
                            obl.open_bu_base,
                            cmd.rounding,
                        )?,
                        TelescopicVatAllocator::allocate_measure_slice(
                            take_m,
                            obl.open_amount,
                            obl.open_nu_base,
                            cmd.rounding,
                        )?,
                    )
                };
                legs.push(SettlementLeg {
                    id: PrefixedUlid::generate("slg")
                        .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                    org_id: self.repo.org_id(),
                    batch_id: batch_id.clone(),
                    leg_no: u16::try_from(idx + 2).unwrap_or(u16::MAX),
                    open_item_id: obl.id.clone(),
                    leg_role: obl_kind.clearing_leg_role(),
                    delta_amount: neg(take_m)?,
                    delta_bu_base: neg(bu_s)?,
                    delta_nu_base: neg(nu_s)?,
                    delta_vat: zero_vat,
                    created_at_ms: now_ms,
                });
            }
            self.repo.insert_settlement_batch(&batch, &legs).await?;
            batch_ids.push(batch_id);
        }

        if let Some(plan) = vat_plan {
            let vat_entry_id = if let Some(delta) = &plan.gl_delta {
                let basis = cmd.advance_vat_basis.as_ref().ok_or_else(|| {
                    invalid_settlement(
                        "aifina.ledger.missing_advance_vat_basis",
                        "taxable advance requires its pinned rate",
                    )
                })?;
                let base_vat = crate::domain::coa::AccountPolicyValidator::allocate_monetary_share(
                    advance_base,
                    basis.rate,
                    basis.rounding,
                )?;
                let vg = build_advance_vat_group(self.repo, &gl_ctx, delta, base_vat, None).await?;
                let sealed_v = PostingPipeline::commit_posting_group(self.repo, vg, now_ms).await?;
                Some(rsbu_entry_id(&sealed_v)?)
            } else {
                None
            };
            let expected_vat_sub = match cmd.side {
                SettlementSide::Ar => accounts.statutory_ar_advance_vat_code.as_str(),
                SettlementSide::Ap => accounts.statutory_ap_advance_vat_code.as_str(),
            };
            let basis = cmd.advance_vat_basis.as_ref();
            let adv_id = PrefixedUlid::generate("oit")
                .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
            let mut adv_item = build_payment_open_item(
                self.repo.org_id(),
                &cmd,
                adv_id.clone(),
                adv_kind,
                pay_entry_id.clone(),
                vat_entry_id,
                advance_amount,
                advance_base,
                advance_nu,
                plan.vat_amount,
                now_ms,
            );
            if fx_ov.is_some() {
                adv_item.fx_settlement_mode =
                    crate::domain::settlement::FxSettlementMode::AdvanceHistoricalLocked;
            }
            adv_item.vat_rate_code = basis.and_then(|b| b.rate_code.clone());
            adv_item.vat_rate_num = basis.map(|b| b.rate.num());
            adv_item.vat_rate_den = basis.map(|b| b.rate.den());
            adv_item.vat_rounding_mode = basis.map(|b| b.rounding);
            adv_item.vat_subaccount_code =
                (plan.vat_amount.minor > 0).then(|| expected_vat_sub.to_owned());
            adv_item.advance_vat_invoice_id = basis.and_then(|b| b.advance_vat_invoice_id.clone());
            adv_item.validate_invariants()?;
            self.repo.insert_open_item(&adv_item).await?;
            if primary_open_item_id.is_none() {
                primary_open_item_id = Some(adv_id.clone());
            }
            advance_open_item_id = Some(adv_id);

            if !replay.rewound {
                self.clear_later_obligations_from_advance(
                    &mut adv_item,
                    &later_obligations,
                    &gl_ctx,
                    cmd.side,
                    obl_kind,
                    adv_kind,
                    &accounts,
                    cmd.rounding,
                    now_ms,
                    &mut batch_ids,
                    &mut cleared_vat_ids,
                )
                .await?;
            }
        }

        if replay.rewound {
            self.replay_open_scope_chronologically(
                &filter,
                &scope,
                cmd.side,
                &accounts,
                &gl_ctx,
                None,
                None,
                cmd.rounding,
                now_ms,
                &mut batch_ids,
                &mut cleared_vat_ids,
                &mut selected_policy,
                &mut selected_sheet,
                &mut replay,
            )
            .await?;
        }

        let reloaded = self.repo.load_scope_open_items(&filter).await?;
        verify_inv_settle_zero(&reloaded)?;

        Ok(SettlementReceipt {
            entry_id: pay_entry_id,
            posting_group_id: sealed_pay.id,
            open_item_id: primary_open_item_id,
            advance_open_item_id,
            batch_ids,
            cleared_advance_vat_invoice_ids: cleared_vat_ids,
            reclass_policy: selected_policy,
            vat_sheet_kind: selected_sheet,
            fx_reval_entry_ids: fx_ov
                .take()
                .map(|o| o.fx_reval_entry_ids)
                .unwrap_or_default(),
        })
    }
}
