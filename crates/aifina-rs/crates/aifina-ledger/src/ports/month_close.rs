//! Transaction-bound repository port and typed command/receipt DTOs for `MonthCloseDAG`.

use aifina_core::{BusinessDate, CurrencyCode, JournalEntryId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::domain::coa::BookScope;
use crate::domain::month_close::CloseRunStatus;
use crate::domain::month_close::deferred_tax::{DeferredTaxBalanceSnap, DeferredTaxItemSnap};
use crate::domain::month_close::inputs::{
    AssetScheduleInput, AvcoTrueUpInput, CostClosingInput, DeferredTaxObjectInput,
    DoubtfulDebtInput, NormativeExpenseInput, PayrollCloseSummary, PeriodPnlBalances,
    PrecheckFacts, PrepaidDeferredInput, PriorDeferredTaxBalance, VacationReserveInput,
    Vat170Input,
};
use crate::domain::month_close::precheck::PrecheckReport;
use crate::domain::month_close::stages_tax::Vat170ProportionSnapshot;
use crate::domain::periods::statutory_policy::PinnedMonthClosePolicy;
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
pub struct MonthCloseStageData {
    /// Stage 0 precheck facts.
    #[serde(default)]
    pub precheck: PrecheckFacts,
    /// Stage 1A asset/lease schedules.
    #[serde(default)]
    pub assets: Vec<AssetScheduleInput>,
    /// Stage 1B prepaid/deferred schedules.
    #[serde(default)]
    pub prepaids: Vec<PrepaidDeferredInput>,
    /// Stage 1C vacation reserve target.
    #[serde(default)]
    pub vacation_reserve: Option<VacationReserveInput>,
    /// Stage 1D AVCO true-up.
    #[serde(default)]
    pub avco_true_up: Option<AvcoTrueUpInput>,
    /// Stage 2 explicit spot FX targets.
    #[serde(default)]
    pub fx_spot_targets: Vec<SpotAccountTarget>,
    /// Stage 3 doubtful debt inputs.
    #[serde(default)]
    pub doubtful_debts: Vec<DoubtfulDebtInput>,
    /// Stage 4 YTD normative expenses.
    #[serde(default)]
    pub normative_expenses: Vec<NormativeExpenseInput>,
    /// Stage 6V quarterly VAT 170 input.
    #[serde(default)]
    pub vat_170: Option<Vat170Input>,
    /// Stage 5..6 cost closing input.
    #[serde(default)]
    pub cost_closing: CostClosingInput,
    /// Stage 7..11 P&L and year-end summary balances.
    #[serde(default)]
    pub pnl_balances: PeriodPnlBalances,
    /// Stage 9 per-object PBU 18/02 inputs.
    #[serde(default)]
    pub deferred_tax_objects: Vec<DeferredTaxObjectInput>,
    /// Stage 9 prior closing balances on `09`/`77`.
    #[serde(default)]
    pub prior_deferred_balances: Vec<PriorDeferredTaxBalance>,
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
    /// Active CoA profile SHA-256.
    pub coa_profile_sha256: String,
    /// Max regular/primary committed sequence.
    pub regular_watermark_seq: i64,
    /// Regular/primary entry count.
    pub regular_entry_count: i64,
    /// Period-end FX rates digest.
    pub fx_rates_digest: String,
    /// Payroll summary & register digest.
    pub payroll: PayrollCloseSummary,
    /// Persisted stage schedule data.
    pub stage_data: MonthCloseStageData,
    /// Current license epoch pinned at run admission.
    pub license_admission_epoch: i64,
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

/// Command `ledger.month_close.policy.configure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigureMonthClosePolicyCommand {
    /// Effective date for CoA validation.
    pub effective_on: BusinessDate,
    /// Pinned policy snapshot.
    pub policy: PinnedMonthClosePolicy,
}

/// Command `ledger.month_close.inputs.set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetMonthCloseInputsCommand {
    /// Book scope.
    pub book_code: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Stage input data.
    pub stage_data: MonthCloseStageData,
}

/// Command `ledger.month_close.run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunMonthCloseCommand {
    /// Book scope.
    pub book_code: BookScope,
    /// Civil month (`YYYY-MM`).
    pub posting_period: String,
    /// Functional currency.
    pub functional_currency: CurrencyCode,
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
    /// Signed PBU 18 §20 residual.
    pub pbu18_identity_residual_minor: i64,
    /// MC-01..MC-36 report.
    pub precheck: PrecheckReport,
}

/// Transaction-bound repository extending [`FxValuationRepository`] and [`PeriodRoutingRepository`].
#[expect(
    async_fn_in_trait,
    reason = "transaction-bound internal repository trait"
)]
pub trait MonthCloseRepository: FxValuationRepository + PeriodRoutingRepository {
    /// Loads pinned month-close policy from `org_setting`.
    async fn load_month_close_policy(
        &mut self,
    ) -> Result<Option<PinnedMonthClosePolicy>, ProblemDetails>;
    /// Persists pinned month-close policy in `org_setting`.
    async fn save_month_close_policy(
        &mut self,
        policy: &PinnedMonthClosePolicy,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Persists structured stage inputs for `(book, period)`.
    async fn save_month_close_stage_data(
        &mut self,
        book: BookScope,
        period: &str,
        data: &MonthCloseStageData,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Acquires period lock and loads active `SUCCEEDED` run if any.
    async fn lock_and_load_active_close_run(
        &mut self,
        book: BookScope,
        period: &str,
    ) -> Result<Option<MonthCloseRunRecord>, ProblemDetails>;
    /// Loads consistent watermarks, digests, payroll summary, and stage inputs.
    async fn load_month_close_bundle(
        &mut self,
        book: BookScope,
        period: &str,
        end: BusinessDate,
    ) -> Result<LoadedCloseBundle, ProblemDetails>;
    /// Inserts new `RUNNING` `fin_month_close_run`.
    async fn admit_close_run(&mut self, run: &MonthCloseRunRecord) -> Result<(), ProblemDetails>;
    /// Records `precheck_36_report_jcs` on the `RUNNING` run.
    async fn record_precheck_report(
        &mut self,
        run_id: &PrefixedUlid,
        jcs: &str,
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
}
