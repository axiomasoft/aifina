//! Transactional in-memory `MonthCloseRepository` for end-to-end `MonthCloseDagOrchestrator` tests.
//!
//! Supports `snapshot()` / `restore()` rollback, exact close-run entry tracking, real
//! `RedStornoService` reversals, and fault injection right after `mark_close_run_superseded`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use aifina_core::domain::temporal::{TemporalSlice, ValidInterval};
use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId,
    JournalEntryId, OrgId, PartyId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ledger::domain::coa::{
    AccountClass, AccountKind, AccountVersion, BookScope, CoaProfileRecord, FxRevalMode,
    NewAccountIdentity, ReportingRole,
};
use aifina_ledger::domain::dimensions::{
    CanonicalDimensionSet, ExtraDimTypeCode, HotSlotCode, InternedDimensionSet, SubkontoSchema,
};
use aifina_ledger::domain::fx::{ContractFxRule, ExchangeQuote};
use aifina_ledger::domain::journal::sealed::SealedGroup;
use aifina_ledger::domain::month_close::deferred_tax::{
    DeferredTaxBalanceSnap, DeferredTaxItemSnap,
};
use aifina_ledger::domain::month_close::inputs::{
    CostPoolLedgerBalances, PayrollCloseSummary, PnlAndTaxLedgerFacts, PrecheckFacts,
    PriorDeferredTaxBalance, Vat170Input,
};
use aifina_ledger::domain::month_close::stages_tax::Vat170ProportionSnapshot;
use aifina_ledger::domain::month_close::{
    CloseRunStatus, CloseStage, MonthCloseFingerprintInput, QuarterVatTurnover, month_close_err,
};
use aifina_ledger::domain::periods::statutory_policy::{
    AmendedTaxDeltaRecord, FiscalYearTaxState, OrgClosePolicyElections, PinnedMonthClosePolicy,
    PinnedStatutoryPolicy, PinnedTaxRate, TaxPeriodLockSnapshot,
};
use aifina_ledger::domain::periods::vat_lineage_types::{
    BuyerConsentRecord, LotLineageGraph, LotLineageRecord, VatRegisterRecord,
};
use aifina_ledger::domain::settlement::{
    OpenItem, PeriodLockState, SettlementAccountMap, SettlementBatch, SettlementBatchWithLegs,
    SettlementLeg, TaxPeriodLockState, VatSheetKind,
};
use aifina_ledger::ports::coa::CoaRepository;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use aifina_ledger::ports::fx::{
    FxOpenItemBasis, FxRevaluationRecord, FxValuationRepository, KudirSpreadEvent, PinnedFxConfig,
    SpotAccountBalance,
};
use aifina_ledger::ports::journal::JournalRepository;
use aifina_ledger::ports::month_close::{
    LoadedCloseBundle, MonthCloseInputs, MonthCloseRepository, MonthCloseRunRecord,
};
use aifina_ledger::ports::periods::{PeriodRoutingRepository, PinnedPolicyRepository};
use aifina_ledger::ports::settlement::{SettlementRepository, SettlementScopeFilter};
use aifina_ports::ports::temporal::TemporalRepository;

pub(crate) fn block_ready<F: Future>(fut: F) -> F::Output {
    let mut pinned = pin!(fut);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("in-memory future unexpectedly returned Pending"),
    }
}

#[derive(Clone)]
pub(crate) struct MemCloseRepo {
    pub(crate) ctx: TenantCtx,
    pub(crate) policy: PinnedMonthClosePolicy,
    pub(crate) accounts_by_code: BTreeMap<(BookScope, String), AccountVersion>,
    pub(crate) accounts_by_ver: BTreeMap<PrefixedUlid, AccountVersion>,
    pub(crate) groups: BTreeMap<JournalEntryId, SealedGroup>,
    pub(crate) entry_to_group: BTreeMap<JournalEntryId, JournalEntryId>,
    pub(crate) close_run_entries: BTreeMap<PrefixedUlid, Vec<JournalEntryId>>,
    pub(crate) reversed_targets_by_run: BTreeMap<PrefixedUlid, Vec<JournalEntryId>>,
    pub(crate) runs: BTreeMap<PrefixedUlid, MonthCloseRunRecord>,
    pub(crate) period_state: BTreeMap<(BookScope, String), (PeriodLockState, i64)>,
    pub(crate) live_precheck: PrecheckFacts,
    pub(crate) stage_data: MonthCloseInputs,
    pub(crate) pnl_facts: PnlAndTaxLedgerFacts,
    pub(crate) regular_watermark_seq: i64,
    pub(crate) regular_entry_count: i64,
    pub(crate) license_admission_epoch: Option<i64>,
    pub(crate) dag_admit_count: usize,
    pub(crate) fail_after_supersede: bool,
}

impl MemCloseRepo {
    pub(crate) fn new(policy: PinnedMonthClosePolicy, sales_minor: i64) -> Self {
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::generate(),
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 7,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let stage_data: MonthCloseInputs = serde_json::from_str(&format!(
            r#"{{"vat170":{{"taxableOnlyVatMinor":{{"currency":"RUB","minor":"0"}},"exemptOnlyVatMinor":{{"currency":"RUB","minor":"0"}},"mixedPoolVatMinor":{{"currency":"RUB","minor":"0"}},"taxableRevenueMinor":{{"currency":"RUB","minor":"{sales_minor}"}},"exemptRevenueMinor":{{"currency":"RUB","minor":"0"}},"directExemptCostMinor":{{"currency":"RUB","minor":"0"}},"allocatedOhrExemptMinor":{{"currency":"RUB","minor":"0"}},"totalAggregateCostMinor":{{"currency":"RUB","minor":"100000"}}}}}}"#
        ))
        .expect("december vat170 stage data");
        let mut repo = Self {
            ctx,
            policy: policy.clone(),
            accounts_by_code: BTreeMap::new(),
            accounts_by_ver: BTreeMap::new(),
            groups: BTreeMap::new(),
            entry_to_group: BTreeMap::new(),
            close_run_entries: BTreeMap::new(),
            reversed_targets_by_run: BTreeMap::new(),
            runs: BTreeMap::new(),
            period_state: BTreeMap::new(),
            live_precheck: PrecheckFacts::default(),
            stage_data,
            pnl_facts: PnlAndTaxLedgerFacts {
                sales_bu_minor: sales_minor,
                sales_nu_minor: sales_minor,
                ..Default::default()
            },
            regular_watermark_seq: 100,
            regular_entry_count: 10,
            license_admission_epoch: Some(1),
            dag_admit_count: 0,
            fail_after_supersede: false,
        };
        repo.seed_role_accounts(&policy);
        repo
    }

    fn seed_role_accounts(&mut self, pol: &PinnedMonthClosePolicy) {
        let valid = ValidInterval {
            valid_from: BusinessDate::parse("2025-01-01").expect("valid date"),
            valid_to: None,
        };
        for code in pol.roles.all_codes() {
            let ver_id = PrefixedUlid::generate("acv").expect("acv id");
            let av = AccountVersion {
                id: ver_id.clone(),
                account_id: AccountId::generate(),
                book_scope: BookScope::Rsbu,
                code: code.to_owned(),
                name_i18n_jcs: format!("{{\"en\":\"{code}\"}}"),
                parent_path: "/".to_owned(),
                account_class: AccountClass::Balance,
                account_kind: AccountKind::ActivePassive,
                reporting_role: ReportingRole::None,
                is_postable: true,
                disallow_negative_balance: false,
                is_tax_tracked: true,
                fx_reval_mode: FxRevalMode::None,
                deferred_tax_category: "NONE".to_owned(),
                subkonto_schema: SubkontoSchema::default(),
                valid,
                recorded_at_ms: 0,
                superseded_at_ms: None,
                superseded_by_id: None,
            };
            self.accounts_by_code
                .insert((BookScope::Rsbu, code.to_owned()), av.clone());
            self.accounts_by_ver.insert(ver_id, av);
        }
    }

    pub(crate) fn compute_live_fingerprint(&self, book: BookScope, period: &str) -> String {
        let sub_d = aifina_core::jcs_sha256_hex(&self.stage_data).expect("stage digest");
        MonthCloseFingerprintInput {
            book_code: book,
            posting_period: period.to_owned(),
            is_year_reformation: false,
            regular_watermark_seq: self.regular_watermark_seq,
            regular_entry_count: self.regular_entry_count,
            quarter_vat_turnover: None,
            pack_sha256: self.policy.pack_sha256.clone(),
            rule_snapshot_hash: self.policy.rule_snapshot_hash.clone(),
            coa_profile_sha256: "c".repeat(64),
            fx_rates_digest: "d".repeat(64),
            payroll_register_digest: "e".repeat(64),
            subledger_inputs_digest: sub_d,
        }
        .compute_sha256()
        .expect("fp")
    }

    pub(crate) fn active_run(&self, book: BookScope, period: &str) -> Option<&MonthCloseRunRecord> {
        self.runs.values().find(|r| {
            r.book_code == book
                && r.posting_period == period
                && r.status == CloseRunStatus::Succeeded
        })
    }

    pub(crate) fn total_sealed_entries(&self) -> usize {
        self.entry_to_group.len()
    }
}

fn unsupported(op: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.test.unsupported", format!("unused in test: {op}"))
        .with_status(500)
}

impl TemporalRepository<AccountId, AccountVersion> for MemCloseRepo {
    async fn as_of(
        &mut self,
        _ctx: &TenantCtx,
        _key: &AccountId,
        _slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        Ok(None)
    }
    async fn append_version(
        &mut self,
        _ctx: &TenantCtx,
        _key: &AccountId,
        _id: &PrefixedUlid,
        _prev: Option<&PrefixedUlid>,
        _v: ValidInterval,
        _now: i64,
        _val: &AccountVersion,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

impl CoaRepository for MemCloseRepo {
    async fn ensure_coa_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn find_profile(
        &mut self,
        _ctx: &TenantCtx,
        _id: &str,
    ) -> Result<Option<CoaProfileRecord>, ProblemDetails> {
        Ok(None)
    }
    async fn upsert_profile(
        &mut self,
        _ctx: &TenantCtx,
        _r: &CoaProfileRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn find_or_create_account(
        &mut self,
        _ctx: &TenantCtx,
        _id: &NewAccountIdentity,
    ) -> Result<(AccountId, bool), ProblemDetails> {
        Ok((AccountId::generate(), true))
    }
    async fn find_account_identity(
        &mut self,
        _ctx: &TenantCtx,
        _id: &AccountId,
    ) -> Result<Option<(BookScope, String)>, ProblemDetails> {
        Ok(None)
    }
    async fn resolve_account_by_code(
        &mut self,
        _ctx: &TenantCtx,
        book: BookScope,
        code: &str,
        _slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        Ok(self.accounts_by_code.get(&(book, code.to_owned())).cloned())
    }
    async fn resolve_version_by_id(
        &mut self,
        _ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> Result<Option<AccountVersion>, ProblemDetails> {
        Ok(self.accounts_by_ver.get(id).cloned())
    }
    async fn list_active_versions(
        &mut self,
        _ctx: &TenantCtx,
        book: BookScope,
        _slice: TemporalSlice,
    ) -> Result<Vec<AccountVersion>, ProblemDetails> {
        Ok(self
            .accounts_by_code
            .iter()
            .filter(|((b, _), _)| *b == book)
            .map(|(_, v)| v.clone())
            .collect())
    }
    async fn verify_hot_slot_target_owned(
        &mut self,
        _ctx: &TenantCtx,
        _slot: HotSlotCode,
        _target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        Ok(true)
    }
}

impl DimensionSetRepository for MemCloseRepo {
    async fn ensure_dimensions_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn intern_canonical_set(
        &mut self,
        _ctx: &TenantCtx,
        canonical: &CanonicalDimensionSet,
        cand: &PrefixedUlid,
        _now: i64,
    ) -> Result<InternedDimensionSet, ProblemDetails> {
        Ok(InternedDimensionSet {
            dimension_set_id: cand.clone(),
            canonical_blake3_hex: canonical.canonical_blake3_hex.clone(),
            dims_jcs: canonical.dims_jcs.clone(),
            dim_count: i64::try_from(canonical.entries.len()).unwrap_or(0),
            entries: canonical.entries.clone(),
            created: true,
        })
    }
    async fn get_dimension_set(
        &mut self,
        _ctx: &TenantCtx,
        _id: &PrefixedUlid,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails> {
        Ok(None)
    }
    async fn find_sets_by_target(
        &mut self,
        _ctx: &TenantCtx,
        _t: ExtraDimTypeCode,
        _u: &PrefixedUlid,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn verify_extra_dim_target_owned(
        &mut self,
        _ctx: &TenantCtx,
        _t: ExtraDimTypeCode,
        _u: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        Ok(true)
    }
}

impl JournalRepository for MemCloseRepo {
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails> {
        self.accounts_by_ver
            .get(id)
            .cloned()
            .ok_or_else(|| unsupported("account_version"))
    }
    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails> {
        let gid = self.entry_to_group.get(id).unwrap_or(id);
        self.groups
            .get(gid)
            .cloned()
            .ok_or_else(|| unsupported("original_group"))
    }
    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails> {
        for ident in &group.identities {
            self.entry_to_group
                .insert(ident.id.clone(), group.id.clone());
            if let Some(run_id) = &ident.close_run_id {
                if let Some(rev) = &ident.reversal {
                    self.reversed_targets_by_run
                        .entry(run_id.clone())
                        .or_default()
                        .push(rev.entry_id.clone());
                } else {
                    self.close_run_entries
                        .entry(run_id.clone())
                        .or_default()
                        .push(ident.id.clone());
                }
            }
        }
        self.groups.insert(group.id.clone(), group.clone());
        Ok(())
    }
}

impl SettlementRepository for MemCloseRepo {
    fn org_id(&self) -> OrgId {
        self.ctx.org_id.clone()
    }
    fn tenant_ctx(&self) -> &TenantCtx {
        &self.ctx
    }
    async fn lock_contracts(&mut self, _ordered_keys: &[String]) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn load_scope_open_items(
        &mut self,
        _filter: &SettlementScopeFilter,
    ) -> Result<Vec<OpenItem>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn load_open_item(
        &mut self,
        _id: &PrefixedUlid,
    ) -> Result<Option<OpenItem>, ProblemDetails> {
        Ok(None)
    }
    async fn load_active_batches_for_scope(
        &mut self,
        _filter: &SettlementScopeFilter,
    ) -> Result<Vec<SettlementBatchWithLegs>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn load_batch(
        &mut self,
        _id: &PrefixedUlid,
    ) -> Result<Option<SettlementBatchWithLegs>, ProblemDetails> {
        Ok(None)
    }
    async fn load_period_lock(
        &mut self,
        book: BookScope,
        period_id: &str,
    ) -> Result<PeriodLockState, ProblemDetails> {
        Ok(self
            .period_state
            .get(&(book, period_id.to_owned()))
            .map_or(PeriodLockState::Open, |(s, _)| *s))
    }
    async fn load_tax_period_lock(
        &mut self,
        _tax_regime: &str,
        _period_id: &str,
    ) -> Result<TaxPeriodLockState, ProblemDetails> {
        Ok(TaxPeriodLockState::Open)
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
    async fn find_first_open_date(
        &mut self,
        _book: BookScope,
        on_or_after: BusinessDate,
    ) -> Result<BusinessDate, ProblemDetails> {
        Ok(on_or_after)
    }
    async fn insert_open_item(&mut self, _item: &OpenItem) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn insert_settlement_batch(
        &mut self,
        _batch: &SettlementBatch,
        _legs: &[SettlementLeg],
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn verify_scope_ownership(
        &mut self,
        _party_id: &PartyId,
        _contract_id: &PrefixedUlid,
        _agency_principal_party_id: Option<&PartyId>,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn group_id_for_entry(
        &mut self,
        entry_id: &JournalEntryId,
    ) -> Result<JournalEntryId, ProblemDetails> {
        Ok(self
            .entry_to_group
            .get(entry_id)
            .cloned()
            .unwrap_or_else(|| entry_id.clone()))
    }
    async fn load_settlement_account_map(
        &mut self,
    ) -> Result<Option<SettlementAccountMap>, ProblemDetails> {
        Ok(None)
    }
    async fn save_settlement_account_map(
        &mut self,
        _accounts: &SettlementAccountMap,
        _updated_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn load_reclass_restorations(
        &mut self,
        _open_item_id: &PrefixedUlid,
    ) -> Result<Vec<(JournalEntryId, Option<JournalEntryId>)>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn load_line_storno_used(
        &mut self,
        _line_id: &PrefixedUlid,
    ) -> Result<(i64, i64), ProblemDetails> {
        Ok((0, 0))
    }
}

impl FxValuationRepository for MemCloseRepo {
    async fn load_fx_config(&mut self) -> Result<Option<PinnedFxConfig>, ProblemDetails> {
        Ok(None)
    }
    async fn save_fx_config(
        &mut self,
        _config: &PinnedFxConfig,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn load_currency_exponent(
        &mut self,
        _currency: CurrencyCode,
    ) -> Result<u8, ProblemDetails> {
        Ok(2)
    }
    async fn load_exchange_quote(
        &mut self,
        _from: CurrencyCode,
        _to: CurrencyCode,
        _on_or_before: BusinessDate,
    ) -> Result<ExchangeQuote, ProblemDetails> {
        Err(unsupported("load_exchange_quote"))
    }
    async fn load_contract_fx_rule(
        &mut self,
        _contract_id: &PrefixedUlid,
        _as_of: BusinessDate,
        _now_ms: i64,
    ) -> Result<(CurrencyCode, ContractFxRule), ProblemDetails> {
        Err(unsupported("load_contract_fx_rule"))
    }
    async fn save_contract_fx_rule(
        &mut self,
        _rule: &ContractFxRule,
        _now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        Err(unsupported("save_contract_fx_rule"))
    }
    async fn load_open_items_for_reval(
        &mut self,
        _book_code: BookScope,
        _eval_date: BusinessDate,
    ) -> Result<Vec<FxOpenItemBasis>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn load_open_item_basis(
        &mut self,
        _item: &OpenItem,
    ) -> Result<FxOpenItemBasis, ProblemDetails> {
        Err(unsupported("load_open_item_basis"))
    }
    async fn lock_spot_account(
        &mut self,
        _book_code: BookScope,
        _account_code: &str,
        _currency: CurrencyCode,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn load_spot_account_balance(
        &mut self,
        _book_code: BookScope,
        _account_code: &str,
        _currency: CurrencyCode,
        _eval_date: BusinessDate,
    ) -> Result<SpotAccountBalance, ProblemDetails> {
        Err(unsupported("load_spot_account_balance"))
    }
    async fn load_active_stage2_revaluations(
        &mut self,
        _book_code: BookScope,
        _eval_date: BusinessDate,
        _close_run_id: Option<&PrefixedUlid>,
    ) -> Result<Vec<FxRevaluationRecord>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn load_active_revaluations_by_source(
        &mut self,
        _source_id: &str,
    ) -> Result<Vec<FxRevaluationRecord>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn insert_fx_revaluation(
        &mut self,
        _record: &FxRevaluationRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn record_kudir_spread_event(
        &mut self,
        _event: &KudirSpreadEvent,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

impl PinnedPolicyRepository for MemCloseRepo {
    async fn load_statutory_policy(
        &mut self,
        _valid_on: BusinessDate,
    ) -> Result<PinnedStatutoryPolicy, ProblemDetails> {
        Err(unsupported("load_statutory_policy"))
    }
    async fn resolve_tax_rate(
        &mut self,
        _tax_code: &str,
        _tax_point_date: BusinessDate,
    ) -> Result<PinnedTaxRate, ProblemDetails> {
        Err(unsupported("resolve_tax_rate"))
    }
    async fn load_fiscal_year_tax_state(
        &mut self,
        _fiscal_year: i16,
        _currency: CurrencyCode,
    ) -> Result<FiscalYearTaxState, ProblemDetails> {
        Err(unsupported("load_fiscal_year_tax_state"))
    }
    async fn read_book_period_state(
        &mut self,
        book: BookScope,
        month: &str,
    ) -> Result<(PeriodLockState, i64), ProblemDetails> {
        let entry = self
            .period_state
            .entry((book, month.to_owned()))
            .or_insert((PeriodLockState::Open, 1));
        Ok(*entry)
    }
    async fn read_tax_period_state(
        &mut self,
        _tax_regime: &str,
        _period: &str,
    ) -> Result<TaxPeriodLockSnapshot, ProblemDetails> {
        Err(unsupported("read_tax_period_state"))
    }
    async fn resolve_account_version(
        &mut self,
        book: BookScope,
        code: &str,
        _valid_on: BusinessDate,
        _known_at_ms: i64,
    ) -> Result<AccountVersion, ProblemDetails> {
        self.accounts_by_code
            .get(&(book, code.to_owned()))
            .cloned()
            .ok_or_else(|| unsupported(&format!("resolve_account_version:{code}")))
    }
}

impl PeriodRoutingRepository for MemCloseRepo {
    async fn save_statutory_policy(
        &mut self,
        _policy: &PinnedStatutoryPolicy,
        _valid_from: BusinessDate,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn save_fiscal_year_tax_state(
        &mut self,
        _state: &FiscalYearTaxState,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn record_tax_amended_delta(
        &mut self,
        _delta: &AmendedTaxDeltaRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn link_amended_delta_snapshot(
        &mut self,
        _link_id: &PrefixedUlid,
        _amended_delta_id: &PrefixedUlid,
        _filing_unit_id: &PrefixedUlid,
        _pack_sha256: &str,
        _rule_snapshot_hash: &str,
        _linked_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn record_buyer_consent(
        &mut self,
        _consent: &BuyerConsentRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn load_buyer_consent(
        &mut self,
        _original_doc_id: &DocumentId,
        _adjustment_doc_id: &DocumentId,
    ) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails> {
        Ok(None)
    }
    async fn record_vat_registration(
        &mut self,
        _record: &VatRegisterRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn record_lot_lineage_edge(
        &mut self,
        _edge: &LotLineageRecord,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn read_lot_lineage(
        &mut self,
        _lot_id: &PrefixedUlid,
    ) -> Result<LotLineageGraph, ProblemDetails> {
        Err(unsupported("read_lot_lineage"))
    }
}

impl MonthCloseRepository for MemCloseRepo {
    async fn resolve_month_close_policy(
        &mut self,
        _book: BookScope,
        _as_of: BusinessDate,
    ) -> Result<PinnedMonthClosePolicy, ProblemDetails> {
        Ok(self.policy.clone())
    }
    async fn save_month_close_elections(
        &mut self,
        _elections: &OrgClosePolicyElections,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn save_month_close_stage_data(
        &mut self,
        _book: BookScope,
        _period: &str,
        data: MonthCloseInputs,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        self.stage_data = data;
        Ok(())
    }
    async fn lock_and_load_active_close_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<MonthCloseRunRecord>, ProblemDetails> {
        Ok(self.active_run(book, period).cloned())
    }
    async fn load_month_close_bundle(
        &mut self,
        _book: BookScope,
        _period: &str,
        _end: BusinessDate,
    ) -> Result<LoadedCloseBundle, ProblemDetails> {
        Ok(LoadedCloseBundle {
            functional_currency: CurrencyCode::RUB,
            coa_profile_sha256: "c".repeat(64),
            regular_watermark_seq: self.regular_watermark_seq,
            regular_entry_count: self.regular_entry_count,
            quarter_vat_turnover: None,
            fx_rates_digest: "d".repeat(64),
            payroll: PayrollCloseSummary {
                period_gross_minor: 0,
                ytd_fot_minor: 0,
                register_version_digest: "e".repeat(64),
            },
            live_precheck: self.live_precheck.clone(),
            stage_data: self.stage_data.clone(),
            license_admission_epoch: self.license_admission_epoch,
        })
    }
    async fn load_cost_pool_ledger_balances(
        &mut self,
        _book: BookScope,
        _period: &str,
        _roles: &aifina_ledger::domain::periods::statutory_policy::MonthCloseAccountRoles,
    ) -> Result<CostPoolLedgerBalances, ProblemDetails> {
        Ok(CostPoolLedgerBalances::default())
    }
    async fn load_pnl_and_tax_ledger_facts(
        &mut self,
        _book: BookScope,
        _period: &str,
        _roles: &aifina_ledger::domain::periods::statutory_policy::MonthCloseAccountRoles,
        _special_tax_regime: bool,
    ) -> Result<PnlAndTaxLedgerFacts, ProblemDetails> {
        Ok(self.pnl_facts.clone())
    }
    async fn load_year_end_ledger_balances(
        &mut self,
        _book: BookScope,
        _year: &str,
        _roles: &aifina_ledger::domain::periods::statutory_policy::MonthCloseAccountRoles,
    ) -> Result<BTreeMap<String, i64>, ProblemDetails> {
        Ok(BTreeMap::new())
    }
    async fn load_prior_deferred_balances(
        &mut self,
        _book: BookScope,
        _period: &str,
    ) -> Result<Option<Vec<PriorDeferredTaxBalance>>, ProblemDetails> {
        Ok(None)
    }
    async fn admit_close_run(&mut self, run: &MonthCloseRunRecord) -> Result<(), ProblemDetails> {
        self.dag_admit_count += 1;
        self.runs.insert(run.id.clone(), run.clone());
        Ok(())
    }
    async fn record_precheck_report(
        &mut self,
        run_id: &PrefixedUlid,
        jcs: &str,
    ) -> Result<(), ProblemDetails> {
        if let Some(run) = self.runs.get_mut(run_id) {
            run.precheck_36_report_jcs = jcs.to_owned();
        }
        Ok(())
    }
    async fn record_stage_completed(
        &mut self,
        _run_id: &PrefixedUlid,
        _stage: CloseStage,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn load_close_run_entry_ids(
        &mut self,
        run_id: &PrefixedUlid,
    ) -> Result<Vec<JournalEntryId>, ProblemDetails> {
        Ok(self
            .close_run_entries
            .get(run_id)
            .cloned()
            .unwrap_or_default())
    }
    async fn mark_close_run_superseded(
        &mut self,
        prior_run_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        if let Some(run) = self.runs.get_mut(prior_run_id) {
            run.status = CloseRunStatus::Superseded;
        }
        if self.fail_after_supersede {
            return Err(month_close_err(
                "aifina.ledger.simulated_commit_abort",
                "simulated crash after marking predecessor superseded before commit",
                503,
            ));
        }
        Ok(())
    }
    async fn resolve_stage_6v_vat_plan(
        &mut self,
        _qtr: &str,
        _input: &Vat170Input,
        _pol: &PinnedMonthClosePolicy,
        _turnover: &QuarterVatTurnover,
    ) -> Result<aifina_ledger::domain::month_close::stages_tax::Vat170Plan, ProblemDetails> {
        Err(unsupported("resolve_stage_6v_vat_plan"))
    }
    async fn persist_vat_170_snapshot(
        &mut self,
        _run_id: &PrefixedUlid,
        _snap: &Vat170ProportionSnapshot,
        _entry_id: Option<&JournalEntryId>,
        _now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        PrefixedUlid::generate("vat")
            .map_err(|e| month_close_err("aifina.ledger.id_failed", e.to_string(), 500))
    }
    async fn persist_deferred_item_snap(
        &mut self,
        _run_id: &PrefixedUlid,
        _item: &DeferredTaxItemSnap,
        _now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        PrefixedUlid::generate("dti")
            .map_err(|e| month_close_err("aifina.ledger.id_failed", e.to_string(), 500))
    }
    async fn persist_deferred_balance_snap(
        &mut self,
        _run_id: &PrefixedUlid,
        _period: &str,
        _snap: &DeferredTaxBalanceSnap,
        _entry_id: Option<&JournalEntryId>,
        _now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails> {
        PrefixedUlid::generate("dtb")
            .map_err(|e| month_close_err("aifina.ledger.id_failed", e.to_string(), 500))
    }
    async fn ensure_period_soft_closed(
        &mut self,
        book: BookScope,
        period: &str,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        let entry = self
            .period_state
            .entry((book, period.to_owned()))
            .or_insert((PeriodLockState::Open, 1));
        if entry.0 == PeriodLockState::Open {
            entry.0 = PeriodLockState::SoftClosed;
            entry.1 += 1;
        }
        Ok(())
    }
    async fn finalize_close_run(
        &mut self,
        run_id: &PrefixedUlid,
        k: i32,
        residual: i64,
        completed_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        if let Some(run) = self.runs.get_mut(run_id) {
            run.status = CloseRunStatus::Succeeded;
            run.pbu18_rounded_terms_count = k;
            run.pbu18_identity_residual_minor = residual;
            run.completed_at = Some(completed_at_ms);
        }
        Ok(())
    }
    async fn intern_close_extra_dims(
        &mut self,
        _extra: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
        _now_ms: i64,
    ) -> Result<Option<PrefixedUlid>, ProblemDetails> {
        let _unused: BTreeSet<String> = BTreeSet::new();
        Ok(None)
    }
}
