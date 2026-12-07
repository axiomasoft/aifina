//! Tripartite / multi-contract netting with deduplicated C-order advisory locks.

use std::collections::BTreeMap;

use aifina_core::{CurrencyCode, Money, PartyId, PrefixedUlid, ProblemDetails};

use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_commands::{SettlementReceipt, TripartiteNettingCommand};
use crate::application::settlement_gl::{GlContext, build_two_leg_group, rsbu_entry_id};
use crate::domain::coa::BookScope;
use crate::domain::settlement::{
    AllocationMode, ContractAdvisoryLock, ContractLockKey, SettlementBatch, SettlementBatchKind,
    SettlementLeg, SettlementLegRole, TelescopicVatAllocator, invalid_settlement,
};
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementRepository};

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    /// Executes multi-contract / tripartite netting with deduplicated C-order advisory locks.
    pub async fn tripartite_netting(
        &mut self,
        cmd: TripartiteNettingCommand,
        now_ms: i64,
    ) -> Result<SettlementReceipt, ProblemDetails> {
        if cmd.debit_legs.is_empty() || cmd.credit_legs.is_empty() {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_netting",
                "netting requires both debit and credit legs",
            ));
        }
        let total_legs = cmd.debit_legs.len() + cmd.credit_legs.len();
        if total_legs > usize::from(self.config.max_legs_per_batch) {
            return Err(invalid_settlement(
                "aifina.ledger.max_legs_exceeded",
                "netting exceeds max_legs_per_batch",
            ));
        }
        let mut lock_keys = Vec::with_capacity(total_legs);
        for leg in cmd.debit_legs.iter().chain(&cmd.credit_legs) {
            let item = self
                .repo
                .load_open_item(&leg.open_item_id)
                .await?
                .ok_or_else(|| {
                    invalid_settlement(
                        "aifina.ledger.open_item_not_found",
                        "netting open item not found",
                    )
                })?;
            lock_keys.push(ContractLockKey {
                org_id: item.org_id,
                party_id: item.party_id,
                contract_id: item.contract_id,
            });
        }
        self.repo
            .lock_contracts(&ContractAdvisoryLock::ordered_keys(&lock_keys))
            .await?;

        let mut dr_sum: i128 = 0;
        let mut cr_sum: i128 = 0;
        let mut loaded_dr = Vec::new();
        let mut loaded_cr = Vec::new();
        let mut scope_ccy: Option<CurrencyCode> = None;
        let mut scope_agency: Option<Option<PartyId>> = None;

        for (is_dr, input) in cmd
            .debit_legs
            .iter()
            .map(|l| (true, l))
            .chain(cmd.credit_legs.iter().map(|l| (false, l)))
        {
            let item = self
                .repo
                .load_open_item(&input.open_item_id)
                .await?
                .ok_or_else(|| {
                    invalid_settlement(
                        "aifina.ledger.open_item_not_found",
                        "netting open item not found",
                    )
                })?;
            if item.currency != input.amount.currency {
                return Err(invalid_settlement(
                    "aifina.ledger.currency_mismatch",
                    "netting leg currency mismatch",
                ));
            }
            if let Some(ccy) = scope_ccy {
                if ccy != item.currency {
                    return Err(invalid_settlement(
                        "aifina.ledger.fx_basis_required",
                        "ERR_SETTLEMENT_FX_BASIS_REQUIRED",
                    ));
                }
            } else {
                scope_ccy = Some(item.currency);
            }
            if let Some(ref ag) = scope_agency {
                if ag != &item.agency_principal_party_id {
                    return Err(invalid_settlement(
                        "aifina.ledger.agency_netting_forbidden",
                        "ERR_AGENCY_OWN_NETTING_FORBIDDEN",
                    ));
                }
            } else {
                scope_agency = Some(item.agency_principal_party_id.clone());
            }
            if input.amount.minor <= 0 || input.amount.minor > item.open_amount.minor {
                return Err(invalid_settlement(
                    "aifina.ledger.invalid_amount",
                    "netting amount exceeds open balance",
                ));
            }
            if is_dr {
                dr_sum += i128::from(input.amount.minor);
                loaded_dr.push((item, input.amount));
            } else {
                cr_sum += i128::from(input.amount.minor);
                loaded_cr.push((item, input.amount));
            }
        }
        if dr_sum != cr_sum {
            return Err(invalid_settlement(
                "aifina.ledger.settlement_imbalance",
                "ERR_SETTLEMENT_IMBALANCE",
            ));
        }
        let ccy = scope_ccy
            .ok_or_else(|| invalid_settlement("aifina.ledger.invalid_netting", "empty netting"))?;
        let total_money = Money::new(
            i64::try_from(dr_sum)
                .map_err(|_| invalid_settlement("aifina.ledger.amount_overflow", "overflow"))?,
            ccy,
        )
        .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?;

        let first = &loaded_dr[0].0;
        let empty_dims = BTreeMap::new();
        let gl_ctx = GlContext {
            document_id: Some(cmd.document_id),
            economic_date: cmd.occurred_on,
            occurred_on: cmd.occurred_on,
            functional_currency: cmd.functional_currency,
            party_id: &first.party_id,
            contract_id: &first.contract_id,
            direction_id: &cmd.direction_id,
            article_id: &cmd.article_id,
            extra_dims: &empty_dims,
            dimension_set_id: None,
            now_ms,
        };
        let net_group = build_two_leg_group(
            self.repo,
            &gl_ctx,
            &cmd.accounts.statutory_ap_code,
            &cmd.accounts.statutory_ar_code,
            &cmd.accounts.mgmt_ap_code,
            &cmd.accounts.mgmt_ar_code,
            total_money,
            total_money,
            None,
            None,
            None,
        )
        .await?;
        let sealed_net =
            PostingPipeline::commit_settlement_clearing(self.repo, net_group, now_ms).await?;
        let net_entry_id = rsbu_entry_id(&sealed_net)?;

        let batch_id = PrefixedUlid::generate("sbt")
            .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
        let expected_legs = u16::try_from(total_legs)
            .map_err(|_| invalid_settlement("aifina.ledger.max_legs_exceeded", "too many legs"))?;
        let batch = SettlementBatch {
            id: batch_id.clone(),
            org_id: self.repo.org_id(),
            book_code: BookScope::Rsbu,
            batch_kind: SettlementBatchKind::TripartiteNetting,
            allocation_mode: AllocationMode::Tripartite410gk,
            expected_legs,
            reversal_of_batch_id: None,
            clearing_entry_id: net_entry_id.clone(),
            vat_deduction_entry_id: None,
            fx_realized_entry_id: None,
            write_off_reason: None,
            created_at_ms: now_ms,
        };
        let neg = crate::domain::settlement::neg_money;
        let mut legs = Vec::with_capacity(total_legs);
        for (leg_no, (role, (item, amt))) in (1_u16..).zip(
            loaded_dr
                .into_iter()
                .map(|p| (SettlementLegRole::DebitObligation, p))
                .chain(
                    loaded_cr
                        .into_iter()
                        .map(|p| (SettlementLegRole::CreditSettlement, p)),
                ),
        ) {
            let bu = TelescopicVatAllocator::allocate_measure_slice(
                amt,
                item.open_amount,
                item.open_bu_base,
                cmd.rounding,
            )?;
            let nu = TelescopicVatAllocator::allocate_measure_slice(
                amt,
                item.open_amount,
                item.open_nu_base,
                cmd.rounding,
            )?;
            let vat = TelescopicVatAllocator::allocate_measure_slice(
                amt,
                item.open_amount,
                item.open_vat,
                cmd.rounding,
            )?;
            legs.push(SettlementLeg {
                id: PrefixedUlid::generate("slg")
                    .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?,
                org_id: self.repo.org_id(),
                batch_id: batch_id.clone(),
                leg_no,
                open_item_id: item.id,
                leg_role: role,
                delta_amount: neg(amt)?,
                delta_bu_base: neg(bu)?,
                delta_nu_base: neg(nu)?,
                delta_vat: neg(vat)?,
                created_at_ms: now_ms,
            });
        }
        self.repo.insert_settlement_batch(&batch, &legs).await?;

        Ok(SettlementReceipt {
            entry_id: net_entry_id,
            posting_group_id: sealed_net.id,
            open_item_id: None,
            advance_open_item_id: None,
            batch_ids: vec![batch_id],
            cleared_advance_vat_invoice_ids: Vec::new(),
            reclass_policy: None,
            vat_sheet_kind: None,
        })
    }
}
