//! Settlement lifecycle operations: `unallocate_batch` and `write_off_item`.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails};

use crate::application::posting_pipeline::PostingPipeline;
use crate::application::red_storno_service::{RedStornoService, ReverseCommand};
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_commands::{
    SettlementReceipt, UnallocateBatchCommand, WriteOffOpenItemCommand,
};
use crate::application::settlement_gl::{GlContext, build_two_leg_group, rsbu_entry_id};
use crate::application::settlement_unalloc_gl::{
    build_retro_reclass_unalloc_group, build_vat_storno_restoration_group,
};
use crate::domain::settlement::{
    AllocationMode, ContractAdvisoryLock, ContractLockKey, OpenItemKind, OpenItemStatus,
    PinnedAdvanceVatCoordinator, SettlementBatch, SettlementBatchKind, SettlementLeg,
    TaxPeriodLockState, VatSheetKind, conflict_settlement, invalid_settlement,
};
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementRepository};

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    /// Reverses a committed settlement batch once via an exact-inverse `UNALLOCATION` batch.
    pub async fn unallocate_batch(
        &mut self,
        cmd: UnallocateBatchCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        let initial = self.repo.load_batch(&cmd.batch_id).await?.ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.batch_not_found",
                "settlement batch not found",
            )
        })?;
        let mut lock_keys = Vec::with_capacity(initial.legs.len());
        for leg in &initial.legs {
            if let Some(item) = self.repo.load_open_item(&leg.open_item_id).await? {
                lock_keys.push(ContractLockKey {
                    org_id: item.org_id,
                    party_id: item.party_id,
                    contract_id: item.contract_id,
                });
            }
        }
        self.repo
            .lock_contracts(&ContractAdvisoryLock::ordered_keys(&lock_keys))
            .await?;

        self.unallocate_batch_locked(&cmd.batch_id, cmd.occurred_on, cmd.reason, now_ms)
            .await
    }

    /// Executes `UNALLOCATION` assuming all touched contracts are already advisory-locked.
    pub(super) async fn unallocate_batch_locked(
        &mut self,
        batch_id: &PrefixedUlid,
        occurred_on: BusinessDate,
        reason: String,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        let orig = self.repo.load_batch(batch_id).await?.ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.batch_not_found",
                "settlement batch not found",
            )
        })?;
        if orig.batch.batch_kind == SettlementBatchKind::Unallocation || orig.is_unallocated {
            return Err(conflict_settlement(
                "aifina.ledger.batch_already_unallocated",
                "ERR_BATCH_ALREADY_UNALLOCATED: settlement batch cannot be reversed twice",
            ));
        }

        let (rev_entry_id, rev_group_id, rev_vat_id) = match orig.batch.allocation_mode {
            AllocationMode::ClearingEntry | AllocationMode::Tripartite410gk => {
                let clr_rev = RedStornoService::reverse(
                    self.repo,
                    ReverseCommand {
                        entry_id: orig.batch.clearing_entry_id.clone(),
                        occurred_on,
                        reason: reason.clone(),
                        mode: Some(crate::domain::journal::storno::StornoMode::RedNegative),
                        partial: None,
                        tax_period_nu: None,
                        vat_period: None,
                        vat_sheet_kind: None,
                    },
                    now_ms,
                )
                .await?;
                let vat_rev = if let Some(vid) = &orig.batch.vat_deduction_entry_id {
                    let sheet = self.repo.settlement_vat_reversal_sheet(batch_id).await?;
                    let (vat_period, vat_sheet_kind) = sheet
                        .map(|(period, sheet)| (period, sheet.as_str().to_owned()))
                        .unzip();
                    let g = RedStornoService::reverse(
                        self.repo,
                        ReverseCommand {
                            entry_id: vid.clone(),
                            occurred_on,
                            reason,
                            mode: Some(crate::domain::journal::storno::StornoMode::RedNegative),
                            partial: None,
                            tax_period_nu: None,
                            vat_period,
                            vat_sheet_kind,
                        },
                        now_ms,
                    )
                    .await?;
                    Some(rsbu_entry_id(&g)?)
                } else {
                    None
                };
                (rsbu_entry_id(&clr_rev)?, clr_rev.id, vat_rev)
            }
            AllocationMode::RetroReclass => {
                let orig_rc = self
                    .repo
                    .original_group(&orig.batch.clearing_entry_id)
                    .await?;
                let (rc_inv_group, rc_line_revs) =
                    build_retro_reclass_unalloc_group(self.repo, &orig_rc, occurred_on, now_ms)
                        .await?;
                let sealed_rc = PostingPipeline::commit_settlement_reclass(
                    self.repo,
                    rc_inv_group,
                    rc_line_revs,
                    now_ms,
                )
                .await?;
                let vat_rev = if let Some(vid) = &orig.batch.vat_deduction_entry_id {
                    let orig_vat = self.repo.original_group(vid).await?;
                    let (vat_period, sheet) =
                        match self.repo.settlement_vat_reversal_sheet(batch_id).await? {
                            Some(booked) => booked,
                            None => {
                                let period =
                                    PinnedAdvanceVatCoordinator::vat_period_for_date(occurred_on);
                                let sheet =
                                    if self.repo.load_tax_period_lock("VAT", &period).await?
                                        == TaxPeriodLockState::FiledLocked
                                    {
                                        VatSheetKind::AdditionalSheet
                                    } else {
                                        VatSheetKind::Main
                                    };
                                (period, sheet)
                            }
                        };
                    let restore_group = build_vat_storno_restoration_group(
                        self.repo,
                        &orig_vat,
                        occurred_on,
                        vat_period,
                        sheet,
                        now_ms,
                    )
                    .await?;
                    let sealed_v = PostingPipeline::commit_settlement_clearing(
                        self.repo,
                        restore_group,
                        now_ms,
                    )
                    .await?;
                    Some(rsbu_entry_id(&sealed_v)?)
                } else {
                    None
                };
                (rsbu_entry_id(&sealed_rc)?, sealed_rc.id, vat_rev)
            }
            AllocationMode::DirectOnPay => {
                let gid = self
                    .repo
                    .group_id_for_entry(&orig.batch.clearing_entry_id)
                    .await?;
                (orig.batch.clearing_entry_id.clone(), gid, None)
            }
            AllocationMode::UnallocationStorno => {
                return Err(conflict_settlement(
                    "aifina.ledger.batch_already_unallocated",
                    "ERR_BATCH_ALREADY_UNALLOCATED: unallocation batch cannot be reversed",
                ));
            }
        };

        let unalloc_id = PrefixedUlid::generate("sbt")
            .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
        let batch = SettlementBatch {
            id: unalloc_id.clone(),
            org_id: self.repo.org_id(),
            book_code: orig.batch.book_code,
            batch_kind: SettlementBatchKind::Unallocation,
            allocation_mode: AllocationMode::UnallocationStorno,
            expected_legs: orig.batch.expected_legs,
            reversal_of_batch_id: Some(orig.batch.id.clone()),
            clearing_entry_id: rev_entry_id.clone(),
            vat_deduction_entry_id: rev_vat_id,
            fx_realized_entry_id: None,
            write_off_reason: None,
            created_at_ms: now_ms,
        };
        let neg = crate::domain::settlement::neg_money;
        let mut legs = Vec::with_capacity(orig.legs.len());
        for leg in &orig.legs {
            legs.push(SettlementLeg {
                id: PrefixedUlid::generate("slg")
                    .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                org_id: self.repo.org_id(),
                batch_id: unalloc_id.clone(),
                leg_no: leg.leg_no,
                open_item_id: leg.open_item_id.clone(),
                leg_role: leg.leg_role,
                delta_amount: neg(leg.delta_amount)?,
                delta_bu_base: neg(leg.delta_bu_base)?,
                delta_nu_base: neg(leg.delta_nu_base)?,
                delta_vat: neg(leg.delta_vat)?,
                created_at_ms: now_ms,
            });
        }
        self.repo.insert_settlement_batch(&batch, &legs).await?;

        Ok(SettlementReceipt {
            entry_id: rev_entry_id,
            posting_group_id: rev_group_id,
            open_item_id: None,
            advance_open_item_id: None,
            batch_ids: vec![unalloc_id],
            cleared_advance_vat_invoice_ids: Vec::new(),
            reclass_policy: None,
            vat_sheet_kind: None,
            fx_reval_entry_ids: Vec::new(),
        })
    }

    /// Writes off an open item to `WRITTEN_OFF` via a 1-leg `WRITE_OFF` batch with mandatory reason.
    pub async fn write_off_item(
        &mut self,
        cmd: WriteOffOpenItemCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        if cmd.reason.trim().is_empty() {
            return Err(invalid_settlement(
                "aifina.ledger.write_off_reason_required",
                "WRITE_OFF requires non-empty reason",
            ));
        }
        let pre = self
            .repo
            .load_open_item(&cmd.open_item_id)
            .await?
            .ok_or_else(|| {
                invalid_settlement("aifina.ledger.open_item_not_found", "open item not found")
            })?;
        self.lock_single_contract(&pre.party_id, &pre.contract_id)
            .await?;
        let accounts = self.require_account_map().await?;
        let item = self
            .repo
            .load_open_item(&cmd.open_item_id)
            .await?
            .ok_or_else(|| {
                invalid_settlement("aifina.ledger.open_item_not_found", "open item not found")
            })?;
        if item.status != OpenItemStatus::Open || item.open_amount.minor == 0 {
            return Err(conflict_settlement(
                "aifina.ledger.open_item_not_open",
                "open item is already closed",
            ));
        }

        let (s_dr, s_cr, m_dr, m_cr) = match item.item_kind {
            OpenItemKind::ArInvoice | OpenItemKind::ArOverpayment => (
                accounts.statutory_expense_code.as_str(),
                accounts.statutory_ar_code.as_str(),
                accounts.mgmt_expense_code.as_str(),
                accounts.mgmt_ar_code.as_str(),
            ),
            OpenItemKind::ArAdvance | OpenItemKind::ArCreditMemo => (
                accounts.statutory_ar_advance_code.as_str(),
                accounts.statutory_revenue_code.as_str(),
                accounts.mgmt_adv_in_code.as_str(),
                accounts.mgmt_revenue_code.as_str(),
            ),
            OpenItemKind::ApBill | OpenItemKind::ApOverpayment => (
                accounts.statutory_ap_code.as_str(),
                accounts.statutory_revenue_code.as_str(),
                accounts.mgmt_ap_code.as_str(),
                accounts.mgmt_revenue_code.as_str(),
            ),
            OpenItemKind::ApAdvance | OpenItemKind::ApDebitMemo => (
                accounts.statutory_expense_code.as_str(),
                accounts.statutory_ap_advance_code.as_str(),
                accounts.mgmt_expense_code.as_str(),
                accounts.mgmt_adv_out_code.as_str(),
            ),
        };
        let empty_dims = BTreeMap::new();
        let gl_ctx = GlContext {
            document_id: Some(item.source_document_id.clone()),
            economic_date: cmd.occurred_on,
            occurred_on: cmd.occurred_on,
            functional_currency: cmd.functional_currency,
            party_id: &item.party_id,
            contract_id: &item.contract_id,
            direction_id: &cmd.direction_id,
            article_id: &cmd.article_id,
            extra_dims: &empty_dims,
            dimension_set_id: None,
            now_ms,
        };
        let wo_group = build_two_leg_group(
            self.repo,
            &gl_ctx,
            s_dr,
            s_cr,
            m_dr,
            m_cr,
            item.open_amount,
            item.open_bu_base,
            None,
            None,
            None,
        )
        .await?;
        let sealed_wo = PostingPipeline::commit_posting_group(self.repo, wo_group, now_ms).await?;
        let wo_entry_id = rsbu_entry_id(&sealed_wo)?;

        let batch_id = PrefixedUlid::generate("sbt")
            .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
        let neg = crate::domain::settlement::neg_money;
        let batch = SettlementBatch {
            id: batch_id.clone(),
            org_id: self.repo.org_id(),
            book_code: item.book_code,
            batch_kind: SettlementBatchKind::WriteOff,
            allocation_mode: AllocationMode::ClearingEntry,
            expected_legs: 1,
            reversal_of_batch_id: None,
            clearing_entry_id: wo_entry_id.clone(),
            vat_deduction_entry_id: None,
            fx_realized_entry_id: None,
            write_off_reason: Some(cmd.reason),
            created_at_ms: now_ms,
        };
        let leg = SettlementLeg {
            id: PrefixedUlid::generate("slg")
                .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
            org_id: self.repo.org_id(),
            batch_id: batch_id.clone(),
            leg_no: 1,
            open_item_id: item.id.clone(),
            leg_role: item.item_kind.clearing_leg_role(),
            delta_amount: neg(item.open_amount)?,
            delta_bu_base: neg(item.open_bu_base)?,
            delta_nu_base: neg(item.open_nu_base)?,
            delta_vat: neg(item.open_vat)?,
            created_at_ms: now_ms,
        };
        self.repo.insert_settlement_batch(&batch, &[leg]).await?;

        Ok(SettlementReceipt {
            entry_id: wo_entry_id,
            posting_group_id: sealed_wo.id,
            open_item_id: Some(item.id),
            advance_open_item_id: None,
            batch_ids: vec![batch_id],
            cleared_advance_vat_invoice_ids: Vec::new(),
            reclass_policy: None,
            vat_sheet_kind: None,
            fx_reval_entry_ids: Vec::new(),
        })
    }
}

impl<R: crate::ports::fx::FxValuationRepository, V: AdvanceVatCoordinatorPort>
    SettlementAllocationEngine<'_, R, V>
{
    /// Reverses a committed settlement batch and any linked settlement FX revaluation facts.
    pub async fn unallocate_batch_with_fx(
        &mut self,
        cmd: UnallocateBatchCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        let source_id = format!("settle:{}", cmd.batch_id);
        let occurred_on = cmd.occurred_on;
        let reason = cmd.reason.clone();
        let receipt = self.unallocate_batch(cmd, now_ms).await?;
        crate::application::fx_revaluation::FxRevaluationService::new(self.repo)
            .reverse_by_source(&source_id, occurred_on, &reason, now_ms)
            .await?;
        Ok(receipt)
    }
}
