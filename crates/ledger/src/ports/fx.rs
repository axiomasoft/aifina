//! Repository port and typed command/receipt DTOs for multi-mode FX revaluation.

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, RoundingMode,
};
use serde::{Deserialize, Serialize};

use crate::domain::coa::{AccountVersion, BookScope};
use crate::domain::fx::{
    ContractFxRule, ConversionSide, ExchangeQuote, FxPolicySnapshot, FxRevalTrigger,
};
use crate::domain::settlement::OpenItem;
use crate::ports::settlement::SettlementRepository;

/// Filter payload for `fin.fx_revaluations` semantic query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxRevaluationQueryFilter {
    /// Optional accounting book (`RSBU` or `MGMT`).
    #[serde(default)]
    pub book_code: Option<BookScope>,
    /// Optional open item ID.
    #[serde(default)]
    pub open_item_id: Option<PrefixedUlid>,
    /// Optional Stage 2 close run ID.
    #[serde(default)]
    pub close_run_id: Option<PrefixedUlid>,
    /// Optional foreign currency code.
    #[serde(default)]
    pub currency: Option<CurrencyCode>,
    /// Optional valuation date.
    #[serde(default)]
    pub eval_date: Option<BusinessDate>,
}

/// Statutory CoA bindings for monetary FX and UE settlement accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxAccountBindings {
    /// Currency bank/cash account (`52`).
    pub fx_cash_code: String,
    /// Monetary FX AR (`62.21`).
    pub fx_ar_code: String,
    /// Monetary FX AR advance (`62.22`).
    pub fx_ar_advance_code: String,
    /// Monetary FX AP (`60.21`).
    pub fx_ap_code: String,
    /// Monetary FX AP advance (`60.22`).
    pub fx_ap_advance_code: String,
    /// UE AR (`62.31`).
    pub ue_ar_code: String,
    /// UE AR advance (`62.32`).
    pub ue_ar_advance_code: String,
    /// UE AP (`60.31`).
    pub ue_ap_code: String,
    /// UE AP advance (`60.32`).
    pub ue_ap_advance_code: String,
}

/// Pinned org FX configuration stored under `org_setting` (`ledger.fx_policy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedFxConfig {
    /// Pinned valuation policy snapshot.
    pub policy: FxPolicySnapshot,
    /// Pinned FX/UE CoA bindings.
    pub accounts: FxAccountBindings,
}

/// Command to pin org FX policy and FX/UE account bindings (`ledger.fx.policy.configure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigureFxPolicyCommand {
    /// Effective date for account-code resolution.
    pub effective_on: BusinessDate,
    /// Policy snapshot and account bindings.
    pub config: PinnedFxConfig,
}

/// Command to upsert a versioned contractual FX rule (`ledger.fx.contract_rule.upsert`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertContractFxRuleCommand {
    /// Contractual FX rule version.
    pub rule: ContractFxRule,
}

/// Explicit spot-account revaluation target (e.g. `52 USD` or `83.01 USD`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpotAccountTarget {
    /// Account code to revalue.
    pub account_code: String,
    /// Foreign currency of the account balance.
    pub currency: CurrencyCode,
    /// Optional party hot slot.
    #[serde(default)]
    pub party_id: Option<PartyId>,
    /// Optional contract hot slot.
    #[serde(default)]
    pub contract_id: Option<PrefixedUlid>,
    /// Required direction ID.
    pub direction_id: PrefixedUlid,
    /// Required article ID.
    pub article_id: PrefixedUlid,
}

/// Command to run Stage 2 month-end or spot FX revaluation (`ledger.fx.revalue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFxRevaluationCommand {
    /// Target accounting book (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Valuation trigger.
    pub trigger: FxRevalTrigger,
    /// Valuation date.
    pub eval_date: BusinessDate,
    /// Functional reporting currency.
    pub functional_currency: CurrencyCode,
    /// Optional month-end close run ID.
    #[serde(default)]
    pub close_run_id: Option<PrefixedUlid>,
    /// Optional caller source ID for spot uniqueness.
    #[serde(default)]
    pub source_id: Option<String>,
    /// Include all open monetary/UE settlement items.
    #[serde(default = "default_true")]
    pub include_open_items: bool,
    /// Explicit spot-account revaluation targets.
    #[serde(default)]
    pub spot_targets: Vec<SpotAccountTarget>,
    /// Explicit rounding mode.
    pub rounding: RoundingMode,
}

const fn default_true() -> bool {
    true
}

/// Command to post a bank currency conversion deal (`ledger.fx.convert`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertCurrencyCommand {
    /// Source bank deal document ID.
    pub document_id: DocumentId,
    /// Buy or sell foreign currency.
    pub side: ConversionSide,
    /// Deal date.
    pub deal_date: BusinessDate,
    /// Foreign currency amount.
    pub foreign_amount: Money,
    /// Bank-settled functional currency amount.
    pub bank_amount: Money,
    /// Explicit rounding mode.
    pub rounding: RoundingMode,
    /// Required direction ID.
    pub direction_id: PrefixedUlid,
    /// Required article ID.
    pub article_id: PrefixedUlid,
}

/// WORM audit record persisted in `fin_fx_revaluation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxRevaluationRecord {
    /// Fact ID (`fxr_...`).
    pub id: PrefixedUlid,
    /// Organization ID.
    pub org_id: OrgId,
    /// Book code (`RSBU` or `MGMT`).
    pub book_code: BookScope,
    /// Trigger kind.
    pub reval_trigger: FxRevalTrigger,
    /// Valuation date.
    pub eval_date: BusinessDate,
    /// Optional month-end close run ID.
    #[serde(default)]
    pub close_run_id: Option<PrefixedUlid>,
    /// Idempotent source identifier.
    pub source_id: String,
    /// Original fact ID when this row is a reversal.
    #[serde(default)]
    pub reversal_of_id: Option<PrefixedUlid>,
    /// Revalued account version ID.
    pub account_version_id: PrefixedUlid,
    /// Optional open item ID (`None` for spot accounts).
    #[serde(default)]
    pub open_item_id: Option<PrefixedUlid>,
    /// Optional contractual FX rule ID.
    #[serde(default)]
    pub contract_fx_rule_id: Option<PrefixedUlid>,
    /// Exchange quote reference.
    pub rate_ref: String,
    /// Quote calendar date.
    pub rate_date: BusinessDate,
    /// Foreign currency.
    pub currency: CurrencyCode,
    /// Functional currency.
    pub functional_currency: CurrencyCode,
    /// Foreign position magnitude.
    pub foreign_amount: Money,
    /// Previous `rate_nano`.
    pub prev_rate_nano: i64,
    /// Effective new `rate_nano`.
    pub new_rate_nano: i64,
    /// Quote unit scale (`1/10/100/1000`).
    pub unit_scale: i64,
    /// Previous BU base.
    pub prev_bu_base: Money,
    /// New BU base.
    pub new_bu_base: Money,
    /// Signed BU delta.
    pub delta_bu: Money,
    /// Previous NU base.
    pub prev_nu_base: Money,
    /// New NU base.
    pub new_nu_base: Money,
    /// Signed NU base delta.
    pub delta_nu_base: Money,
    /// Settled historical NU slice.
    pub settled_nu_hist: Money,
    /// Signed realized NU delta.
    pub delta_nu_realized: Money,
    /// Optional BU journal entry ID.
    #[serde(default)]
    pub bu_entry_id: Option<JournalEntryId>,
    /// Optional NU journal entry ID.
    #[serde(default)]
    pub nu_entry_id: Option<JournalEntryId>,
    /// Active pack SHA-256.
    pub pack_sha256: String,
    /// Active policy snapshot hash.
    pub rule_snapshot_hash: String,
    /// Creation timestamp (epoch ms).
    pub created_at_ms: i64,
}

/// Receipt returned by `ledger.fx.revalue`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxRevaluationReceipt {
    /// Primary entry ID for host outbox correlation.
    pub entry_id: Option<JournalEntryId>,
    /// Echoed close run ID.
    pub close_run_id: Option<PrefixedUlid>,
    /// Count of superseded facts reversed.
    pub reversed_count: usize,
    /// Inserted WORM fact IDs.
    pub revaluation_ids: Vec<PrefixedUlid>,
    /// Sealed journal entry IDs.
    pub entry_ids: Vec<JournalEntryId>,
}

/// Receipt returned by `ledger.fx.convert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxConversionReceipt {
    /// Sealed RSBU entry ID.
    pub entry_id: JournalEntryId,
    /// Foreign amount at official rate.
    pub cbr_amount: Money,
    /// Signed spread.
    pub signed_spread: Money,
    /// KUDIR income.
    pub kudir_income: Money,
    /// KUDIR deductible expense.
    pub kudir_expense: Money,
    /// True if single-source KUDIR outbox event emitted.
    pub kudir_event_emitted: bool,
    /// Optional spot revaluation fact ID committed for the affected FX cash account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot_revaluation_id: Option<PrefixedUlid>,
    /// Optional spot revaluation journal entry ID committed for the affected FX cash account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot_reval_entry_id: Option<JournalEntryId>,
}

/// Aggregated spot-account carrying balance and stored functional-currency check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpotAccountBalance {
    /// Net signed foreign amount in minor units.
    pub foreign_minor: i64,
    /// Net signed BU functional base in minor units.
    pub bu_base_minor: i64,
    /// Net signed NU functional base in minor units.
    pub nu_base_minor: i64,
    /// Stored functional currency of sealed lines (`None` when account has 0 lines).
    pub functional_currency: Option<CurrencyCode>,
    /// Count of distinct functional currencies observed on sealed lines.
    pub distinct_func_currencies: i64,
}

impl SpotAccountBalance {
    /// Rejects revaluation when stored lines carry a different or mixed functional currency.
    pub fn validate_functional_currency(
        &self,
        target: CurrencyCode,
        account_code: &str,
    ) -> Result<(), ProblemDetails> {
        if self.distinct_func_currencies > 1
            || self.functional_currency.is_some_and(|fc| fc != target)
        {
            return Err(crate::domain::fx::fx_error(
                "aifina.ledger.functional_currency_mismatch",
                format!(
                    "spot account `{account_code}` carried in different functional currency than `{target}`"
                ),
                422,
            ));
        }
        Ok(())
    }
}

/// Single-source KUDIR event written to `sync_outbox` (`item_type = 'tax.kudir.fx_spread'`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KudirSpreadEvent {
    /// Unique deal source ID.
    pub source_id: String,
    /// Sealed RSBU journal entry ID.
    pub entry_id: JournalEntryId,
    /// Deal date.
    pub deal_date: BusinessDate,
    /// KUDIR taxable income.
    pub kudir_income: Money,
    /// KUDIR deductible expense.
    pub kudir_expense: Money,
    /// Optional expense category (`FX_SPREAD_PP45`).
    pub expense_category: Option<String>,
    /// Active pack SHA-256.
    pub pack_sha256: String,
    /// Active policy snapshot hash.
    pub rule_snapshot_hash: String,
}

/// Open item enriched with its source account version and analytics.
#[derive(Debug, Clone)]
pub struct FxOpenItemBasis {
    /// Open item row.
    pub item: OpenItem,
    /// Source account version.
    pub account_version: AccountVersion,
    /// Source direction ID.
    pub direction_id: PrefixedUlid,
    /// Source article ID.
    pub article_id: PrefixedUlid,
}

/// Transaction-bound repository extending [`SettlementRepository`] with FX valuation persistence.
#[expect(
    async_fn_in_trait,
    reason = "transaction-bound internal repository trait"
)]
pub trait FxValuationRepository: SettlementRepository {
    /// Loads org's pinned FX policy + FX/UE account bindings.
    async fn load_fx_config(&mut self) -> Result<Option<PinnedFxConfig>, ProblemDetails>;
    /// Persists org's pinned FX configuration.
    async fn save_fx_config(
        &mut self,
        config: &PinnedFxConfig,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
    /// Loads ISO minor-unit exponent (`0..=4`) from `ref_currency`.
    async fn load_currency_exponent(
        &mut self,
        currency: CurrencyCode,
    ) -> Result<u8, ProblemDetails>;
    /// Loads latest quote on or before `on_or_before` from `ref_exchange_rate`.
    async fn load_exchange_quote(
        &mut self,
        from: CurrencyCode,
        to: CurrencyCode,
        on_or_before: BusinessDate,
    ) -> Result<ExchangeQuote, ProblemDetails>;
    /// Loads contract currency and effective `fin_contract_fx_rule` version.
    async fn load_contract_fx_rule(
        &mut self,
        contract_id: &PrefixedUlid,
        as_of: BusinessDate,
        now_ms: i64,
    ) -> Result<(CurrencyCode, ContractFxRule), ProblemDetails>;
    /// Supersedes prior active rule and inserts a new `fin_contract_fx_rule` version.
    async fn save_contract_fx_rule(
        &mut self,
        rule: &ContractFxRule,
        now_ms: i64,
    ) -> Result<PrefixedUlid, ProblemDetails>;
    /// Loads open items eligible for Stage 2 revaluation.
    async fn load_open_items_for_reval(
        &mut self,
        book_code: BookScope,
        eval_date: BusinessDate,
    ) -> Result<Vec<FxOpenItemBasis>, ProblemDetails>;
    /// Loads source account version & analytics for a single open item.
    async fn load_open_item_basis(
        &mut self,
        item: &OpenItem,
    ) -> Result<FxOpenItemBasis, ProblemDetails>;
    /// Serializes concurrent spot revaluations on `(org, book, account, currency)`.
    async fn lock_spot_account(
        &mut self,
        book_code: BookScope,
        account_code: &str,
        currency: CurrencyCode,
    ) -> Result<(), ProblemDetails>;
    /// Loads carrying balance and stored functional currency for a spot account.
    async fn load_spot_account_balance(
        &mut self,
        book_code: BookScope,
        account_code: &str,
        currency: CurrencyCode,
        eval_date: BusinessDate,
    ) -> Result<SpotAccountBalance, ProblemDetails>;
    /// Loads active unreversed Stage 2 facts for `(book, eval_date, optional close_run_id)`.
    async fn load_active_stage2_revaluations(
        &mut self,
        book_code: BookScope,
        eval_date: BusinessDate,
        close_run_id: Option<&PrefixedUlid>,
    ) -> Result<Vec<FxRevaluationRecord>, ProblemDetails>;
    /// Loads active unreversed facts linked to `source_id`.
    async fn load_active_revaluations_by_source(
        &mut self,
        source_id: &str,
    ) -> Result<Vec<FxRevaluationRecord>, ProblemDetails>;
    /// Inserts one WORM `fin_fx_revaluation` fact (DB trigger updates `fin_open_item`).
    async fn insert_fx_revaluation(
        &mut self,
        record: &FxRevaluationRecord,
    ) -> Result<(), ProblemDetails>;
    /// Emits a single-source KUDIR spread outbox record.
    async fn record_kudir_spread_event(
        &mut self,
        event: &KudirSpreadEvent,
        now_ms: i64,
    ) -> Result<(), ProblemDetails>;
}
