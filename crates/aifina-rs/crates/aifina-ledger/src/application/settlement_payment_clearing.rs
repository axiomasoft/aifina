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
use crate::ports::settlement::{
    AdvanceVatCoordinatorPort, BatchVatClearingRecipient, SettlementRepository,
};

pub(super) fn split_measure(
    direct: Money,
    total: Money,
    measure: Money,
    func_ccy: aifina_core::CurrencyCode,
    rounding: RoundingMode,
) -> Result<(Money, Money), ProblemDetails> {
    let part = if direct.minor > 0 {
        TelescopicVatAllocator::allocate_measure_slice(direct, total, measure, rounding)?
    } else {
        zero_money(func_ccy)?
    };
    let rem = measure
        .checked_sub(part)
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
    Ok((part, rem))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_payment_open_item(
    org_id: aifina_core::OrgId,
    cmd: &crate::application::settlement_commands::PostSettlementPaymentCommand,
    id: PrefixedUlid,
    item_kind: OpenItemKind,
    source_entry_id: aifina_core::JournalEntryId,
    vat_entry_id: Option<aifina_core::JournalEntryId>,
    amount: Money,
    bu_base: Money,
    nu_base: Money,
    vat: Money,
    now_ms: i64,
) -> OpenItem {
    OpenItem {
        id,
        org_id,
        book_code: BookScope::Rsbu,
        item_kind,
        party_id: cmd.party_id.clone(),
        contract_id: cmd.contract_id.clone(),
        agency_principal_party_id: cmd.agency_principal_party_id.clone(),
        source_document_id: cmd.document_id.clone(),
        source_entry_id,
        vat_entry_id,
        economic_date: cmd.economic_date,
        currency: amount.currency,
        fx_settlement_mode: cmd.fx_settlement_mode,
        orig_amount: amount,
        open_amount: amount,
        orig_bu_base: bu_base,
        open_bu_base: bu_base,
        orig_nu_base: nu_base,
        open_nu_base: nu_base,
        vat_rate_code: None,
        vat_rate_num: None,
        vat_rate_den: None,
        vat_rounding_mode: None,
        vat_subaccount_code: None,
        orig_vat: vat,
        open_vat: vat,
        advance_vat_invoice_id: None,
        status: crate::domain::settlement::OpenItemStatus::Open,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    }
}

fn allocate_batch_measure(
    planned: &[(&OpenItem, Money)],
    open_amount: Money,
    open_measure: Money,
    rounding: RoundingMode,
) -> Result<Vec<Money>, ProblemDetails> {
    if planned.len() == 1 {
        return Ok(vec![TelescopicVatAllocator::allocate_measure_slice(
            planned[0].1,
            open_amount,
            open_measure,
            rounding,
        )?]);
    }
    let total_settle_minor: i64 = planned.iter().map(|(_, m)| m.minor).sum();
    let total_measure = if total_settle_minor == open_amount.minor {
        open_measure
    } else {
        let mut rem_amt = open_amount;
        let mut rem_m = open_measure;
        for (_, take) in planned {
            let s =
                TelescopicVatAllocator::allocate_measure_slice(*take, rem_amt, rem_m, rounding)?;
            rem_amt = rem_amt
                .checked_sub(*take)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            rem_m = rem_m
                .checked_sub(s)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
        }
        open_measure
            .checked_sub(rem_m)
            .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?
    };
    let weights: Vec<(&str, i128)> = planned
        .iter()
        .map(|(obl, m)| (obl.id.as_str(), i128::from(m.minor)))
        .collect();
    let shares = TelescopicVatAllocator::allocate_batch_shares(total_measure, &weights)?;
    planned
        .iter()
        .map(|(obl, _)| {
            shares.get(obl.id.as_str()).copied().ok_or_else(|| {
                invalid_settlement("aifina.ledger.batch_allocation_error", "missing base share")
            })
        })
        .collect()
}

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
        let mut rem = adv_item.open_amount.minor;
        let mut planned: Vec<(&OpenItem, Money)> = Vec::new();
        for &obl in later_obligations {
            if rem == 0 {
                break;
            }
            let take = rem.min(obl.open_amount.minor);
            if take <= 0 {
                continue;
            }
            let settle_m = Money::new(take, adv_item.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;
            planned.push((obl, settle_m));
            rem -= take;
        }
        if planned.is_empty() {
            return Ok(());
        }

        let adv_bu_slices = allocate_batch_measure(
            &planned,
            adv_item.open_amount,
            adv_item.open_bu_base,
            rounding,
        )?;
        let adv_nu_slices = allocate_batch_measure(
            &planned,
            adv_item.open_amount,
            adv_item.open_nu_base,
            rounding,
        )?;
        let vat_recipients: Vec<BatchVatClearingRecipient<'_>> = planned
            .iter()
            .map(|(obl, settle_m)| BatchVatClearingRecipient {
                recipient_id: obl.id.as_str(),
                settle_amount: *settle_m,
                occurred_on: obl.economic_date,
                vat_period: PinnedAdvanceVatCoordinator::vat_period_for_date(obl.economic_date),
                vat_sheet_kind: VatSheetKind::Main,
            })
            .collect();
        let vat_plans =
            self.vat
                .on_advance_cleared_batch(adv_item, &vat_recipients, rounding, accounts)?;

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

        for (((obl, settle_m), (adv_bu, adv_nu)), vplan) in planned
            .into_iter()
            .zip(adv_bu_slices.into_iter().zip(adv_nu_slices))
            .zip(vat_plans)
        {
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
            cleared_vat_ids.extend(vplan.cleared_advance_vat_invoice_ids);
            let vat_eid = if let Some(delta) = &vplan.gl_delta {
                let vg = build_advance_vat_group(
                    self.repo,
                    &clr_ctx,
                    delta,
                    PinnedAdvanceVatCoordinator::functional_vat_slice(adv_item, delta.amount)?,
                    Some(adv_item.id.clone()),
                )
                .await?;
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
