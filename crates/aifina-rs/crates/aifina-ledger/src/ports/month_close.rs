//! Transaction-bound repository port and typed command/receipt DTOs for `MonthCloseDAG`.

use std::collections::BTreeMap;

pub mod controls;
mod inputs;

use crate::domain::month_close::wire_i64::{amount_omitted, present_amount};
pub use inputs::MonthCloseInputs;

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, ProblemDetails,
};
use serde::{Deserialize, Serialize};

use crate::domain::coa::BookScope;
use crate::domain::dimensions::ExtraDimTypeCode;
use crate::domain::month_close::deferred_tax::{DeferredTaxBalanceSnap, DeferredTaxItemSnap};
use crate::domain::month_close::inputs::{
    AssetScheduleInput, AvcoTrueUpInput, CostAllocationSchedule, CostPoolLedgerBalances,
    DeferredTaxObjectInput, DoubtfulDebtInput, NormativeExpenseInput, PayrollCloseSummary,
    PnlAndTaxLedgerFacts, PrecheckFacts, PrepaidDeferredInput, PriorDeferredTaxBalance,
    VacationReserveInput, Vat170Input,
};
use crate::domain::month_close::precheck::PrecheckReport;
use crate::domain::month_close::stages_tax::{
    CurrentProfitTaxPlan, Vat170Plan, Vat170ProportionSnapshot,
};
use crate::domain::month_close::{CloseRunStatus, CloseStage, QuarterVatTurnover};
use crate::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, OrgClosePolicyElections, PinnedMonthClosePolicy,
};
use crate::ports::fx::{FxValuationRepository, SpotAccountTarget};
use crate::ports::periods::PeriodRoutingRepository;

/// Pure Stage 1A asset depreciation port.
pub trait AssetDepreciationClosePort {
    /// Returns asset/lease schedule inputs.
    fn asset_schedules(&self) -> &[AssetScheduleInput];
}
/// Pure Stage 1C vacation reserve port.
pub trait VacationReserveClosePort {
    /// Returns vacation reserve target if configured.
    fn vacation_reserve(&self) -> Option<&VacationReserveInput>;
}
/// Pure Stage 1D inventory AVCO true-up port.
pub trait InventoryAvcoTrueUpPort {
    /// Returns AVCO delta if configured.
    fn avco_true_up(&self) -> Option<&AvcoTrueUpInput>;
}
/// Pure payroll subledger input port.
pub trait PayrollCloseInputPort {
    /// Returns payroll YTD FOT and period register digest.
    fn payroll_summary(&self) -> &PayrollCloseSummary;
}

/// Persisted subledger inputs loaded atomically for one month-close run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[serde(bound(
    serialize = "Amount: Serialize, OptionalAmount: Serialize + Default + PartialEq",
    deserialize = "Amount: Deserialize<'de>, OptionalAmount: Deserialize<'de> + Default"
))]
pub struct MonthCloseStageData<Amount = i64, OptionalAmount = i64> {
    /// Supplementary signed-pack control inputs for the reporting copilot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copilot: Option<controls::CopilotSchedule>,
    /// Stage 0 precheck facts.
    #[serde(default)]
    pub precheck: PrecheckFacts<Amount, OptionalAmount>,
    /// Stage 1A asset/lease schedules.
    #[serde(default)]
    pub assets: Vec<AssetScheduleInput<Amount>>,
    /// Stage 1B prepaid/deferred schedules.
    #[serde(default)]
    pub prepaids: Vec<PrepaidDeferredInput<Amount>>,
    /// Stage 1C vacation reserve target.
    #[serde(default)]
    pub vacation_reserve: Option<VacationReserveInput<Amount>>,
    /// Stage 1D AVCO true-up.
    #[serde(default)]
    pub avco_true_up: Option<AvcoTrueUpInput<Amount>>,
    /// Stage 2 explicit spot FX targets.
    #[serde(default)]
    pub fx_spot_targets: Vec<SpotAccountTarget>,
    /// Stage 3 doubtful debt inputs.
    #[serde(default)]
    pub doubtful_debts: Vec<DoubtfulDebtInput<Amount>>,
    /// Stage 4 YTD normative expenses.
    #[serde(default)]
    pub normative_expenses: Vec<NormativeExpenseInput<Amount, OptionalAmount>>,
    /// Stage 6V quarterly VAT 170 input.
    #[serde(default)]
    pub vat_170: Option<Vat170Input<Amount>>,
    /// Stage 5..6 cost allocation weights, WIP retention, and Art. 320 inventory basis.
    /// Actual cost-pool balances are loaded from live `fin_journal_line` inside the close TX.
    #[serde(default)]
    pub cost_allocation: CostAllocationSchedule<OptionalAmount>,
    /// Available Art. 283 tax loss carryforward register balance.
    #[serde(
        default,
        skip_serializing_if = "amount_omitted",
        deserialize_with = "present_amount"
    )]
    pub available_loss_carryforward_minor: OptionalAmount,
    /// Stage 9 per-object PBU 18/02 valuation schedules.
    #[serde(default)]
    pub deferred_tax_objects: Vec<DeferredTaxObjectInput<Amount>>,
    /// Stage 9 opening `09`/`77` balances used only when no prior `SUCCEEDED` run exists.
    #[serde(default)]
    pub opening_prior_deferred_balances: Vec<PriorDeferredTaxBalance<Amount>>,
    /// Default direction ID for close postings.
    #[serde(default)]
    pub default_direction_id: Option<PrefixedUlid>,
    /// Default article ID for close postings.
    #[serde(default)]
    pub default_article_id: Option<PrefixedUlid>,
}

impl AssetDepreciationClosePort for MonthCloseStageData {
    fn asset_schedules(&self) -> &[AssetScheduleInput] {
        &self.assets
    }
}
impl VacationReserveClosePort for MonthCloseStageData {
    fn vacation_reserve(&self) -> Option<&VacationReserveInput> {
        self.vacation_reserve.as_ref()
    }
}
impl InventoryAvcoTrueUpPort for MonthCloseStageData {
    fn avco_true_up(&self) -> Option<&AvcoTrueUpInput> {
        self.avco_true_up.as_ref()
    }
}

/// Complete transactional input bundle read for `MonthCloseDAG`.
#[derive(Debug, Clone)]
pub struct LoadedCloseBundle {
    /// Functional currency resolved from `core_organization`.
    pub functional_currency: CurrencyCode,
    /// Active CoA profile SHA-256.
    pub coa_profile_sha256: String,
    /// Max regular/primary committed sequence.
    pub regular_watermark_seq: i64,
    /// Regular/primary entry count.
    pub regular_entry_count: i64,
    /// Quarter-end VAT postings selected by the installed statutory pack.
    pub quarter_vat_turnover: Option<QuarterVatTurnover>,
    /// Period-end FX rates digest.
    pub fx_rates_digest: String,
    /// Payroll summary & register digest.
    pub payroll: PayrollCloseSummary,
    /// Live GL precheck facts (negative disallowed balances, imbalance, FX quotes, calendar).
    pub live_precheck: PrecheckFacts,
    /// Persisted stage schedule data (fails closed if missing).
    pub stage_data: MonthCloseInputs,
    /// License admission epoch captured at command admission (independent of period lock epoch).
    pub license_admission_epoch: Option<i64>,
}

impl PayrollCloseInputPort for LoadedCloseBundle {
    fn payroll_summary(&self) -> &PayrollCloseSummary {
        &self.payroll
    }
}

/// Persisted `fin_month_close_run` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthCloseRunRecord {
    /// Run ULID (`mcr_...`).
    pub id: PrefixedUlid,
    /// Book scope.
    pub book_code: BookScope,
    /// Period (`YYYY-MM`).
    pub posting_period: String,
    /// Year reformation flag.
    pub is_year_reformation: bool,
    /// Pinned license epoch.
    pub license_admission_epoch: i64,
    /// Canonical JCS SHA-256 input fingerprint.
    pub input_fingerprint: String,
    /// Prior superseded run ID.
    pub superseded_run_id: Option<PrefixedUlid>,
    /// Canonical JCS MC-01..MC-36 report.
    pub precheck_36_report_jcs: String,
    /// Rounded terms count `k`.
    pub pbu18_rounded_terms_count: i32,
    /// Signed PBU 18 §20 residual.
    pub pbu18_identity_residual_minor: i64,
    /// Lifecycle status.
    pub status: CloseRunStatus,
    /// Start epoch ms.
    pub started_at: i64,
    /// Completion epoch ms.
    pub completed_at: Option<i64>,
}

/// Command `ledger.month_close.policy.configure` accepting ONLY org-level elections.
/// Statutory rates, rounding, pack digests, and CoA roles are resolved from DB pack & CoA profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigureMonthClosePolicyCommand {
    /// Effective date for verifying installed pack rules and CoA close roles.
    pub effective_on: BusinessDate,
    /// Organization accounting policy elections.
    pub elections: OrgClosePolicyElections,
}

/// Command `ledger.month_close.inputs.set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetMonthCloseInputsCommand {
    /// Book scope.
    pub book_code: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Currency-tagged stage schedules.
    pub stage_data: MonthCloseInputs,
}

/// Command `ledger.month_close.run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunMonthCloseCommand {
    /// Book scope.
    pub book_code: BookScope,
    /// Civil month (`YYYY-MM`).
    pub posting_period: String,
    /// Optional asserted currency (always resolved from `core_organization`; mismatch rejected).
    #[serde(default)]
    pub functional_currency: Option<CurrencyCode>,
    /// December reformation flag.
    #[serde(default)]
    pub is_year_reformation: bool,
    /// Optional audit note.
    #[serde(default)]
    pub audit_reason: Option<String>,
}

/// Outcome classification in [`MonthCloseReceipt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CloseRunOutcomeKind {
    /// Fingerprint matched existing `SUCCEEDED` run (`0` new entries).
    NoopAlreadyCurrent,
    /// Executed fresh and finalized.
    ExecutedFresh,
    /// Superseded prior run via Red Storno and re-executed.
    SupersededAndReexecuted,
}

/// Typed receipt returned by `ledger.month_close.run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthCloseReceipt {
    /// Active `fin_month_close_run.id`.
    pub close_run_id: PrefixedUlid,
    /// Outcome kind.
    pub outcome: CloseRunOutcomeKind,
    /// Canonical JCS SHA-256 input fingerprint.
    pub input_fingerprint: String,
    /// Superseded prior run ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_run_id: Option<PrefixedUlid>,
    /// Number of prior entries reversed.
    pub reversed_entry_count: usize,
    /// Sealed entry IDs emitted.
    pub emitted_entry_ids: Vec<JournalEntryId>,
    /// Rounded terms count `k`.
    pub pbu18_rounded_terms_count: i32,
    /// Signed PBU 18 §20 residual in canonical L0 Money wire format (`{"currency":"...","minor":"..."}`).
    pub pbu18_identity_residual: Money,
    /// MC-01..MC-36 report.
    pub precheck: PrecheckReport,
}

/// Transaction-bound repository extending [`FxValuationRepository`] and [`PeriodRoutingRepository`].
#[expect(
    async_fn_in_trait,
    reason = "transaction-bound internal repository trait"
)]
pub trait MonthCloseRepository: FxValuationRepository + PeriodRoutingRepository {
    /// Resolves full policy from org elections, installed CoA profile `closeRoles`, and verified
    /// `regc_package`/`tax_rule` pack as of `as_of`. Fails closed if any rule or role is missing.
    async fn resolve_month_close_policy(
        &mut self,
        book: BookScope,
        as_of: BusinessDate,
    ) -> Result<PinnedMonthClosePolicy, ProblemDetails>;
    /// Persists org-level policy elections in `org_setting`.
    async fn save_month_close_elections(
        &mut self,
        elections: &OrgClosePolicyElections,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Persists structured stage schedules for `(book, period)`.
    async fn save_month_close_stage_data(
        &mut self,
        book: BookScope,
        period: &str,
        data: MonthCloseInputs,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Acquires period lock and loads active `SUCCEEDED` run if any.
    async fn lock_and_load_active_close_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<MonthCloseRunRecord>, ProblemDetails>;
    /// Loads consistent currency, watermarks, digests, payroll summary, live precheck, and schedules.
    /// Fails closed when required stage schedules are absent.
    async fn load_month_close_bundle(
        &mut self,
        book: BookScope,
        period: &str,
        end: BusinessDate,
    ) -> Result<LoadedCloseBundle, ProblemDetails>;
    /// Loads live cost pool balances (`29/23/25/20/26/44`) from `fin_journal_line` right before Stage 5..6.
    async fn load_cost_pool_ledger_balances(
        &mut self,
        book: BookScope,
        period: &str,
        roles: &MonthCloseAccountRoles,
    ) -> Result<CostPoolLedgerBalances, ProblemDetails>;
    /// Loads live P&L (`90.*`/`91.*`), signed `PERM_*` lines, unclassified BU/NU diffs, and prior YTD tax
    /// strictly from `fin_journal_line` inside the close TX right before Stage 7.
    async fn load_pnl_and_tax_ledger_facts(
        &mut self,
        book: BookScope,
        period: &str,
        roles: &MonthCloseAccountRoles,
        special_tax_regime: bool,
    ) -> Result<PnlAndTaxLedgerFacts, ProblemDetails>;
    /// Loads live YTD `90.*`/`91.*`/`99.*` balances from `fin_journal_line` right before Stage 11.
    async fn load_year_end_ledger_balances(
        &mut self,
        book: BookScope,
        year: &str,
        roles: &MonthCloseAccountRoles,
    ) -> Result<BTreeMap<String, i64>, ProblemDetails>;
    /// Loads opening `09`/`77` balances from the latest prior-period `SUCCEEDED` close run, if any.
    async fn load_prior_deferred_balances(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<Vec<PriorDeferredTaxBalance>>, ProblemDetails>;
    /// Inserts new `RUNNING` `fin_month_close_run`.
    async fn admit_close_run(&mut self, run: &MonthCloseRunRecord) -> Result<(), ProblemDetails>;
    /// Records `precheck_36_report_jcs` on the `RUNNING` run.
    async fn record_precheck_report(
        &mut self,
        run_id: &PrefixedUlid,
        jcs: &str,
    ) -> Result<(), ProblemDetails>;
    /// Persists stage completion evidence on the `RUNNING` run for DB finalization guard verification.
    async fn record_stage_completed(
        &mut self,
        run_id: &PrefixedUlid,
        stage: CloseStage,
    ) -> Result<(), ProblemDetails>;
    /// Lists original posting-group entry IDs emitted by `run_id`.
    async fn load_close_run_entry_ids(
        &mut self,
        run_id: &PrefixedUlid,
    ) -> Result<Vec<JournalEntryId>, ProblemDetails>;
    /// Marks `prior_run_id` as `SUPERSEDED`.
    async fn mark_close_run_superseded(
        &mut self,
        prior_run_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails>;
    /// Evaluates Stage 6V against the same quarter snapshot used for the close fingerprint.
    async fn resolve_stage_6v_vat_plan(
        &mut self,
        qtr: &str,
        input: &Vat170Input,
        pol: &PinnedMonthClosePolicy,
        turnover: &QuarterVatTurnover,
    ) -> Result<Vat170Plan, ProblemDetails>;
    /// Optional country-pack Stage 8 current profit tax evaluator (`Ok(None)` keeps default domain calculator).
    async fn resolve_stage_8_current_tax_plan(
        &mut self,
        _period: &str,
        _pnl: &PnlAndTaxLedgerFacts,
        _ebt_nu: i64,
        _avail_loss: i64,
        _pol: &PinnedMonthClosePolicy,
        _cur: CurrencyCode,
    ) -> Result<Option<CurrentProfitTaxPlan>, ProblemDetails> {
        Ok(None)
    }
    /// Persists WORM `tax_vat_170_proportion_snap`.
    async fn persist_vat_170_snapshot(
        &mut self,
        run_id: &PrefixedUlid,
        snap: &Vat170ProportionSnapshot,
        entry_id: Option<&JournalEntryId>,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails>;
    /// Persists WORM `tax_deferred_item_snap`.
    async fn persist_deferred_item_snap(
        &mut self,
        run_id: &PrefixedUlid,
        item: &DeferredTaxItemSnap,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails>;
    /// Persists WORM `tax_deferred_balance_snap`.
    async fn persist_deferred_balance_snap(
        &mut self,
        run_id: &PrefixedUlid,
        period: &str,
        snap: &DeferredTaxBalanceSnap,
        entry_id: Option<&JournalEntryId>,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails>;
    /// Transitions `OPEN -> SOFT_CLOSED` once (no-op if already `SOFT_CLOSED`).
    async fn ensure_period_soft_closed(
        &mut self,
        book: BookScope,
        period: &str,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Finalizes `RUNNING -> SUCCEEDED` via DB guard verifying §20 residual.
    async fn finalize_close_run(
        &mut self,
        run_id: &PrefixedUlid,
        k: i32,
        residual: i64,
        completed_at_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Interns extra analytical dimensions (`5..N`, e.g., `FA_ASSET`) inside the active close TX.
    async fn intern_close_extra_dims(
        &mut self,
        extra: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
        now_ms: i64,
    ) -> Result<Option<PrefixedUlid>, ProblemDetails>;
}
