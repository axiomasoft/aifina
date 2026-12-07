//! Clearing of later-dated open obligations when an earlier-dated payment opens an advance.

use aifina_core::{Money, PrefixedUlid, ProblemDetails, RoundingMode};

use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_gl::{
    GlContext, build_advance_vat_group, build_two_leg_group, rsbu_entry_id, zero_money,
};
use crate::domain::coa::BookScope;
use crate::domain::settlement::{
    AllocationMode, OpenItem, OpenItemKind, PinnedAdvanceVatCoordinator, SettlementAccountMap,
    SettlementBatch, SettlementBatchKind, SettlementLeg, SettlementSide, TelescopicVatAllocator,
    VatSheetKind, invalid_settlement,
};
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementRepository};

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn clear_later_obligations_from_advance(
        &mut self,
        adv_item: &mut OpenItem,
        later_obligations: &[&OpenItem],
        gl_ctx: &GlContext<'_>,
        side: SettlementSide,
        obl_kind: OpenItemKind,
        adv_kind: OpenItemKind,
        accounts: &SettlementAccountMap,
        rounding: RoundingMode,
        now_ms: i64,
        batch_ids: &mut Vec<PrefixedUlid>,
        cleared_vat_ids: &mut Vec<PrefixedUlid>,
    ) -> Result<(), ProblemDetails> {
        let (c_s_dr, c_s_cr, c_m_dr, c_m_cr) = match side {
            SettlementSide::Ar => (
                accounts.statutory_ar_advance_code.as_str(),
                accounts.statutory_ar_code.as_str(),
                accounts.mgmt_adv_in_code.as_str(),
                accounts.mgmt_ar_code.as_str(),
            ),
            SettlementSide::Ap => (
                accounts.statutory_ap_code.as_str(),
                accounts.statutory_ap_advance_code.as_str(),
                accounts.mgmt_ap_code.as_str(),
                accounts.mgmt_adv_out_code.as_str(),
            ),
        };
        let zero_vat = zero_money(adv_item.currency)?;
        let neg = crate::domain::settlement::neg_money;

        for obl in later_obligations {
            if adv_item.open_amount.minor == 0 {
                break;
            }
            let take = adv_item.open_amount.minor.min(obl.open_amount.minor);
            let settle_m = Money::new(take, adv_item.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            let adv_bu = TelescopicVatAllocator::allocate_measure_slice(
                settle_m,
                adv_item.open_amount,
                adv_item.open_bu_base,
                rounding,
            )?;
            let adv_nu = TelescopicVatAllocator::allocate_measure_slice(
                settle_m,
                adv_item.open_amount,
                adv_item.open_nu_base,
                rounding,
            )?;
            let obl_bu = TelescopicVatAllocator::allocate_measure_slice(
                settle_m,
                obl.open_amount,
                obl.open_bu_base,
                rounding,
            )?;
            let obl_nu = TelescopicVatAllocator::allocate_measure_slice(
                settle_m,
                obl.open_amount,
                obl.open_nu_base,
                rounding,
            )?;
            let clr_ctx = GlContext {
                document_id: gl_ctx.document_id.clone(),
                economic_date: obl.economic_date,
                occurred_on: obl.economic_date,
                ..*gl_ctx
            };
            let clr_group = build_two_leg_group(
                self.repo, &clr_ctx, c_s_dr, c_s_cr, c_m_dr, c_m_cr, settle_m, adv_bu, None, None,
                None,
            )
            .await?;
            let sealed_clr =
                PostingPipeline::commit_settlement_clearing(self.repo, clr_group, now_ms).await?;
            let clr_id = rsbu_entry_id(&sealed_clr)?;
            let vp = PinnedAdvanceVatCoordinator::vat_period_for_date(obl.economic_date);
            let vplan = self.vat.on_advance_cleared(
                adv_item,
                settle_m,
                obl.economic_date,
                vp,
                VatSheetKind::Main,
                rounding,
                accounts,
            )?;
            cleared_vat_ids.extend(vplan.cleared_advance_vat_invoice_ids);
            let vat_eid = if let Some(delta) = &vplan.gl_delta {
                let vg = build_advance_vat_group(self.repo, &clr_ctx, delta, None).await?;
                Some(rsbu_entry_id(
                    &PostingPipeline::commit_settlement_clearing(self.repo, vg, now_ms).await?,
                )?)
            } else {
                None
            };
            let bid = PrefixedUlid::generate("sbt")
                .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
            let batch = SettlementBatch {
                id: bid.clone(),
                org_id: self.repo.org_id(),
                book_code: BookScope::Rsbu,
                batch_kind: SettlementBatchKind::Clearing,
                allocation_mode: AllocationMode::ClearingEntry,
                expected_legs: 2,
                reversal_of_batch_id: None,
                clearing_entry_id: clr_id,
                vat_deduction_entry_id: vat_eid,
                fx_realized_entry_id: None,
                write_off_reason: None,
                created_at_ms: now_ms,
            };
            let legs = vec![
                SettlementLeg {
                    id: PrefixedUlid::generate("slg")
                        .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                    org_id: self.repo.org_id(),
                    batch_id: bid.clone(),
                    leg_no: 1,
                    open_item_id: obl.id.clone(),
                    leg_role: obl_kind.clearing_leg_role(),
                    delta_amount: neg(settle_m)?,
                    delta_bu_base: neg(obl_bu)?,
                    delta_nu_base: neg(obl_nu)?,
                    delta_vat: zero_vat,
                    created_at_ms: now_ms,
                },
                SettlementLeg {
                    id: PrefixedUlid::generate("slg")
                        .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                    org_id: self.repo.org_id(),
                    batch_id: bid.clone(),
                    leg_no: 2,
                    open_item_id: adv_item.id.clone(),
                    leg_role: adv_kind.clearing_leg_role(),
                    delta_amount: neg(settle_m)?,
                    delta_bu_base: neg(adv_bu)?,
                    delta_nu_base: neg(adv_nu)?,
                    delta_vat: neg(vplan.vat_amount)?,
                    created_at_ms: now_ms,
                },
            ];
            self.repo.insert_settlement_batch(&batch, &legs).await?;
            batch_ids.push(bid);
            adv_item.open_amount = adv_item
                .open_amount
                .checked_sub(settle_m)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            adv_item.open_bu_base = adv_item
                .open_bu_base
                .checked_sub(adv_bu)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            adv_item.open_nu_base = adv_item
                .open_nu_base
                .checked_sub(adv_nu)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            adv_item.open_vat = adv_item
                .open_vat
                .checked_sub(vplan.vat_amount)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        }
        Ok(())
    }
}
