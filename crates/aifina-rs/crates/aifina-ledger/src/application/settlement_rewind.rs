//! DRMD `REWIND_FULL` unwinding and chronological scope replay for order-independent convergence.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, RoundingMode};

use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_gl::{
    GlContext, build_advance_vat_group, build_two_leg_group, rsbu_entry_id, zero_money,
};
use crate::application::settlement_replay::{PriorAllocation, SettlementReplay};
use crate::domain::coa::BookScope;
use crate::domain::settlement::{
    AllocationMode, OpenItem, OpenItemKind, OpenItemStatus, PinnedAdvanceVatCoordinator,
    ReclassPolicy, SettlementAccountMap, SettlementBatch, SettlementBatchKind, SettlementLeg,
    SettlementMatcher, SettlementScopeKey, SettlementSide, TaxPeriodLockState,
    TelescopicVatAllocator, VatSheetKind, invalid_settlement,
};
use crate::ports::settlement::{
    AdvanceVatCoordinatorPort, SettlementRepository, SettlementScopeFilter,
};

fn sub_money(a: Money, b: Money) -> Result<Money, ProblemDetails> {
    a.checked_sub(b)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))
}

fn period_key(date: BusinessDate) -> String {
    let d = date.inner();
    format!("{:04}-{:02}", d.year(), d.month())
}

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    /// Unallocates active clearing/reclass batches affected by an earlier-dated fact when all
    /// touched financial and VAT periods are open (`REWIND_FULL`). Returns the registered principal intervals to carry into replay.
    pub(super) async fn maybe_rewind_affected_batches(
        &mut self,
        filter: &SettlementScopeFilter,
        side: SettlementSide,
        cut_date: BusinessDate,
        include_same_day_advances: bool,
        now_ms: i64,
    ) -> Result<SettlementReplay, ProblemDetails> {
        let all_items = self.repo.load_scope_open_items(filter).await?;
        let has_affected_item = all_items.iter().any(|it| {
            it.item_kind.side() == side
                && it.open_amount.minor < it.orig_amount.minor
                && (it.economic_date > cut_date
                    || (include_same_day_advances
                        && it.item_kind.is_advance()
                        && it.economic_date >= cut_date))
        });
        if !has_affected_item {
            return Ok(SettlementReplay::default());
        }
        let items_by_id: BTreeMap<PrefixedUlid, &OpenItem> =
            all_items.iter().map(|i| (i.id.clone(), i)).collect();
        let active = self.repo.load_active_batches_for_scope(filter).await?;

        let mut affected = Vec::new();
        for b in active {
            if b.batch.batch_kind != SettlementBatchKind::Clearing
                || !matches!(
                    b.batch.allocation_mode,
                    AllocationMode::ClearingEntry | AllocationMode::RetroReclass
                )
            {
                continue;
            }
            let touches_side = b.legs.iter().any(|leg| {
                items_by_id
                    .get(&leg.open_item_id)
                    .is_some_and(|it| it.item_kind.side() == side)
            });
            if !touches_side {
                continue;
            }
            let needs_rewind = b.legs.iter().any(|leg| {
                items_by_id.get(&leg.open_item_id).is_some_and(|it| {
                    it.economic_date > cut_date
                        || (include_same_day_advances
                            && it.item_kind.is_advance()
                            && it.economic_date >= cut_date)
                })
            });
            if needs_rewind {
                affected.push(b);
            }
        }
        if affected.is_empty() {
            return Ok(SettlementReplay::default());
        }

        let mut fin_periods = BTreeSet::new();
        let mut vat_periods = BTreeSet::new();
        fin_periods.insert(period_key(cut_date));
        vat_periods.insert(PinnedAdvanceVatCoordinator::vat_period_for_date(cut_date));
        for b in &affected {
            for leg in &b.legs {
                if let Some(it) = items_by_id.get(&leg.open_item_id) {
                    fin_periods.insert(period_key(it.economic_date));
                    vat_periods.insert(PinnedAdvanceVatCoordinator::vat_period_for_date(
                        it.economic_date,
                    ));
                }
            }
        }
        for p in fin_periods {
            if !self
                .repo
                .load_period_lock(BookScope::Rsbu, &p)
                .await?
                .is_open_for_rewind()
            {
                return Ok(SettlementReplay::default());
            }
        }
        for vp in vat_periods {
            if self.repo.load_tax_period_lock("VAT", &vp).await? != TaxPeriodLockState::Open {
                return Ok(SettlementReplay::default());
            }
        }

        let mut allocations = Vec::new();
        for b in &affected {
            let sheet = self.repo.settlement_vat_reversal_sheet(&b.batch.id).await?;
            if matches!(sheet, Some((_, VatSheetKind::AdditionalSheet))) {
                return Ok(SettlementReplay::default());
            }
            if let Some(slice) = PriorAllocation::from_batch(b, &items_by_id, sheet.is_some())? {
                allocations.push(slice);
            }
        }
        affected.sort_by(|a, b| b.batch.id.as_str().cmp(a.batch.id.as_str()));
        for b in affected {
            let unalloc_date = b
                .legs
                .iter()
                .filter_map(|l| items_by_id.get(&l.open_item_id).map(|i| i.economic_date))
                .max()
                .unwrap_or(cut_date);
            self.unallocate_batch_locked(
                &b.batch.id,
                unalloc_date,
                "drmd_rewind_full".to_owned(),
                now_ms,
            )
            .await?;
        }
        Ok(SettlementReplay::from_allocations(allocations))
    }

    /// Replays all open obligations against all open advances in canonical chronological FIFO order
    /// `(economic_date ASC, id ASC)`, using `ClearingEntry` when `adv_date < obl_date` and
    /// `execute_retro_reclass` when `obl_date <= adv_date`.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn replay_open_scope_chronologically(
        &mut self,
        filter: &SettlementScopeFilter,
        scope: &SettlementScopeKey,
        side: SettlementSide,
        accounts: &SettlementAccountMap,
        gl_ctx: &GlContext<'_>,
        primary_obl_id: Option<&PrefixedUlid>,
        target_advance_id: Option<&PrefixedUlid>,
        rounding: RoundingMode,
        now_ms: i64,
        batch_ids: &mut Vec<PrefixedUlid>,
        cleared_vat_ids: &mut Vec<PrefixedUlid>,
        selected_policy: &mut Option<ReclassPolicy>,
        selected_sheet: &mut Option<VatSheetKind>,
        replay: &mut SettlementReplay,
    ) -> Result<(), ProblemDetails> {
        let (obl_kind, adv_kind, clearing_codes) = match side {
            SettlementSide::Ar => (
                OpenItemKind::ArInvoice,
                OpenItemKind::ArAdvance,
                (
                    accounts.statutory_ar_advance_code.as_str(),
                    accounts.statutory_ar_code.as_str(),
                    accounts.mgmt_adv_in_code.as_str(),
                    accounts.mgmt_ar_code.as_str(),
                ),
            ),
            SettlementSide::Ap => (
                OpenItemKind::ApBill,
                OpenItemKind::ApAdvance,
                (
                    accounts.statutory_ap_code.as_str(),
                    accounts.statutory_ap_advance_code.as_str(),
                    accounts.mgmt_ap_code.as_str(),
                    accounts.mgmt_adv_out_code.as_str(),
                ),
            ),
        };
        let all_items = self.repo.load_scope_open_items(filter).await?;
        let mut obligations: Vec<OpenItem> = all_items
            .iter()
            .filter(|i| {
                i.status == OpenItemStatus::Open
                    && i.open_amount.minor > 0
                    && i.item_kind == obl_kind
                    && SettlementScopeKey::from_item(i) == *scope
            })
            .cloned()
            .collect();
        let mut advances: Vec<OpenItem> =
            SettlementMatcher::select_candidates(scope, adv_kind, &all_items, target_advance_id)?
                .into_iter()
                .cloned()
                .collect();
        obligations.sort_by(|a, b| {
            a.economic_date
                .cmp(&b.economic_date)
                .then_with(|| a.id.as_str().as_bytes().cmp(b.id.as_str().as_bytes()))
        });

        let zero_vat = zero_money(scope.currency)?;
        let neg = crate::domain::settlement::neg_money;
        let (c_s_dr, c_s_cr, c_m_dr, c_m_cr) = clearing_codes;

        for obl in &mut obligations {
            for adv in &mut advances {
                if obl.open_amount.minor == 0 {
                    break;
                }
                while obl.open_amount.minor > 0 && adv.open_amount.minor > 0 {
                    let (take, original) =
                        replay.take(&obl.id, obl.open_amount.minor.min(adv.open_amount.minor));
                    let settle_amt = Money::new(take, obl.currency).map_err(|e| {
                        invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                    })?;
                    let obl_bu = TelescopicVatAllocator::allocate_measure_slice(
                        settle_amt,
                        obl.open_amount,
                        obl.open_bu_base,
                        rounding,
                    )?;
                    let obl_nu = TelescopicVatAllocator::allocate_measure_slice(
                        settle_amt,
                        obl.open_amount,
                        obl.open_nu_base,
                        rounding,
                    )?;
                    let adv_bu = TelescopicVatAllocator::allocate_measure_slice(
                        settle_amt,
                        adv.open_amount,
                        adv.open_bu_base,
                        rounding,
                    )?;
                    let adv_nu = TelescopicVatAllocator::allocate_measure_slice(
                        settle_amt,
                        adv.open_amount,
                        adv.open_nu_base,
                        rounding,
                    )?;
                    let eff_occurred_on = if primary_obl_id == Some(&obl.id) {
                        gl_ctx.occurred_on
                    } else {
                        obl.economic_date
                    };
                    let item_ctx = GlContext {
                        document_id: Some(obl.source_document_id.clone()),
                        economic_date: obl.economic_date,
                        occurred_on: eff_occurred_on,
                        ..*gl_ctx
                    };
                    let is_chron = SettlementMatcher::is_chronological_advance(
                        adv.economic_date,
                        obl.economic_date,
                    );
                    let (obl_bu, obl_nu) = if is_chron
                        && obl.fx_settlement_mode
                            != crate::domain::settlement::FxSettlementMode::None
                        && settle_amt.minor < obl.open_amount.minor
                        && adv_bu.minor <= obl.open_bu_base.minor
                        && adv_nu.minor <= obl.open_nu_base.minor
                    {
                        (adv_bu, adv_nu)
                    } else {
                        (obl_bu, obl_nu)
                    };
                    let (mode, clearing_entry_id, vat_entry_id, vat_slice) = if is_chron {
                        let clr_group = build_two_leg_group(
                            self.repo, &item_ctx, c_s_dr, c_s_cr, c_m_dr, c_m_cr, settle_amt,
                            adv_bu, None, None, None,
                        )
                        .await?;
                        let sealed_clr = PostingPipeline::commit_settlement_clearing(
                            self.repo, clr_group, now_ms,
                        )
                        .await?;
                        let clr_id = rsbu_entry_id(&sealed_clr)?;
                        let vp = PinnedAdvanceVatCoordinator::vat_period_for_date(eff_occurred_on);
                        let vat_plan = self.vat.on_advance_cleared(
                            adv,
                            settle_amt,
                            eff_occurred_on,
                            vp,
                            VatSheetKind::Main,
                            rounding,
                            accounts,
                        )?;
                        cleared_vat_ids.extend(vat_plan.cleared_advance_vat_invoice_ids);
                        let vat_eid = if let Some(delta) = &vat_plan.gl_delta {
                            let vg = build_advance_vat_group(
                                self.repo,
                                &item_ctx,
                                delta,
                                PinnedAdvanceVatCoordinator::functional_vat_slice(
                                    adv,
                                    delta.amount,
                                )?,
                                Some(adv.id.clone()),
                            )
                            .await?;
                            let sealed_v =
                                PostingPipeline::commit_settlement_clearing(self.repo, vg, now_ms)
                                    .await?;
                            *selected_sheet = Some(delta.vat_sheet_kind);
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
                                &item_ctx,
                                side,
                                accounts,
                                clearing_codes,
                                settle_amt,
                                adv_bu,
                                rounding,
                                now_ms,
                            )
                            .await?;
                        *selected_policy = Some(res.policy);
                        *selected_sheet = Some(res.sheet);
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
                    let legs = vec![
                        SettlementLeg {
                            id: PrefixedUlid::generate("slg").map_err(|e| {
                                invalid_settlement("aifina.ledger.id_error", e.to_string())
                            })?,
                            org_id: self.repo.org_id(),
                            batch_id: batch_id.clone(),
                            leg_no: 1,
                            open_item_id: obl.id.clone(),
                            leg_role: obl_kind.clearing_leg_role(),
                            delta_amount: neg(settle_amt)?,
                            delta_bu_base: neg(obl_bu)?,
                            delta_nu_base: neg(obl_nu)?,
                            delta_vat: zero_vat,
                            created_at_ms: now_ms,
                        },
                        SettlementLeg {
                            id: PrefixedUlid::generate("slg").map_err(|e| {
                                invalid_settlement("aifina.ledger.id_error", e.to_string())
                            })?,
                            org_id: self.repo.org_id(),
                            batch_id: batch_id.clone(),
                            leg_no: 2,
                            open_item_id: adv.id.clone(),
                            leg_role: adv_kind.clearing_leg_role(),
                            delta_amount: neg(settle_amt)?,
                            delta_bu_base: neg(adv_bu)?,
                            delta_nu_base: neg(adv_nu)?,
                            delta_vat: neg(vat_slice)?,
                            created_at_ms: now_ms,
                        },
                    ];
                    self.repo.insert_settlement_batch(&batch, &legs).await?;
                    if let Some(old) = original
                        && vat_slice.minor > 0
                    {
                        if mode != AllocationMode::ClearingEntry {
                            return Err(invalid_settlement(
                                "aifina.ledger.booked_vat_reclassification",
                                "reclassifying a booked advance deduction requires a statutory correction",
                            ));
                        }
                        self.repo
                            .rebook_settlement_vat(&old, &batch_id, now_ms)
                            .await?;
                    }
                    batch_ids.push(batch_id);
                    obl.open_amount = sub_money(obl.open_amount, settle_amt)?;
                    obl.open_bu_base = sub_money(obl.open_bu_base, obl_bu)?;
                    obl.open_nu_base = sub_money(obl.open_nu_base, obl_nu)?;
                    adv.open_amount = sub_money(adv.open_amount, settle_amt)?;
                    adv.open_bu_base = sub_money(adv.open_bu_base, adv_bu)?;
                    adv.open_nu_base = sub_money(adv.open_nu_base, adv_nu)?;
                    adv.open_vat = sub_money(adv.open_vat, vat_slice)?;
                }
            }
        }
        Ok(())
    }
}
