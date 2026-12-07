//! Core `SettlementAllocationEngine` orchestrator (`post_invoice` & `post_payment`).

use std::collections::BTreeMap;

use aifina_core::{Money, PartyId, PrefixedUlid, ProblemDetails};

use crate::application::intern_dimension_set::{Blake3DimensionSetService, DimensionSetConfig};
use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_commands::{
    PostSettlementInvoiceCommand, SettlementConfig, SettlementReceipt,
};
use crate::application::settlement_gl::{
    GlContext, build_advance_vat_group, build_two_leg_group, rsbu_entry_id, zero_money,
};
use crate::domain::coa::BookScope;
use crate::domain::dimensions::ExtraDimTypeCode;
use crate::domain::settlement::{
    AllocationMode, ContractAdvisoryLock, ContractLockKey, OpenItem, OpenItemKind, OpenItemStatus,
    PinnedAdvanceVatCoordinator, SettlementBatch, SettlementBatchKind, SettlementLeg,
    SettlementMatcher, SettlementScopeKey, SettlementSide, TelescopicVatAllocator, VatSheetKind,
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

        let (stat_dr, stat_cr, mgmt_dr, mgmt_cr, item_kind, adv_kind) = match cmd.side {
            SettlementSide::Ar => (
                cmd.accounts.statutory_ar_code.as_str(),
                cmd.accounts.statutory_revenue_code.as_str(),
                cmd.accounts.mgmt_ar_code.as_str(),
                cmd.accounts.mgmt_revenue_code.as_str(),
                OpenItemKind::ArInvoice,
                OpenItemKind::ArAdvance,
            ),
            SettlementSide::Ap => (
                cmd.accounts.statutory_expense_code.as_str(),
                cmd.accounts.statutory_ap_code.as_str(),
                cmd.accounts.mgmt_expense_code.as_str(),
                cmd.accounts.mgmt_ap_code.as_str(),
                OpenItemKind::ApBill,
                OpenItemKind::ApAdvance,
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

        let mut inv_item = OpenItem {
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

        let filter = SettlementScopeFilter {
            book_code: BookScope::Rsbu,
            party_id: cmd.party_id.clone(),
            contract_id: cmd.contract_id.clone(),
            currency: Some(cmd.amount.currency),
            agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        };
        let scope = SettlementScopeKey::from_item(&inv_item);
        let all_items = self.repo.load_scope_open_items(&filter).await?;
        let candidates = SettlementMatcher::select_candidates(
            &scope,
            adv_kind,
            &all_items,
            cmd.target_advance_id.as_ref(),
        )?;

        let mut batch_ids = Vec::new();
        let mut cleared_vat_ids = Vec::new();
        let mut selected_policy = None;
        let mut selected_sheet = None;

        for adv in candidates {
            if inv_item.open_amount.minor == 0 {
                break;
            }
            let take_minor = inv_item.open_amount.minor.min(adv.open_amount.minor);
            let settle_amt = Money::new(take_minor, inv_item.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            let inv_bu_slice = TelescopicVatAllocator::allocate_measure_slice(
                settle_amt,
                inv_item.open_amount,
                inv_item.open_bu_base,
                cmd.rounding,
            )?;
            let inv_nu_slice = TelescopicVatAllocator::allocate_measure_slice(
                settle_amt,
                inv_item.open_amount,
                inv_item.open_nu_base,
                cmd.rounding,
            )?;
            let adv_bu_slice = TelescopicVatAllocator::allocate_measure_slice(
                settle_amt,
                adv.open_amount,
                adv.open_bu_base,
                cmd.rounding,
            )?;
            let adv_nu_slice = TelescopicVatAllocator::allocate_measure_slice(
                settle_amt,
                adv.open_amount,
                adv.open_nu_base,
                cmd.rounding,
            )?;

            let (c_s_dr, c_s_cr, c_m_dr, c_m_cr) = match cmd.side {
                SettlementSide::Ar => (
                    cmd.accounts.statutory_ar_advance_code.as_str(),
                    cmd.accounts.statutory_ar_code.as_str(),
                    cmd.accounts.mgmt_adv_in_code.as_str(),
                    cmd.accounts.mgmt_ar_code.as_str(),
                ),
                SettlementSide::Ap => (
                    cmd.accounts.statutory_ap_code.as_str(),
                    cmd.accounts.statutory_ap_advance_code.as_str(),
                    cmd.accounts.mgmt_ap_code.as_str(),
                    cmd.accounts.mgmt_adv_out_code.as_str(),
                ),
            };
            let is_chron =
                SettlementMatcher::is_chronological_advance(adv.economic_date, cmd.economic_date);
            let (mode, clearing_entry_id, vat_entry_id, vat_slice) = if is_chron {
                let clr_group = build_two_leg_group(
                    self.repo,
                    &gl_ctx,
                    c_s_dr,
                    c_s_cr,
                    c_m_dr,
                    c_m_cr,
                    settle_amt,
                    adv_bu_slice,
                    None,
                    None,
                    None,
                )
                .await?;
                let sealed_clr =
                    PostingPipeline::commit_settlement_clearing(self.repo, clr_group, now_ms)
                        .await?;
                let clr_id = rsbu_entry_id(&sealed_clr)?;
                let vat_period = PinnedAdvanceVatCoordinator::vat_period_for_date(cmd.occurred_on);
                let vat_plan = self.vat.on_advance_cleared(
                    adv,
                    settle_amt,
                    cmd.occurred_on,
                    vat_period,
                    VatSheetKind::Main,
                    cmd.rounding,
                    &cmd.accounts,
                )?;
                cleared_vat_ids.extend(vat_plan.cleared_advance_vat_invoice_ids);
                let vat_eid = if let Some(delta) = &vat_plan.gl_delta {
                    let vg = build_advance_vat_group(self.repo, &gl_ctx, delta, None).await?;
                    let sealed_v =
                        PostingPipeline::commit_settlement_clearing(self.repo, vg, now_ms).await?;
                    selected_sheet = Some(delta.vat_sheet_kind);
                    Some(rsbu_entry_id(&sealed_v)?)
                } else {
                    None
                };
                (
                    AllocationMode::ClearingEntry,
                    clr_id,
                    vat_eid,
                    vat_plan.vat_amount,
                )
            } else {
                let res = self
                    .execute_retro_reclass(
                        adv,
                        &gl_ctx,
                        cmd.side,
                        &cmd.accounts,
                        (c_s_dr, c_s_cr, c_m_dr, c_m_cr),
                        settle_amt,
                        adv_bu_slice,
                        cmd.rounding,
                        now_ms,
                    )
                    .await?;
                selected_policy = Some(res.policy);
                selected_sheet = Some(res.sheet);
                cleared_vat_ids.extend(res.cleared_vat_ids);
                (
                    res.mode,
                    res.clearing_entry_id,
                    res.vat_entry_id,
                    res.vat_slice,
                )
            };

            let batch_id = PrefixedUlid::generate("sbt")
                .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
            let batch = SettlementBatch {
                id: batch_id.clone(),
                org_id: self.repo.org_id(),
                book_code: BookScope::Rsbu,
                batch_kind: SettlementBatchKind::Clearing,
                allocation_mode: mode,
                expected_legs: 2,
                reversal_of_batch_id: None,
                clearing_entry_id,
                vat_deduction_entry_id: vat_entry_id,
                fx_realized_entry_id: None,
                write_off_reason: None,
                created_at_ms: now_ms,
            };
            let neg = crate::domain::settlement::neg_money;
            let legs = vec![
                SettlementLeg {
                    id: PrefixedUlid::generate("slg")
                        .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                    org_id: self.repo.org_id(),
                    batch_id: batch_id.clone(),
                    leg_no: 1,
                    open_item_id: inv_item.id.clone(),
                    leg_role: item_kind.clearing_leg_role(),
                    delta_amount: neg(settle_amt)?,
                    delta_bu_base: neg(inv_bu_slice)?,
                    delta_nu_base: neg(inv_nu_slice)?,
                    delta_vat: zero_vat,
                    created_at_ms: now_ms,
                },
                SettlementLeg {
                    id: PrefixedUlid::generate("slg")
                        .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                    org_id: self.repo.org_id(),
                    batch_id: batch_id.clone(),
                    leg_no: 2,
                    open_item_id: adv.id.clone(),
                    leg_role: adv_kind.clearing_leg_role(),
                    delta_amount: neg(settle_amt)?,
                    delta_bu_base: neg(adv_bu_slice)?,
                    delta_nu_base: neg(adv_nu_slice)?,
                    delta_vat: neg(vat_slice)?,
                    created_at_ms: now_ms,
                },
            ];
            self.repo.insert_settlement_batch(&batch, &legs).await?;
            batch_ids.push(batch_id);
            let sub = |a: Money, b: Money| {
                a.checked_sub(b)
                    .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))
            };
            inv_item.open_amount = sub(inv_item.open_amount, settle_amt)?;
            inv_item.open_bu_base = sub(inv_item.open_bu_base, inv_bu_slice)?;
            inv_item.open_nu_base = sub(inv_item.open_nu_base, inv_nu_slice)?;
        }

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
        })
    }
}
