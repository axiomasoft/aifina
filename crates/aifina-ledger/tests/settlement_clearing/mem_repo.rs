//! In-memory `SettlementRepository` for fast domain & property tests (0 SQL, 0 country tokens).
#![allow(dead_code)]

mod mem_repo_setup;
mod mem_repo_traits;

use std::collections::{BTreeMap, BTreeSet};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use aifina_core::{
    BusinessDate, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ledger::domain::coa::{AccountVersion, BookScope};
use aifina_ledger::domain::dimensions::InternedDimensionSet;
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_ledger::domain::settlement::{
    AllocationMode, OpenItem, OpenItemStatus, PeriodLockState, SettlementAccountMap,
    SettlementBatch, SettlementBatchKind, SettlementBatchWithLegs, SettlementLeg,
    TaxPeriodLockState, VatSheetKind,
};
use aifina_ledger::ports::settlement::{SettlementRepository, SettlementScopeFilter};

pub(crate) fn block_ready<F: std::future::Future>(f: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match pin!(f).poll(&mut cx) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("in-memory repository future unexpectedly yielded"),
    }
}

pub(crate) struct MemSettlementRepo {
    pub ctx: TenantCtx,
    pub accounts_by_code: BTreeMap<(BookScope, String), AccountVersion>,
    pub accounts_by_ver: BTreeMap<PrefixedUlid, AccountVersion>,
    pub configured_accounts: Option<SettlementAccountMap>,
    pub dim_sets: BTreeMap<PrefixedUlid, InternedDimensionSet>,
    pub dim_by_hash: BTreeMap<String, PrefixedUlid>,
    pub groups: BTreeMap<JournalEntryId, SealedGroup>,
    pub entry_to_group: BTreeMap<JournalEntryId, JournalEntryId>,
    pub line_originals: BTreeMap<PrefixedUlid, (i64, i64)>,
    pub storno_ceiling: BTreeMap<PrefixedUlid, (i64, i64)>,
    pub open_items: BTreeMap<PrefixedUlid, OpenItem>,
    pub batches: BTreeMap<PrefixedUlid, SettlementBatchWithLegs>,
    pub locked_periods: BTreeMap<(BookScope, String), PeriodLockState>,
    pub locked_tax_periods: BTreeMap<(String, String), TaxPeriodLockState>,
    pub owned_parties: BTreeSet<PartyId>,
    pub owned_contracts: BTreeMap<PrefixedUlid, PartyId>,
    pub last_locked_keys: Vec<String>,
}

impl MemSettlementRepo {
    pub(crate) fn new(accounts: &SettlementAccountMap) -> Self {
        let mut repo = Self::empty(accounts);
        repo.seed_default_accounts(accounts);
        repo
    }

    pub(crate) fn register_scope(&mut self, party: &PartyId, contract: &PrefixedUlid) {
        self.owned_parties.insert(party.clone());
        self.owned_contracts.insert(contract.clone(), party.clone());
    }
}

impl SettlementRepository for MemSettlementRepo {
    fn org_id(&self) -> OrgId {
        self.ctx.org_id.clone()
    }
    fn tenant_ctx(&self) -> &TenantCtx {
        &self.ctx
    }

    async fn lock_contracts(&mut self, ordered_keys: &[String]) -> Result<(), ProblemDetails> {
        self.last_locked_keys = ordered_keys.to_vec();
        Ok(())
    }

    async fn load_scope_open_items(
        &mut self,
        f: &SettlementScopeFilter,
    ) -> Result<Vec<OpenItem>, ProblemDetails> {
        let mut out: Vec<OpenItem> = self
            .open_items
            .values()
            .filter(|i| {
                i.book_code == f.book_code
                    && i.party_id == f.party_id
                    && i.contract_id == f.contract_id
                    && f.currency.is_none_or(|c| i.currency == c)
                    && i.agency_principal_party_id == f.agency_principal_party_id
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            a.economic_date
                .cmp(&b.economic_date)
                .then_with(|| a.id.as_str().as_bytes().cmp(b.id.as_str().as_bytes()))
        });
        Ok(out)
    }

    async fn load_open_item(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<Option<OpenItem>, ProblemDetails> {
        Ok(self.open_items.get(id).cloned())
    }

    async fn load_active_batches_for_scope(
        &mut self,
        f: &SettlementScopeFilter,
    ) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails> {
        Ok(self
            .batches
            .values()
            .filter(|b| {
                !b.is_unallocated
                    && b.batch.batch_kind != SettlementBatchKind::Unallocation
                    && b.legs.iter().any(|l| {
                        self.open_items.get(&l.open_item_id).is_some_and(|i| {
                            i.book_code == f.book_code
                                && i.party_id == f.party_id
                                && i.contract_id == f.contract_id
                                && f.currency.is_none_or(|c| i.currency == c)
                                && i.agency_principal_party_id == f.agency_principal_party_id
                        })
                    })
            })
            .cloned()
            .collect())
    }

    async fn load_batch(
        &mut self,
        batch_id: &PrefixedUlid,
    ) -> Result<Option<SettlementBatchWithLegs>, ProblemDetails> {
        Ok(self.batches.get(batch_id).cloned())
    }

    async fn load_period_lock(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<PeriodLockState, ProblemDetails> {
        Ok(self
            .locked_periods
            .get(&(book, period.to_owned()))
            .copied()
            .unwrap_or(PeriodLockState::Open))
    }

    async fn settlement_vat_reversal_sheet(
        &mut self,
        _batch_id: &PrefixedUlid,
    ) -> Result<Option<(String, VatSheetKind)>, ProblemDetails> {
        Ok(None)
    }

    async fn rebook_settlement_vat(
        &mut self,
        _original: &PrefixedUlid,
        _replacement: &PrefixedUlid,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn load_tax_period_lock(
        &mut self,
        regime: &str,
        period: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails> {
        Ok(self
            .locked_tax_periods
            .get(&(regime.to_owned(), period.to_owned()))
            .copied()
            .unwrap_or(TaxPeriodLockState::Open))
    }

    async fn find_first_open_date(
        &mut self,
        book: BookScope,
        on_or_after: BusinessDate,
    ) -> Result<BusinessDate, ProblemDetails> {
        let d = on_or_after.inner();
        let mut y = i32::from(d.year());
        let mut m = i32::from(d.month());
        let p0 = format!("{y:04}-{m:02}");
        if self.load_period_lock(book, &p0).await? == PeriodLockState::Open {
            return Ok(on_or_after);
        }
        for _ in 0..120 {
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
            let p = format!("{y:04}-{m:02}");
            if self.load_period_lock(book, &p).await? == PeriodLockState::Open {
                return BusinessDate::parse(&format!("{p}-01")).map_err(|e| {
                    ProblemDetails::from_code("aifina.ledger.date_err", e.to_string())
                });
            }
        }
        Err(ProblemDetails::from_code(
            "aifina.ledger.no_open_period",
            "no open period",
        ))
    }

    async fn insert_open_item(&mut self, item: &OpenItem) -> Result<(), ProblemDetails> {
        self.open_items.insert(item.id.clone(), item.clone());
        Ok(())
    }

    async fn insert_settlement_batch(
        &mut self,
        batch: &SettlementBatch,
        legs: &[SettlementLeg],
    ) -> Result<(), ProblemDetails> {
        let single_leg_ok = batch.batch_kind == SettlementBatchKind::WriteOff
            || (batch.batch_kind == SettlementBatchKind::Unallocation
                && batch
                    .reversal_of_batch_id
                    .as_ref()
                    .and_then(|id| self.batches.get(id))
                    .is_some_and(|orig| orig.batch.batch_kind == SettlementBatchKind::WriteOff));
        if legs.len() != usize::from(batch.expected_legs)
            || (!single_leg_ok && legs.len() < 2)
            || (single_leg_ok && legs.is_empty())
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_settlement_batch",
                "ERR_SETTLEMENT_MIN_LEGS",
            )
            .with_status(422));
        }
        for leg in legs {
            let item = self.open_items.get_mut(&leg.open_item_id).ok_or_else(|| {
                ProblemDetails::from_code("aifina.ledger.not_found", "missing item")
            })?;
            let new_amt = item.open_amount.minor + leg.delta_amount.minor;
            let new_bu = item.open_bu_base.minor + leg.delta_bu_base.minor;
            let new_nu = item.open_nu_base.minor + leg.delta_nu_base.minor;
            let new_vat = item.open_vat.minor + leg.delta_vat.minor;
            if new_amt < 0
                || new_bu < 0
                || new_nu < 0
                || new_vat < 0
                || new_amt > item.orig_amount.minor
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.over_clearing",
                    "open item bounds violated",
                )
                .with_status(409));
            }
            if new_amt == 0 && (new_bu != 0 || new_nu != 0 || new_vat != 0) {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.zero_drift_violation",
                    "residual drift when open_amount=0",
                )
                .with_status(409));
            }
            item.open_amount = Money::new(new_amt, item.currency).expect("m");
            item.open_bu_base = Money::new(new_bu, item.orig_bu_base.currency).expect("m");
            item.open_nu_base = Money::new(new_nu, item.orig_nu_base.currency).expect("m");
            item.open_vat = Money::new(new_vat, item.currency).expect("m");
            item.status = if new_amt == 0 {
                if batch.batch_kind == SettlementBatchKind::WriteOff {
                    OpenItemStatus::WrittenOff
                } else {
                    OpenItemStatus::Cleared
                }
            } else {
                OpenItemStatus::Open
            };
        }
        if let Some(orig_id) = &batch.reversal_of_batch_id
            && let Some(orig) = self.batches.get_mut(orig_id)
        {
            orig.is_unallocated = true;
        }
        self.batches.insert(
            batch.id.clone(),
            SettlementBatchWithLegs {
                batch: batch.clone(),
                legs: legs.to_vec(),
                is_unallocated: false,
            },
        );
        Ok(())
    }

    async fn verify_scope_ownership(
        &mut self,
        party: &PartyId,
        contract: &PrefixedUlid,
        agency: Option<&PartyId>,
    ) -> Result<(), ProblemDetails> {
        if !self.owned_parties.contains(party) || self.owned_contracts.get(contract) != Some(party)
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.foreign_scope_ref",
                "foreign scope",
            )
            .with_status(422));
        }
        if let Some(p) = agency
            && !self.owned_parties.contains(p)
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.foreign_scope_ref",
                "foreign agency",
            )
            .with_status(422));
        }
        Ok(())
    }

    async fn group_id_for_entry(
        &mut self,
        entry_id: &JournalEntryId,
    ) -> Result<JournalEntryId, ProblemDetails> {
        self.entry_to_group
            .get(entry_id)
            .cloned()
            .ok_or_else(|| ProblemDetails::from_code("aifina.ledger.not_found", "missing entry"))
    }

    async fn load_settlement_account_map(
        &mut self,
    ) -> Result<Option<SettlementAccountMap>, ProblemDetails> {
        Ok(self.configured_accounts.clone())
    }

    async fn save_settlement_account_map(
        &mut self,
        accounts: &SettlementAccountMap,
        _updated_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        self.configured_accounts = Some(accounts.clone());
        Ok(())
    }

    async fn load_reclass_restorations(
        &mut self,
        open_item_id: &PrefixedUlid,
    ) -> Result<Vec<(JournalEntryId, Option<JournalEntryId>)>, ProblemDetails> {
        let mut out: Vec<(i64, String, JournalEntryId, Option<JournalEntryId>)> = self
            .batches
            .values()
            .filter(|u| {
                u.batch.batch_kind == SettlementBatchKind::Unallocation
                    && u.legs.iter().any(|l| &l.open_item_id == open_item_id)
                    && u.batch
                        .reversal_of_batch_id
                        .as_ref()
                        .and_then(|orig_id| self.batches.get(orig_id))
                        .is_some_and(|orig| {
                            orig.batch.allocation_mode == AllocationMode::RetroReclass
                        })
            })
            .map(|u| {
                (
                    u.batch.created_at_ms,
                    u.batch.id.as_str().to_owned(),
                    u.batch.clearing_entry_id.clone(),
                    u.batch.vat_deduction_entry_id.clone(),
                )
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        Ok(out.into_iter().map(|(_, _, c, v)| (c, v)).collect())
    }

    async fn load_line_storno_used(
        &mut self,
        line_id: &PrefixedUlid,
    ) -> Result<(i64, i64), ProblemDetails> {
        Ok(self.storno_ceiling.get(line_id).copied().unwrap_or((0, 0)))
    }
}
