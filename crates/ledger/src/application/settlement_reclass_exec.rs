//! Retrospective reclassification (`Mode 3: retro_reclass`) execution helper.

use aifina_core::{JournalEntryId, Money, PrefixedUlid, ProblemDetails, RoundingMode};

use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_gl::{
    GlContext, build_advance_vat_group, build_two_leg_group, rsbu_entry_id,
};
use crate::application::settlement_reclass_gl::{
    build_four_leg_reclass_group, build_vat_red_storno_group, plan_reclass_sources,
};
use crate::application::settlement_unalloc_gl::build_multi_source_vat_storno_group;
use crate::domain::coa::BookScope;
use crate::domain::journal::sealed::SealedGroup;
use crate::domain::settlement::{
    AllocationMode, OpenItem, PinnedAdvanceVatCoordinator, ReclassDateRouter, ReclassPolicy,
    SettlementAccountMap, SettlementSide, VatSheetKind, invalid_settlement,
};
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementRepository};

pub(super) struct RetroReclassResult {
    pub mode: AllocationMode,
    pub clearing_entry_id: JournalEntryId,
    pub vat_entry_id: Option<JournalEntryId>,
    pub vat_slice: Money,
    pub policy: ReclassPolicy,
    pub sheet: VatSheetKind,
    pub cleared_vat_ids: Vec<PrefixedUlid>,
}

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    async fn commit_retro_vat_storno(
        &mut self,
        adv: &OpenItem,
        restorations: &[(JournalEntryId, Option<JournalEntryId>)],
        vat_amount: Money,
        occurred_on: aifina_core::BusinessDate,
        rounding: RoundingMode,
        now_ms: i64,
    ) -> Result<Option<JournalEntryId>, ProblemDetails> {
        if vat_amount.minor == 0 {
            return Ok(None);
        }
        let orig_vat_eid = adv.vat_entry_id.as_ref().ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.missing_vat_entry",
                "advance with open_vat missing vat_entry_id",
            )
        })?;
        let mut vat_sources: Vec<SealedGroup> = Vec::with_capacity(1 + restorations.len());
        vat_sources.push(self.repo.original_group(orig_vat_eid).await?);
        for (_, v_opt) in restorations {
            if let Some(v_eid) = v_opt {
                vat_sources.push(self.repo.original_group(v_eid).await?);
            }
        }

        let mut rem = vat_amount.minor;
        let mut planned: Vec<(usize, Money, Money, bool)> = Vec::new();
        for (src_idx, src) in vat_sources.iter().enumerate() {
            if rem == 0 {
                break;
            }
            let mut avail = i64::MAX;
            let mut base_available = i64::MAX;
            let mut any_used = false;
            let mut line_orig = 0_i64;
            for (entry, ident) in src.posting.entries.iter().zip(&src.identities) {
                for (i, line) in entry.lines.iter().enumerate() {
                    let (used_a, used_b) =
                        self.repo.load_line_storno_used(&ident.line_ids[i]).await?;
                    if used_a > 0 || used_b > 0 {
                        any_used = true;
                    }
                    line_orig = line.leg.amount.minor;
                    let rem_a = line.leg.amount.minor.checked_sub(used_a).ok_or_else(|| {
                        invalid_settlement(
                            "aifina.ledger.amount_overflow",
                            "storno amount subtraction overflow",
                        )
                    })?;
                    let rem_b =
                        line.leg
                            .base_amount
                            .minor
                            .checked_sub(used_b)
                            .ok_or_else(|| {
                                invalid_settlement(
                                    "aifina.ledger.amount_overflow",
                                    "storno base amount subtraction overflow",
                                )
                            })?;
                    avail = avail.min(rem_a);
                    base_available = base_available.min(rem_b);
                }
            }
            if avail <= 0 {
                continue;
            }
            let take = rem.min(avail);
            let take_m = Money::new(take, vat_amount.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            let is_full = !any_used && take == line_orig;
            let remaining = Money::new(avail, take_m.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            let remaining_base = Money::new(base_available, src.posting.functional_currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            let base = crate::domain::settlement::TelescopicVatAllocator::allocate_measure_slice(
                take_m,
                remaining,
                remaining_base,
                rounding,
            )?;
            planned.push((src_idx, take_m, base, is_full));
            rem -= take;
        }
        if rem != 0 {
            return Err(invalid_settlement(
                "aifina.ledger.storno_overflow",
                "insufficient un-stornoed VAT capacity for retro_reclass",
            ));
        }

        let sealed_v = if planned.len() == 1 {
            let (idx, amt, base, is_full) = planned[0];
            let (storno_group, revs) =
                build_vat_red_storno_group(&vat_sources[idx], amt, base, is_full, occurred_on)?;
            PostingPipeline::commit_reversal_group(
                self.repo,
                storno_group,
                revs,
                Some("retro_reclass_vat_storno".to_owned()),
                now_ms,
            )
            .await?
        } else {
            let slices: Vec<(&SealedGroup, Money, Money)> = planned
                .iter()
                .map(|&(idx, amt, base, _)| (&vat_sources[idx], amt, base))
                .collect();
            let (storno_group, line_revs) =
                build_multi_source_vat_storno_group(&slices, occurred_on)?;
            PostingPipeline::commit_settlement_reclass(self.repo, storno_group, line_revs, now_ms)
                .await?
        };
        Ok(Some(rsbu_entry_id(&sealed_v)?))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_retro_reclass(
        &mut self,
        adv: &OpenItem,
        gl_ctx: &GlContext<'_>,
        side: SettlementSide,
        accounts: &SettlementAccountMap,
        clearing_codes: (&str, &str, &str, &str),
        settle_amt: Money,
        adv_bu_slice: Money,
        rounding: RoundingMode,
        now_ms: i64,
    ) -> Result<RetroReclassResult, ProblemDetails> {
        let inv_d = gl_ctx.occurred_on.inner();
        let inv_period = format!("{:04}-{:02}", inv_d.year(), inv_d.month());
        let adv_d = adv.economic_date.inner();
        let adv_period = format!("{:04}-{:02}", adv_d.year(), adv_d.month());
        let adv_vat_period = PinnedAdvanceVatCoordinator::vat_period_for_date(adv.economic_date);
        let inv_lock = self
            .repo
            .load_period_lock(BookScope::Rsbu, &inv_period)
            .await?;
        let adv_lock = self
            .repo
            .load_period_lock(BookScope::Rsbu, &adv_period)
            .await?;
        let vat_lock = self
            .repo
            .load_tax_period_lock("VAT", &adv_vat_period)
            .await?;
        let first_open = self
            .repo
            .find_first_open_date(BookScope::Rsbu, adv.economic_date)
            .await?;
        let open_vat_period = PinnedAdvanceVatCoordinator::vat_period_for_date(first_open);
        let decision = ReclassDateRouter::decide(
            adv.economic_date,
            inv_lock,
            adv_lock,
            vat_lock,
            first_open,
            adv_vat_period,
            open_vat_period,
        );

        let reclass_ctx = GlContext {
            document_id: gl_ctx.document_id.clone(),
            occurred_on: decision.clearing_occurred_on,
            ..*gl_ctx
        };

        if decision.policy == ReclassPolicy::RewindFull {
            let restorations = self.repo.load_reclass_restorations(&adv.id).await?;
            let mut pay_sources = Vec::with_capacity(1 + restorations.len());
            pay_sources.push(self.repo.original_group(&adv.source_entry_id).await?);
            for (rc_eid, _) in &restorations {
                pay_sources.push(self.repo.original_group(rc_eid).await?);
            }
            let slices = plan_reclass_sources(
                self.repo,
                &pay_sources,
                side,
                settle_amt,
                adv_bu_slice,
                rounding,
            )
            .await?;
            let (reclass_group, line_revs) = build_four_leg_reclass_group(
                self.repo,
                &slices,
                &reclass_ctx,
                side,
                accounts,
                settle_amt,
                adv_bu_slice,
            )
            .await?;
            let sealed_rc = PostingPipeline::commit_settlement_reclass(
                self.repo,
                reclass_group,
                line_revs,
                now_ms,
            )
            .await?;
            let rc_id = rsbu_entry_id(&sealed_rc)?;
            let vat_plan = self.vat.on_advance_reclassified_storno(
                adv,
                settle_amt,
                decision.clearing_occurred_on,
                decision.vat_period,
                decision.vat_sheet_kind,
                rounding,
                accounts,
            )?;
            let vat_eid = self
                .commit_retro_vat_storno(
                    adv,
                    &restorations,
                    vat_plan.vat_amount,
                    decision.clearing_occurred_on,
                    adv.vat_rounding_mode.unwrap_or(rounding),
                    now_ms,
                )
                .await?;
            Ok(RetroReclassResult {
                mode: AllocationMode::RetroReclass,
                clearing_entry_id: rc_id,
                vat_entry_id: vat_eid,
                vat_slice: vat_plan.vat_amount,
                policy: decision.policy,
                sheet: decision.vat_sheet_kind,
                cleared_vat_ids: vat_plan.cleared_advance_vat_invoice_ids,
            })
        } else {
            let (c_s_dr, c_s_cr, c_m_dr, c_m_cr) = clearing_codes;
            let clr_group = build_two_leg_group(
                self.repo,
                &reclass_ctx,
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
                PostingPipeline::commit_settlement_clearing(self.repo, clr_group, now_ms).await?;
            let clr_id = rsbu_entry_id(&sealed_clr)?;
            let vat_plan = self.vat.on_advance_cleared(
                adv,
                settle_amt,
                decision.clearing_occurred_on,
                decision.vat_period,
                decision.vat_sheet_kind,
                rounding,
                accounts,
            )?;
            let vat_eid = if let Some(delta) = &vat_plan.gl_delta {
                let vg = build_advance_vat_group(
                    self.repo,
                    &reclass_ctx,
                    delta,
                    PinnedAdvanceVatCoordinator::functional_vat_slice(adv, delta.amount)?,
                    Some(adv.id.clone()),
                )
                .await?;
                let sealed_v =
                    PostingPipeline::commit_settlement_clearing(self.repo, vg, now_ms).await?;
                Some(rsbu_entry_id(&sealed_v)?)
            } else {
                None
            };
            Ok(RetroReclassResult {
                mode: AllocationMode::ClearingEntry,
                clearing_entry_id: clr_id,
                vat_entry_id: vat_eid,
                vat_slice: vat_plan.vat_amount,
                policy: decision.policy,
                sheet: decision.vat_sheet_kind,
                cleared_vat_ids: vat_plan.cleared_advance_vat_invoice_ids,
            })
        }
    }
}
