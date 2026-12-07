//! In-memory `SettlementRepository` for fast domain & property tests (0 SQL, 0 country tokens).

mod mem_repo_traits;

use std::collections::{BTreeMap, BTreeSet};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, JournalEntryId,
    Money, OrgId, PartyId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
    domain::temporal::ValidInterval,
};
use aifina_ledger::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, FxRevalMode, LegSide, ReportingRole,
};
use aifina_ledger::domain::dimensions::{InternedDimensionSet, SubkontoSchema};
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_ledger::domain::settlement::{
    OpenItem, OpenItemStatus, PeriodLockState, SettlementAccountMap, SettlementBatch,
    SettlementBatchWithLegs, SettlementLeg, TaxPeriodLockState,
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
    pub dim_sets: BTreeMap<PrefixedUlid, InternedDimensionSet>,
    pub dim_by_hash: BTreeMap<String, PrefixedUlid>,
    pub groups: BTreeMap<JournalEntryId, SealedGroup>,
    pub entry_to_group: BTreeMap<JournalEntryId, JournalEntryId>,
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
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::generate(),
            session_id: SessionId::generate(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        };
        let mut repo = Self {
            ctx,
            accounts_by_code: BTreeMap::new(),
            accounts_by_ver: BTreeMap::new(),
            dim_sets: BTreeMap::new(),
            dim_by_hash: BTreeMap::new(),
            groups: BTreeMap::new(),
            entry_to_group: BTreeMap::new(),
            open_items: BTreeMap::new(),
            batches: BTreeMap::new(),
            locked_periods: BTreeMap::new(),
            locked_tax_periods: BTreeMap::new(),
            owned_parties: BTreeSet::new(),
            owned_contracts: BTreeMap::new(),
            last_locked_keys: Vec::new(),
        };
        for (book, code) in [
            (BookScope::Rsbu, &accounts.statutory_cash_code),
            (BookScope::Rsbu, &accounts.statutory_ar_code),
            (BookScope::Rsbu, &accounts.statutory_ar_advance_code),
            (BookScope::Rsbu, &accounts.statutory_ap_code),
            (BookScope::Rsbu, &accounts.statutory_ap_advance_code),
            (BookScope::Rsbu, &accounts.statutory_revenue_code),
            (BookScope::Rsbu, &accounts.statutory_expense_code),
            (BookScope::Rsbu, &accounts.statutory_vat_payable_code),
            (BookScope::Rsbu, &accounts.statutory_ar_advance_vat_code),
            (BookScope::Rsbu, &accounts.statutory_ap_advance_vat_code),
            (BookScope::Mgmt, &accounts.mgmt_cash_code),
            (BookScope::Mgmt, &accounts.mgmt_ar_code),
            (BookScope::Mgmt, &accounts.mgmt_adv_in_code),
            (BookScope::Mgmt, &accounts.mgmt_ap_code),
            (BookScope::Mgmt, &accounts.mgmt_adv_out_code),
            (BookScope::Mgmt, &accounts.mgmt_revenue_code),
            (BookScope::Mgmt, &accounts.mgmt_expense_code),
            (BookScope::Mgmt, &accounts.mgmt_vat_pay_code),
            (BookScope::Mgmt, &accounts.mgmt_vat_rec_code),
        ] {
            repo.register_account(book, code);
        }
        repo
    }

    pub(crate) fn register_account(&mut self, book: BookScope, code: &str) {
        let ver_id = PrefixedUlid::generate("acv").expect("ulid");
        let acc_id = AccountId::generate();
        let ver = AccountVersion {
            id: ver_id.clone(),
            account_id: acc_id,
            book_scope: book,
            code: code.to_owned(),
            name_i18n_jcs: format!("{{\"en\":\"{code}\"}}"),
            parent_path: "/".to_owned(),
            account_class: AccountClass::Balance,
            account_kind: AccountKind::ActivePassive,
            is_postable: true,
            disallow_negative_balance: false,
            is_tax_tracked: false,
            fx_reval_mode: FxRevalMode::None,
            deferred_tax_category: "NONE".to_owned(),
            subkonto_schema: SubkontoSchema::default(),
            reporting_role: ReportingRole::None,
            valid: ValidInterval {
                valid_from: BusinessDate::parse("2020-01-01").expect("date"),
                valid_to: None,
            },
            recorded_at_ms: 0,
            superseded_at_ms: None,
            superseded_by_id: None,
        };
        self.accounts_by_code
            .insert((book, code.to_owned()), ver.clone());
        self.accounts_by_ver.insert(ver_id, ver);
    }

    pub(crate) fn register_scope(&mut self, party: &PartyId, contract: &PrefixedUlid) {
        self.owned_parties.insert(party.clone());
        self.owned_contracts.insert(contract.clone(), party.clone());
    }

    pub(crate) fn account_turnover_and_saldo(
        &self,
        book: BookScope,
        code: &str,
        ccy: CurrencyCode,
    ) -> (i64, i64, i64) {
        let Some(ver) = self.accounts_by_code.get(&(book, code.to_owned())) else {
            return (0, 0, 0);
        };
        let mut dr = 0_i64;
        let mut cr = 0_i64;
        for group in self.groups.values() {
            for entry in &group.posting.entries {
                if entry.book_code != book {
                    continue;
                }
                for line in &entry.lines {
                    if line.leg.account_version_id == ver.id && line.leg.amount.currency == ccy {
                        match line.leg.side {
                            LegSide::Debit => dr += line.leg.amount.minor,
                            LegSide::Credit => cr += line.leg.amount.minor,
                        }
                    }
                }
            }
        }
        (dr, cr, dr - cr)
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
        _f: &SettlementScopeFilter,
    ) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails> {
        Ok(self
            .batches
            .values()
            .filter(|b| !b.is_unallocated)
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
                OpenItemStatus::Cleared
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
}
