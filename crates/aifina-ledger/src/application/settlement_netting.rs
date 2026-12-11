//! Tripartite / multi-contract netting with deduplicated C-order advisory locks.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{CurrencyCode, Money, PartyId, PrefixedUlid, ProblemDetails};

use crate::application::posting_pipeline::PostingPipeline;
use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_commands::{SettlementReceipt, TripartiteNettingCommand};
use crate::application::settlement_gl::{
    make_line, make_pair, resolve_code, rsbu_entry_id, zero_money,
};
use crate::domain::coa::{BookScope, LegSide};
use crate::domain::dimensions::HotDimensionSlots;
use crate::domain::journal::{JournalEntry, PostingGroup, ReconBridgeCode};
use crate::domain::settlement::{
    AllocationMode, ContractAdvisoryLock, ContractLockKey, OpenItem, OpenItemKind,
    SettlementAccountMap, SettlementBatch, SettlementBatchKind, SettlementLeg, SettlementLegRole,
    TelescopicVatAllocator, invalid_settlement,
};
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementRepository};

struct PlannedNettingLeg {
    item: OpenItem,
    role: SettlementLegRole,
    amount: Money,
    bu_base: Money,
    nu_base: Money,
    vat: Money,
}

fn missing_item() -> ProblemDetails {
    invalid_settlement(
        "aifina.ledger.open_item_not_found",
        "netting open item not found",
    )
}

fn ovf(e: impl ToString) -> ProblemDetails {
    invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
}

fn account_codes_for_kind(kind: OpenItemKind, a: &SettlementAccountMap) -> (&str, &str) {
    match kind {
        OpenItemKind::ArInvoice | OpenItemKind::ArOverpayment => {
            (&a.statutory_ar_code, &a.mgmt_ar_code)
        }
        OpenItemKind::ArAdvance | OpenItemKind::ArCreditMemo => {
            (&a.statutory_ar_advance_code, &a.mgmt_adv_in_code)
        }
        OpenItemKind::ApBill | OpenItemKind::ApOverpayment => {
            (&a.statutory_ap_code, &a.mgmt_ap_code)
        }
        OpenItemKind::ApAdvance | OpenItemKind::ApDebitMemo => {
            (&a.statutory_ap_advance_code, &a.mgmt_adv_out_code)
        }
    }
}

fn build_correspondence_pairs(
    gl_debits: &[(u16, i64)],
    gl_credits: &[(u16, i64)],
    func_ccy: CurrencyCode,
    zero: Money,
) -> Result<Vec<crate::domain::journal::JournalPair>, ProblemDetails> {
    let mut pairs = Vec::new();
    let mut i = 0_usize;
    let mut j = 0_usize;
    let mut d_rem = gl_debits.first().map_or(0, |x| x.1);
    let mut c_rem = gl_credits.first().map_or(0, |x| x.1);
    while i < gl_debits.len() && j < gl_credits.len() {
        let take = d_rem.min(c_rem);
        if take <= 0 {
            return Err(invalid_settlement(
                "aifina.ledger.settlement_imbalance",
                "ERR_SETTLEMENT_IMBALANCE: non-positive netting pair base",
            ));
        }
        let m = Money::new(take, func_ccy).map_err(ovf)?;
        pairs.push(make_pair(gl_debits[i].0, gl_credits[j].0, m, zero));
        d_rem -= take;
        c_rem -= take;
        if d_rem == 0 {
            i += 1;
            d_rem = gl_debits.get(i).map_or(0, |x| x.1);
        }
        if c_rem == 0 {
            j += 1;
            c_rem = gl_credits.get(j).map_or(0, |x| x.1);
        }
    }
    if i != gl_debits.len() || j != gl_credits.len() {
        return Err(invalid_settlement(
            "aifina.ledger.settlement_imbalance",
            "ERR_SETTLEMENT_IMBALANCE: unmatched netting base remainder",
        ));
    }
    Ok(pairs)
}

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    async fn build_netting_group(
        &mut self,
        cmd: &TripartiteNettingCommand,
        accounts: &SettlementAccountMap,
        gl_debit_legs: &[PlannedNettingLeg],
        gl_credit_legs: &[PlannedNettingLeg],
        now_ms: i64,
    ) -> Result<PostingGroup, ProblemDetails> {
        let zero = zero_money(cmd.functional_currency)?;
        let mut rsbu_lines = Vec::with_capacity(gl_debit_legs.len() + gl_credit_legs.len());
        let mut mgmt_lines = Vec::with_capacity(gl_debit_legs.len() + gl_credit_legs.len());
        let mut gl_debits = Vec::with_capacity(gl_debit_legs.len());
        let mut gl_credits = Vec::with_capacity(gl_credit_legs.len());

        for (side, leg) in gl_debit_legs
            .iter()
            .map(|l| (LegSide::Debit, l))
            .chain(gl_credit_legs.iter().map(|l| (LegSide::Credit, l)))
        {
            let (s_code, m_code) = account_codes_for_kind(leg.item.item_kind, accounts);
            let s_av =
                resolve_code(self.repo, BookScope::Rsbu, s_code, cmd.occurred_on, now_ms).await?;
            let m_av =
                resolve_code(self.repo, BookScope::Mgmt, m_code, cmd.occurred_on, now_ms).await?;
            let slots = HotDimensionSlots {
                party_id: Some(leg.item.party_id.clone()),
                contract_id: Some(leg.item.contract_id.clone()),
                direction_id: Some(cmd.direction_id.clone()),
                article_id: Some(cmd.article_id.clone()),
                open_item_id: None,
            };
            for (dst, av, sl) in [
                (&mut rsbu_lines, &s_av, slots.clone()),
                (&mut mgmt_lines, &m_av, slots),
            ] {
                dst.push(make_line(
                    av,
                    side,
                    leg.amount,
                    leg.bu_base,
                    zero,
                    sl,
                    BTreeMap::new(),
                    None,
                ));
            }
            let line_no = rsbu_lines.len() as u16;
            match side {
                LegSide::Debit => gl_debits.push((line_no, leg.bu_base.minor)),
                LegSide::Credit => gl_credits.push((line_no, leg.bu_base.minor)),
            }
        }

        let pairs =
            build_correspondence_pairs(&gl_debits, &gl_credits, cmd.functional_currency, zero)?;
        Ok(PostingGroup {
            document_id: Some(cmd.document_id.clone()),
            economic_date: cmd.occurred_on,
            doc_signed_on: cmd.occurred_on,
            edo_received_on: None,
            occurred_on: cmd.occurred_on,
            tax_period_nu: None,
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: cmd.functional_currency,
            recon_bridge_code: ReconBridgeCode::Identical,
            entries: vec![
                JournalEntry {
                    book_code: BookScope::Rsbu,
                    occurred_on: None,
                    lines: rsbu_lines,
                    pairs: pairs.clone(),
                },
                JournalEntry {
                    book_code: BookScope::Mgmt,
                    occurred_on: None,
                    lines: mgmt_lines,
                    pairs,
                },
            ],
        })
    }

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
                .ok_or_else(missing_item)?;
            lock_keys.push(ContractLockKey {
                org_id: item.org_id,
                party_id: item.party_id,
                contract_id: item.contract_id,
            });
        }
        self.repo
            .lock_contracts(&ContractAdvisoryLock::ordered_keys(&lock_keys))
            .await?;
        let accounts = self.require_account_map().await?;

        let (mut dr_sum, mut cr_sum, mut dr_bu_sum, mut cr_bu_sum) =
            (0_i128, 0_i128, 0_i128, 0_i128);
        let (mut planned_dr, mut planned_cr) = (
            Vec::with_capacity(cmd.debit_legs.len()),
            Vec::with_capacity(cmd.credit_legs.len()),
        );
        let mut seen_ids = BTreeSet::new();
        let mut scope_ccy: Option<CurrencyCode> = None;
        let mut scope_agency: Option<Option<PartyId>> = None;

        for (expected_role, input) in cmd
            .debit_legs
            .iter()
            .map(|l| (SettlementLegRole::DebitObligation, l))
            .chain(
                cmd.credit_legs
                    .iter()
                    .map(|l| (SettlementLegRole::CreditSettlement, l)),
            )
        {
            if !seen_ids.insert(input.open_item_id.clone()) {
                return Err(invalid_settlement(
                    "aifina.ledger.invalid_netting",
                    "duplicate open_item_id in netting legs",
                ));
            }
            let item = self
                .repo
                .load_open_item(&input.open_item_id)
                .await?
                .ok_or_else(missing_item)?;
            if item.item_kind.clearing_leg_role() != expected_role {
                return Err(invalid_settlement(
                    "aifina.ledger.invalid_netting",
                    "netting leg open item kind incompatible with debit/credit side",
                ));
            }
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
            let bu = TelescopicVatAllocator::allocate_measure_slice(
                input.amount,
                item.open_amount,
                item.open_bu_base,
                cmd.rounding,
            )?;
            let nu = TelescopicVatAllocator::allocate_measure_slice(
                input.amount,
                item.open_amount,
                item.open_nu_base,
                cmd.rounding,
            )?;
            let vat = TelescopicVatAllocator::allocate_measure_slice(
                input.amount,
                item.open_amount,
                item.open_vat,
                cmd.rounding,
            )?;
            if bu.currency != cmd.functional_currency {
                return Err(invalid_settlement(
                    "aifina.ledger.currency_mismatch",
                    "netting functional currency mismatch",
                ));
            }
            let planned = PlannedNettingLeg {
                item,
                role: expected_role,
                amount: input.amount,
                bu_base: bu,
                nu_base: nu,
                vat,
            };
            match expected_role {
                SettlementLegRole::DebitObligation => {
                    dr_sum += i128::from(input.amount.minor);
                    dr_bu_sum += i128::from(bu.minor);
                    planned_dr.push(planned);
                }
                SettlementLegRole::CreditSettlement => {
                    cr_sum += i128::from(input.amount.minor);
                    cr_bu_sum += i128::from(bu.minor);
                    planned_cr.push(planned);
                }
            }
        }
        if dr_sum != cr_sum || dr_bu_sum != cr_bu_sum {
            return Err(invalid_settlement(
                "aifina.ledger.settlement_imbalance",
                "ERR_SETTLEMENT_IMBALANCE",
            ));
        }

        // Credit-normal open items (e.g. AP bills) are debited in GL; debit-normal (AR invoices) credited.
        let net_group = self
            .build_netting_group(&cmd, &accounts, &planned_cr, &planned_dr, now_ms)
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
        for (leg_no, leg) in (1_u16..).zip(planned_dr.into_iter().chain(planned_cr)) {
            let id = PrefixedUlid::generate("slg")
                .map_err(|e| invalid_settlement("aifina.ledger.id_error", e.to_string()))?;
            legs.push(SettlementLeg {
                id,
                org_id: self.repo.org_id(),
                batch_id: batch_id.clone(),
                leg_no,
                open_item_id: leg.item.id,
                leg_role: leg.role,
                delta_amount: neg(leg.amount)?,
                delta_bu_base: neg(leg.bu_base)?,
                delta_nu_base: neg(leg.nu_base)?,
                delta_vat: neg(leg.vat)?,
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
            fx_reval_entry_ids: Vec::new(),
        })
    }
}
