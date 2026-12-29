//! Built-in first-party `aifina.core.erp` module exposing the complete 1C operational
//! lifecycle over the 9-barrier HTTP command/query pipeline (`POST /api/v1/metadata/commands/*`,
//! `GET /api/v1/metadata/views/*`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PageRequest, PartyId, PrefixedUlid,
    ProblemDetails, QtyMicro, RationalRate, RoundingMode, TenantCtx, TrustTier,
};
use aifina_ports::BoxFuture;
use aifina_sdk::aifina_sdk_forms::PrintOutputFormat;
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, DocumentBuilder, InfoRegisterBuilder, NumberResetScope,
    field_money, field_ref,
};
use aifina_sdk::erp_sdk_ports::{
    AbilitySensitivity, AbilityWriteTier, Command, CommandHandler, Query, QueryHandler,
};
use aifina_sdk::{AifinaHost, AifinaModuleBuilder, BuiltAifinaModule};
use aifina_sdk_accounting::{
    FindingSeverity, PERIOD_LOCKED_THROUGH_SETTING_KEY, ReadinessFinding, evaluate_readiness,
};
use aifina_sdk_domain::ids::{
    AccountId, CatalogEntryId, ContractId, ItemSkuId, PaymentRequestId, WarehouseId,
};
use aifina_sdk_domain::{
    AccountKind, AccountPlanPort, AccountRecord, BudgetLimitSnapshot, CatalogEntry, CatalogQuery,
    ContractRecord, CurrencyRatePort, CurrencyRateRecord, CustomCatalogPort, DirectionRecord,
    DocumentDraft, DocumentQuery, DocumentRecord, DocumentStorePort, LedgerPostingPort,
    OpeningBalanceLine, OpeningBalanceLoaderPort, OrgBankAccount, OrgDirectoryPort, OrgRecord,
    OrgSigner, PartyDirectoryPort, PartyKind, PartyRecord, PaymentRequestDraft,
    PaymentRequestRecord, PrintFormPort, PrintRenderReceipt, PrintRenderRequest, ReportQueryPort,
    ReportQueryRequest, ReportResultSet, SettingsStorePort, StockCatalogPort, StockItemRecord,
    TaxCalculationPort, TaxRegimeSnapshot, TreasuryPort, WarehouseRecord,
};
use aifina_sdk_reporting::{DrilldownPayload, DrilldownUri};
use aifina_sdk_workflow::{
    AccumulationDelta, DocumentPostingHook,
    DocumentStatus, InfoRegisterWrite, LedgerLeg, PostingCommitPlan, PostingContext, PostingSide,
    RegisterSign,
};
use aifina_store_sqlite::sdk_adapters::SqliteSdkStore;
use aifina_sdk_documents::{DerivationRule, DocumentDerivationEngine};
use aifina_sdk_tax_core::compute_tax_amount;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Accumulation register key for physical inventory stock.
pub const CORE_STOCK_REG: &str = "core.stock";
/// Bitemporal info register key for item pricing.
pub const CORE_PRICES_REG: &str = "core.prices";
/// Purchase order document kind key.
pub const DOC_PURCHASE_ORDER: &str = "core.purchase_order";
/// Goods receipt document kind key.
pub const DOC_GOODS_RECEIPT: &str = "core.goods_receipt";
/// Sales invoice document kind key.
pub const DOC_SALES_INVOICE: &str = "core.sales_invoice";

/// Late-bound handle giving command handlers access to the live [`AifinaHost`].
#[derive(Default)]
pub struct CoreErpHostHandle {
    host: RwLock<Option<std::sync::Weak<AifinaHost>>>,
}

impl CoreErpHostHandle {
    /// Binds the live [`AifinaHost`] weak reference after `AifinaHostBuilder::build`.
    pub fn bind(&self, host: &Arc<AifinaHost>) {
        if let Ok(mut g) = self.host.write() {
            *g = Some(Arc::downgrade(host));
        }
    }

    fn require_host(&self) -> Result<Arc<AifinaHost>, ProblemDetails> {
        self.host
            .read()
            .map_err(|_| ProblemDetails::from_code("aifina.infra.lock", "host handle poisoned"))?
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| {
                ProblemDetails::from_code("aifina.sdk.host_unready", "AifinaHost not bound")
                    .with_status(503)
            })
    }
}

struct CoreGoodsReceiptHook;

impl DocumentPostingHook for CoreGoodsReceiptHook {
    fn hook_id(&self) -> &str {
        "core.goods_receipt.hook"
    }

    fn doc_kinds(&self) -> &[String] {
        static KINDS: OnceLock<Vec<String>> = OnceLock::new();
        KINDS.get_or_init(|| vec![DOC_GOODS_RECEIPT.to_owned()])
    }

    fn build_posting_plan<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<PostingCommitPlan, ProblemDetails>> {
        Box::pin(async move {
            let cur_s = ctx.payload["total"]["currency"].as_str().unwrap_or("RUB");
            let cur = CurrencyCode::parse(cur_s)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_currency", e.to_string()))?;
            let gross_minor = parse_minor_from_json(&ctx.payload["total"])?;
            let gross = Money::new(gross_minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_amount", e.to_string()))?;
            let tax_q = compute_tax_amount(
                gross,
                RationalRate::new(20, 100)
                    .map_err(|e| ProblemDetails::from_code("aifina.tax.bad_rate", e.to_string()))?,
                true,
                RoundingMode::HalfUp,
            )?;
            let sku = ctx.payload["lines"][0]["sku"]
                .as_str()
                .unwrap_or("SKU-1")
                .to_owned();
            let qty_raw = ctx.payload["lines"][0]["qty_micro"]
                .as_i64()
                .unwrap_or(QtyMicro::SCALE);
            let dims = BTreeMap::from([("item".to_owned(), sku)]);
            Ok(PostingCommitPlan {
                document_id: ctx.document_id.clone(),
                doc_kind: ctx.doc_kind.clone(),
                economic_date: ctx.economic_date,
                ledger_legs: vec![
                    make_leg(1, "41.01", PostingSide::Debit, tax_q.net, "Goods received", dims.clone())?,
                    make_leg(2, "19.03", PostingSide::Debit, tax_q.tax, "Input VAT", BTreeMap::new())?,
                    make_leg(3, "60.01", PostingSide::Credit, tax_q.gross, "Supplier payable", BTreeMap::new())?,
                ],
                accumulation_deltas: vec![AccumulationDelta {
                    register_key: CORE_STOCK_REG.to_owned(),
                    sign: RegisterSign::Receipt,
                    dimensions: dims.clone(),
                    money_deltas: BTreeMap::from([("cost".to_owned(), tax_q.net)]),
                    qty_deltas: BTreeMap::from([("qty".to_owned(), QtyMicro(qty_raw))]),
                }],
                info_writes: vec![InfoRegisterWrite {
                    register_key: CORE_PRICES_REG.to_owned(),
                    valid_from: ctx.economic_date,
                    dimensions: dims,
                    values: BTreeMap::from([("unit_price".to_owned(), json!(tax_q.net.minor))]),
                }],
                document_links: Vec::new(),
            })
        })
    }
}

struct CoreSalesInvoiceHook;

impl DocumentPostingHook for CoreSalesInvoiceHook {
    fn hook_id(&self) -> &str {
        "core.sales_invoice.hook"
    }

    fn doc_kinds(&self) -> &[String] {
        static KINDS: OnceLock<Vec<String>> = OnceLock::new();
        KINDS.get_or_init(|| vec![DOC_SALES_INVOICE.to_owned()])
    }

    fn build_posting_plan<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<PostingCommitPlan, ProblemDetails>> {
        Box::pin(async move {
            let cur_s = ctx.payload["total"]["currency"].as_str().unwrap_or("RUB");
            let cur = CurrencyCode::parse(cur_s)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_currency", e.to_string()))?;
            let gross_minor = parse_minor_from_json(&ctx.payload["total"])?;
            let cogs_minor = ctx.payload["header"]["cogsMinor"].as_i64().unwrap_or(0);
            let sku = ctx.payload["lines"][0]["sku"]
                .as_str()
                .unwrap_or("SKU-1")
                .to_owned();
            let qty_raw = ctx.payload["lines"][0]["qty_micro"]
                .as_i64()
                .unwrap_or(QtyMicro::SCALE);
            let rev = Money::new(gross_minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_amount", e.to_string()))?;
            let cogs = Money::new(cogs_minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_amount", e.to_string()))?;
            let dims = BTreeMap::from([("item".to_owned(), sku)]);
            let mut legs = vec![
                make_leg(10, "62.01", PostingSide::Debit, rev, "Customer receivable", BTreeMap::new())?,
                make_leg(11, "90.01", PostingSide::Credit, rev, "Sales revenue", BTreeMap::new())?,
            ];
            if cogs_minor > 0 {
                legs.push(make_leg(12, "90.02", PostingSide::Debit, cogs, "COGS", dims.clone())?);
                legs.push(make_leg(13, "41.01", PostingSide::Credit, cogs, "Inventory issued", dims.clone())?);
            }
            Ok(PostingCommitPlan {
                document_id: ctx.document_id.clone(),
                doc_kind: ctx.doc_kind.clone(),
                economic_date: ctx.economic_date,
                ledger_legs: legs,
                accumulation_deltas: vec![AccumulationDelta {
                    register_key: CORE_STOCK_REG.to_owned(),
                    sign: RegisterSign::Expense,
                    dimensions: dims,
                    money_deltas: BTreeMap::from([("cost".to_owned(), cogs)]),
                    qty_deltas: BTreeMap::from([("qty".to_owned(), QtyMicro(qty_raw))]),
                }],
                info_writes: Vec::new(),
                document_links: Vec::new(),
            })
        })
    }
}

fn make_leg(
    seq: u64,
    account: &str,
    side: PostingSide,
    amount: Money,
    memo: &str,
    dimensions: BTreeMap<String, String>,
) -> Result<LedgerLeg, ProblemDetails> {
    Ok(LedgerLeg {
        line_id: PrefixedUlid::from_parts("jln", 1_700_000_000_000, 0, seq)
            .map_err(|e| ProblemDetails::from_code("aifina.infra.id", e.to_string()))?,
        account_code: account.to_owned(),
        side,
        amount,
        memo: memo.to_owned(),
        dimensions,
    })
}

fn parse_minor_from_json(v: &Value) -> Result<i64, ProblemDetails> {
    v["minor"]
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .or_else(|| v["minor"].as_i64())
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "missing money minor")
                .with_status(422)
        })
}

fn parse_date(s: &str) -> Result<BusinessDate, ProblemDetails> {
    BusinessDate::parse(s)
        .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_date", e.to_string()).with_status(422))
}

fn parse_cur(s: &str) -> Result<CurrencyCode, ProblemDetails> {
    CurrencyCode::parse(s)
        .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_currency", e.to_string()).with_status(422))
}

fn default_page() -> PageRequest {
    PageRequest {
        cursor: None,
        limit: 100,
        sort: Vec::new(),
    }
}

// -----------------------------------------------------------------------------
// Commands & Queries DTOs
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgProfileUpsertCmd {
    name: String,
    base_currency: String,
    #[serde(default)]
    tax_code: Option<String>,
    #[serde(default)]
    legal_address: Option<String>,
    #[serde(default)]
    tax_regime_code: Option<String>,
    #[serde(default)]
    accounting_policy: BTreeMap<String, Value>,
    #[serde(default)]
    bank_accounts: Vec<OrgBankAccount>,
    #[serde(default)]
    signers: Vec<OrgSigner>,
    #[serde(default)]
    is_demo: bool,
}
impl Command for OrgProfileUpsertCmd {
    const KEY: &'static str = "org.profile.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.profile.update");
    type Output = OrgRecord;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct EmptyQuery {}
impl Query for EmptyQuery {
    const KEY: &'static str = "org.profile.get";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.profile.read");
    type Output = Option<OrgRecord>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgDirectionUpsertCmd {
    direction_id: String,
    title: String,
    #[serde(default = "default_true")]
    active: bool,
}
const fn default_true() -> bool {
    true
}
impl Command for OrgDirectionUpsertCmd {
    const KEY: &'static str = "org.direction.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.direction.manage");
    type Output = DirectionRecord;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OrgDirectionsListQuery {}
impl Query for OrgDirectionsListQuery {
    const KEY: &'static str = "org.directions.list";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.profile.read");
    type Output = Vec<DirectionRecord>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaxRegimeSetCmd {
    regime_code: String,
    effective_from: String,
    rate_num: i64,
    rate_den: i64,
    currency: String,
}
impl Command for TaxRegimeSetCmd {
    const KEY: &'static str = "tax.regime.set";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.profile.update");
    type Output = TaxRegimeSnapshot;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CoaAccountUpsertCmd {
    #[serde(default)]
    account_id: Option<String>,
    code: String,
    title: String,
    kind: AccountKind,
    #[serde(default)]
    dimension_keys: Vec<String>,
    #[serde(default = "default_true")]
    postable: bool,
}
impl Command for CoaAccountUpsertCmd {
    const KEY: &'static str = "coa.account.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ledger.coa.manage");
    type Output = AccountRecord;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CoaListQuery {}
impl Query for CoaListQuery {
    const KEY: &'static str = "coa.list";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ledger.coa.read");
    type Output = Vec<AccountRecord>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FxRateSetCmd {
    base_currency: String,
    quote_currency: String,
    effective_date: String,
    rate_num: i64,
    rate_den: i64,
}
impl Command for FxRateSetCmd {
    const KEY: &'static str = "fx.rate.set";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ledger.coa.manage");
    type Output = CurrencyRateRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartyUpsertCmd {
    #[serde(default)]
    party_id: Option<String>,
    kind: PartyKind,
    name: String,
    #[serde(default)]
    tax_code: Option<String>,
    default_currency: String,
    #[serde(default = "default_true")]
    active: bool,
}
impl Command for PartyUpsertCmd {
    const KEY: &'static str = "party.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.upsert");
    type Output = PartyRecord;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartySearchQuery {
    #[serde(default)]
    text: String,
}
impl Query for PartySearchQuery {
    const KEY: &'static str = "party.search";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.read");
    type Output = Vec<PartyRecord>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContractUpsertCmd {
    #[serde(default)]
    contract_id: Option<String>,
    party_id: String,
    number: String,
    title: String,
    currency: String,
    valid_from: String,
    #[serde(default)]
    credit_limit: Option<Money>,
}
impl Command for ContractUpsertCmd {
    const KEY: &'static str = "contract.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.upsert");
    type Output = ContractRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StockItemUpsertCmd {
    #[serde(default)]
    item_id: Option<String>,
    sku: String,
    title: String,
    uom: String,
    #[serde(default = "default_true")]
    is_stocked: bool,
    #[serde(default = "default_inv_acc")]
    default_account_code: String,
}
fn default_inv_acc() -> String {
    "41.01".to_owned()
}
impl Command for StockItemUpsertCmd {
    const KEY: &'static str = "stock.item.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.upsert");
    type Output = StockItemRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StockWarehouseUpsertCmd {
    #[serde(default)]
    warehouse_id: Option<String>,
    code: String,
    title: String,
    #[serde(default = "default_true")]
    active: bool,
}
impl Command for StockWarehouseUpsertCmd {
    const KEY: &'static str = "stock.warehouse.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.upsert");
    type Output = WarehouseRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogUpsertCmd {
    #[serde(default)]
    id: Option<String>,
    catalog_key: String,
    code: String,
    title: String,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    owner_id: Option<String>,
    #[serde(default)]
    is_folder: bool,
    #[serde(default)]
    fields: BTreeMap<String, Value>,
    #[serde(default = "default_true")]
    active: bool,
}
impl Command for CatalogUpsertCmd {
    const KEY: &'static str = "sdk.catalog.upsert";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.upsert");
    type Output = CatalogEntry;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogQueryReq {
    catalog_key: String,
    #[serde(default)]
    search: Option<String>,
}
impl Query for CatalogQueryReq {
    const KEY: &'static str = "sdk.catalog.query";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.read");
    type Output = Vec<CatalogEntry>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogTreeReq {
    catalog_key: String,
    #[serde(default)]
    parent_id: Option<String>,
}
impl Query for CatalogTreeReq {
    const KEY: &'static str = "sdk.catalog.tree";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.party.read");
    type Output = Vec<CatalogEntry>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpeningBalancesLoadCmd {
    batch_id: String,
    as_of: String,
    lines: Vec<OpeningBalanceLine>,
}
impl Command for OpeningBalancesLoadCmd {
    const KEY: &'static str = "opening.balances.load";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.migration.execute");
    type Output = aifina_sdk_domain::OpeningBalanceImportReceipt;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocSaveDraftCmd {
    #[serde(default)]
    id: Option<String>,
    doc_kind: String,
    economic_date: String,
    #[serde(default)]
    party_id: Option<String>,
    currency: String,
    total_minor: i64,
    #[serde(default)]
    header: Value,
    #[serde(default)]
    lines: Vec<Value>,
}
impl Command for DocSaveDraftCmd {
    const KEY: &'static str = "sdk.doc.save_draft";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.draft");
    type Output = DocumentRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocGetQuery {
    document_id: String,
}
impl Query for DocGetQuery {
    const KEY: &'static str = "sdk.doc.get";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.read");
    type Output = Option<DocumentRecord>;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocListQuery {
    #[serde(default)]
    doc_kind: Option<String>,
}
impl Query for DocListQuery {
    const KEY: &'static str = "sdk.doc.list";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.read");
    type Output = Vec<DocumentRecord>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocDeriveCmd {
    source_document_id: String,
    target_kind: String,
    economic_date: String,
    #[serde(default)]
    already_closed_micro: Vec<i64>,
}
impl Command for DocDeriveCmd {
    const KEY: &'static str = "sdk.doc.derive";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.draft");
    type Output = DocumentRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocPostCmd {
    document_id: String,
    idempotency_key: String,
}
impl Command for DocPostCmd {
    const KEY: &'static str = "sdk.doc.post";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.post");
    type Output = DocumentRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocReverseCmd {
    document_id: String,
    reversal_date: String,
    idempotency_key: String,
}
impl Command for DocReverseCmd {
    const KEY: &'static str = "sdk.doc.reverse";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.post");
    type Output = DocumentRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocArchiveCmd {
    document_id: String,
}
impl Command for DocArchiveCmd {
    const KEY: &'static str = "sdk.doc.archive";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.draft");
    type Output = bool;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BudgetSetCmd {
    budget_code: String,
    period: String,
    currency: String,
    limit_minor: i64,
}
impl Command for BudgetSetCmd {
    const KEY: &'static str = "sdk.treasury.budget.set";
    const REQUIRED_ABILITY: Option<&'static str> = Some("org.profile.update");
    type Output = BudgetLimitSnapshot;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PaymentReqCreateCmd {
    #[serde(default)]
    source_document_id: Option<String>,
    party_id: String,
    currency: String,
    amount_minor: i64,
    due_date: String,
    budget_code: String,
    purpose: String,
}
impl Command for PaymentReqCreateCmd {
    const KEY: &'static str = "sdk.treasury.payment_request.create";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.draft");
    type Output = PaymentRequestRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PaymentReqTransitionCmd {
    request_id: String,
    next_status: String,
}
impl Command for PaymentReqTransitionCmd {
    const KEY: &'static str = "sdk.treasury.payment_request.transition";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.post");
    type Output = PaymentRequestRecord;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeriodReadinessQuery {
    period: String,
    as_of: String,
}
impl Query for PeriodReadinessQuery {
    const KEY: &'static str = "sdk.period.readiness";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ledger.entry.read");
    type Output = aifina_sdk_accounting::PeriodCloseReadinessReport;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeriodCloseCmd {
    locked_through: String,
}
impl Command for PeriodCloseCmd {
    const KEY: &'static str = "sdk.period.close";
    const REQUIRED_ABILITY: Option<&'static str> = Some("sdk.period.close");
    type Output = String;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportRunQuery {
    report_key: String,
    from_date: String,
    to_date: String,
    #[serde(default)]
    filters: BTreeMap<String, Value>,
}
impl Query for ReportRunQuery {
    const KEY: &'static str = "sdk.report.run";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ledger.entry.read");
    type Output = ReportResultSet;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DrilldownVerifyQuery {
    uri: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DrilldownVerifyResult {
    valid: bool,
    payload: DrilldownPayload,
}
impl Query for DrilldownVerifyQuery {
    const KEY: &'static str = "sdk.report.drilldown.verify";
    const REQUIRED_ABILITY: Option<&'static str> = Some("ledger.entry.read");
    type Output = DrilldownVerifyResult;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrintRenderCmd {
    template_key: String,
    document_id: String,
    format: PrintOutputFormat,
    #[serde(default)]
    params: BTreeMap<String, Value>,
}
impl Command for PrintRenderCmd {
    const KEY: &'static str = "sdk.print.render";
    const REQUIRED_ABILITY: Option<&'static str> = Some("doc.primary.read");
    type Output = PrintRenderReceipt;
}

// -----------------------------------------------------------------------------
// Handler wrapper
// -----------------------------------------------------------------------------

#[derive(Clone)]
struct CoreErpHandler {
    store: Arc<SqliteSdkStore>,
    host_handle: Arc<CoreErpHostHandle>,
}

impl CommandHandler<OrgProfileUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: OrgProfileUpsertCmd,
    ) -> BoxFuture<'a, Result<OrgRecord, ProblemDetails>> {
        Box::pin(async move {
            let org = OrgRecord {
                org_id: ctx.org_id.clone(),
                name: cmd.name,
                base_currency: parse_cur(&cmd.base_currency)?,
                parent_org_id: None,
                active: true,
                tax_code: cmd.tax_code,
                legal_address: cmd.legal_address,
                tax_regime_code: cmd.tax_regime_code,
                accounting_policy: cmd.accounting_policy,
                bank_accounts: cmd.bank_accounts,
                signers: cmd.signers,
                version: 0,
                is_demo: cmd.is_demo,
            };
            self.store.upsert_org(ctx, org).await
        })
    }
}

impl QueryHandler<EmptyQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _q: EmptyQuery,
    ) -> BoxFuture<'a, Result<Option<OrgRecord>, ProblemDetails>> {
        Box::pin(async move { self.store.get_org(ctx, &ctx.org_id).await })
    }
}

impl CommandHandler<OrgDirectionUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: OrgDirectionUpsertCmd,
    ) -> BoxFuture<'a, Result<DirectionRecord, ProblemDetails>> {
        Box::pin(async move {
            self.store
                .upsert_direction(
                    ctx,
                    DirectionRecord {
                        direction_id: cmd.direction_id,
                        title: cmd.title,
                        active: cmd.active,
                    },
                )
                .await
        })
    }
}

impl QueryHandler<OrgDirectionsListQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _q: OrgDirectionsListQuery,
    ) -> BoxFuture<'a, Result<Vec<DirectionRecord>, ProblemDetails>> {
        Box::pin(async move { self.store.list_directions(ctx).await })
    }
}

impl CommandHandler<TaxRegimeSetCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: TaxRegimeSetCmd,
    ) -> BoxFuture<'a, Result<TaxRegimeSnapshot, ProblemDetails>> {
        Box::pin(async move {
            self.store
                .set_active_regime(
                    ctx,
                    TaxRegimeSnapshot {
                        regime_code: cmd.regime_code,
                        effective_from: parse_date(&cmd.effective_from)?,
                        default_rate: RationalRate::new(cmd.rate_num, cmd.rate_den)
                            .map_err(|e| ProblemDetails::from_code("aifina.tax.bad_rate", e.to_string()).with_status(422))?,
                        currency: parse_cur(&cmd.currency)?,
                    },
                )
                .await
        })
    }
}

impl CommandHandler<CoaAccountUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: CoaAccountUpsertCmd,
    ) -> BoxFuture<'a, Result<AccountRecord, ProblemDetails>> {
        Box::pin(async move {
            let aid = match cmd.account_id {
                Some(s) => AccountId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?,
                None => AccountId::from_parts(1_700_000_000_000, 0, stable_hash_u64(&cmd.code)),
            };
            self.store
                .upsert_account(
                    ctx,
                    AccountRecord {
                        account_id: aid,
                        code: cmd.code,
                        title: cmd.title,
                        kind: cmd.kind,
                        dimension_keys: cmd.dimension_keys,
                        postable: cmd.postable,
                    },
                )
                .await
        })
    }
}

impl QueryHandler<CoaListQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _q: CoaListQuery,
    ) -> BoxFuture<'a, Result<Vec<AccountRecord>, ProblemDetails>> {
        Box::pin(async move { self.store.list_accounts(ctx).await })
    }
}

impl CommandHandler<FxRateSetCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: FxRateSetCmd,
    ) -> BoxFuture<'a, Result<CurrencyRateRecord, ProblemDetails>> {
        Box::pin(async move {
            self.store
                .set_rate(
                    ctx,
                    CurrencyRateRecord {
                        base_currency: parse_cur(&cmd.base_currency)?,
                        quote_currency: parse_cur(&cmd.quote_currency)?,
                        effective_date: parse_date(&cmd.effective_date)?,
                        rate: RationalRate::new(cmd.rate_num, cmd.rate_den)
                            .map_err(|e| ProblemDetails::from_code("aifina.fx.bad_rate", e.to_string()).with_status(422))?,
                    },
                )
                .await
        })
    }
}

impl CommandHandler<PartyUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: PartyUpsertCmd,
    ) -> BoxFuture<'a, Result<PartyRecord, ProblemDetails>> {
        Box::pin(async move {
            let pid = match cmd.party_id {
                Some(s) => PartyId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?,
                None => PartyId::from_parts(1_700_000_000_000, 0, stable_hash_u64(&cmd.name)),
            };
            self.store
                .upsert_party(
                    ctx,
                    PartyRecord {
                        party_id: pid,
                        kind: cmd.kind,
                        name: cmd.name,
                        tax_code: cmd.tax_code,
                        default_currency: parse_cur(&cmd.default_currency)?,
                        active: cmd.active,
                    },
                )
                .await
        })
    }
}

impl QueryHandler<PartySearchQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: PartySearchQuery,
    ) -> BoxFuture<'a, Result<Vec<PartyRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .store
                .search_parties(ctx, &q.text, default_page())
                .await?
                .items)
        })
    }
}

impl CommandHandler<ContractUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: ContractUpsertCmd,
    ) -> BoxFuture<'a, Result<ContractRecord, ProblemDetails>> {
        Box::pin(async move {
            let cid = match cmd.contract_id {
                Some(s) => ContractId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?,
                None => ContractId::from_parts(1_700_000_000_000, 0, stable_hash_u64(&cmd.number)),
            };
            let pid = PartyId::parse(&cmd.party_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            self.store
                .upsert_contract(
                    ctx,
                    ContractRecord {
                        contract_id: cid,
                        party_id: pid,
                        number: cmd.number,
                        title: cmd.title,
                        currency: parse_cur(&cmd.currency)?,
                        valid_from: parse_date(&cmd.valid_from)?,
                        credit_limit: cmd.credit_limit,
                        version: 1,
                    },
                )
                .await
        })
    }
}

impl CommandHandler<StockItemUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: StockItemUpsertCmd,
    ) -> BoxFuture<'a, Result<StockItemRecord, ProblemDetails>> {
        Box::pin(async move {
            let iid = match cmd.item_id {
                Some(s) => ItemSkuId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?,
                None => ItemSkuId::from_parts(1_700_000_000_000, 0, stable_hash_u64(&cmd.sku)),
            };
            self.store
                .upsert_item(
                    ctx,
                    StockItemRecord {
                        item_id: iid,
                        sku: cmd.sku,
                        title: cmd.title,
                        uom: cmd.uom,
                        is_stocked: cmd.is_stocked,
                        default_account_code: cmd.default_account_code,
                    },
                )
                .await
        })
    }
}

impl CommandHandler<StockWarehouseUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: StockWarehouseUpsertCmd,
    ) -> BoxFuture<'a, Result<WarehouseRecord, ProblemDetails>> {
        Box::pin(async move {
            let wid = match cmd.warehouse_id {
                Some(s) => WarehouseId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?,
                None => WarehouseId::from_parts(1_700_000_000_000, 0, stable_hash_u64(&cmd.code)),
            };
            self.store
                .upsert_warehouse(
                    ctx,
                    WarehouseRecord {
                        warehouse_id: wid,
                        code: cmd.code,
                        title: cmd.title,
                        active: cmd.active,
                    },
                )
                .await
        })
    }
}

impl CommandHandler<CatalogUpsertCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: CatalogUpsertCmd,
    ) -> BoxFuture<'a, Result<CatalogEntry, ProblemDetails>> {
        Box::pin(async move {
            let id = match cmd.id {
                Some(s) => CatalogEntryId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?,
                None => CatalogEntryId::from_parts(1_700_000_000_000, 0, stable_hash_u64(&cmd.code)),
            };
            let parent_id = match cmd.parent_id {
                Some(s) => Some(CatalogEntryId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?),
                None => None,
            };
            let owner_id = match cmd.owner_id {
                Some(s) => Some(CatalogEntryId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?),
                None => None,
            };
            self.store
                .upsert_entry(
                    ctx,
                    CatalogEntry {
                        id,
                        catalog_key: cmd.catalog_key,
                        code: cmd.code,
                        title: cmd.title,
                        parent_id,
                        owner_id,
                        is_folder: cmd.is_folder,
                        fields: cmd.fields,
                        active: cmd.active,
                    },
                )
                .await
        })
    }
}

impl QueryHandler<CatalogQueryReq> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: CatalogQueryReq,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .store
                .query_entries(
                    ctx,
                    CatalogQuery {
                        catalog_key: q.catalog_key,
                        search: q.search,
                        parent_id: None,
                        owner_id: None,
                        include_inactive: true,
                        page: default_page(),
                    },
                )
                .await?
                .items)
        })
    }
}

impl QueryHandler<CatalogTreeReq> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: CatalogTreeReq,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let pid = match q.parent_id {
                Some(s) => Some(CatalogEntryId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?),
                None => None,
            };
            self.store
                .children_of(ctx, &q.catalog_key, pid.as_ref())
                .await
        })
    }
}

impl CommandHandler<OpeningBalancesLoadCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: OpeningBalancesLoadCmd,
    ) -> BoxFuture<'a, Result<aifina_sdk_domain::OpeningBalanceImportReceipt, ProblemDetails>> {
        Box::pin(async move {
            self.store
                .load_opening_balances(ctx, &cmd.batch_id, parse_date(&cmd.as_of)?, cmd.lines)
                .await
        })
    }
}

impl CommandHandler<DocSaveDraftCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: DocSaveDraftCmd,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let id = match cmd.id {
                Some(s) => Some(DocumentId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?),
                None => None,
            };
            let party_id = match cmd.party_id {
                Some(s) => Some(PartyId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?),
                None => None,
            };
            let cur = parse_cur(&cmd.currency)?;
            let total = Money::new(cmd.total_minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_amount", e.to_string()).with_status(422))?;
            self.store
                .save_draft(
                    ctx,
                    DocumentDraft {
                        id,
                        doc_kind: cmd.doc_kind,
                        economic_date: parse_date(&cmd.economic_date)?,
                        party_id,
                        currency: cur,
                        total,
                        required_capability: None,
                        header: cmd.header,
                        lines: cmd.lines,
                    },
                )
                .await
        })
    }
}

impl QueryHandler<DocGetQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: DocGetQuery,
    ) -> BoxFuture<'a, Result<Option<DocumentRecord>, ProblemDetails>> {
        Box::pin(async move {
            let id = DocumentId::parse(&q.document_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            self.store.get_document(ctx, &id).await
        })
    }
}

impl QueryHandler<DocListQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: DocListQuery,
    ) -> BoxFuture<'a, Result<Vec<DocumentRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .store
                .query_documents(
                    ctx,
                    DocumentQuery {
                        doc_kind: q.doc_kind,
                        status: None,
                        from_date: None,
                        to_date: None,
                        party_id: None,
                        page: default_page(),
                    },
                )
                .await?
                .items)
        })
    }
}

impl CommandHandler<DocDeriveCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: DocDeriveCmd,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let host = self.host_handle.require_host()?;
            let mut deriv = DocumentDerivationEngine::new();
            deriv.register_rule(DerivationRule {
                source_kind: DOC_PURCHASE_ORDER.to_owned(),
                target_kind: DOC_GOODS_RECEIPT.to_owned(),
                header_map: vec![("warehouse".to_owned(), "warehouse".to_owned())],
                line_map: vec![("sku".to_owned(), "sku".to_owned())],
                qty_field: "qty_micro".to_owned(),
            })?;
            deriv.register_rule(DerivationRule {
                source_kind: DOC_GOODS_RECEIPT.to_owned(),
                target_kind: DOC_SALES_INVOICE.to_owned(),
                header_map: vec![("warehouse".to_owned(), "warehouse".to_owned())],
                line_map: vec![("sku".to_owned(), "sku".to_owned())],
                qty_field: "qty_micro".to_owned(),
            })?;
            let engine = host.lifecycle_engine()?.with_derivation_engine(Arc::new(deriv));
            let src_id = DocumentId::parse(&cmd.source_document_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            let closed: Vec<QtyMicro> = cmd.already_closed_micro.into_iter().map(QtyMicro).collect();
            engine
                .derive_document(ctx, &src_id, &cmd.target_kind, parse_date(&cmd.economic_date)?, &closed)
                .await
        })
    }
}

impl CommandHandler<DocPostCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: DocPostCmd,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let host = self.host_handle.require_host()?;
            let id = DocumentId::parse(&cmd.document_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            let doc = self.store.get_document(ctx, &id).await?.ok_or_else(|| {
                ProblemDetails::from_code("aifina.document.not_found", "document not found")
                    .with_status(404)
            })?;
            if doc.status == DocumentStatus::Draft {
                let _ = self
                    .store
                    .transition_status(ctx, &id, DocumentStatus::Validated)
                    .await?;
            }
            let engine = host.lifecycle_engine()?;
            let _ = engine.post_document(ctx, &id, &cmd.idempotency_key).await?;
            self.store.get_document(ctx, &id).await?.ok_or_else(|| ProblemDetails::from_code("aifina.document.not_found", "document not found").with_status(404))
        })
    }
}

impl CommandHandler<DocReverseCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: DocReverseCmd,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let host = self.host_handle.require_host()?;
            let id = DocumentId::parse(&cmd.document_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            let engine = host.lifecycle_engine()?;
            let _ = engine
                .reverse_document(ctx, &id, parse_date(&cmd.reversal_date)?, &cmd.idempotency_key)
                .await?;
            self.store.get_document(ctx, &id).await?.ok_or_else(|| ProblemDetails::from_code("aifina.document.not_found", "document not found").with_status(404))
        })
    }
}

impl CommandHandler<DocArchiveCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: DocArchiveCmd,
    ) -> BoxFuture<'a, Result<bool, ProblemDetails>> {
        Box::pin(async move {
            let id = DocumentId::parse(&cmd.document_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            self.store.archive_draft(ctx, &id).await?;
            Ok(true)
        })
    }
}

impl CommandHandler<BudgetSetCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: BudgetSetCmd,
    ) -> BoxFuture<'a, Result<BudgetLimitSnapshot, ProblemDetails>> {
        Box::pin(async move {
            let cur = parse_cur(&cmd.currency)?;
            let limit = Money::new(cmd.limit_minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_amount", e.to_string()).with_status(422))?;
            self.store
                .set_budget_limit(
                    ctx,
                    BudgetLimitSnapshot {
                        budget_code: cmd.budget_code,
                        period: cmd.period,
                        limit_amount: limit,
                        consumed_amount: Money::zero(cur),
                        remaining_amount: limit,
                    },
                )
                .await
        })
    }
}

impl CommandHandler<PaymentReqCreateCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: PaymentReqCreateCmd,
    ) -> BoxFuture<'a, Result<PaymentRequestRecord, ProblemDetails>> {
        Box::pin(async move {
            let src = match cmd.source_document_id {
                Some(s) => Some(DocumentId::parse(&s).map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?),
                None => None,
            };
            let party_id = PartyId::parse(&cmd.party_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            let cur = parse_cur(&cmd.currency)?;
            let amount = Money::new(cmd.amount_minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.bad_amount", e.to_string()).with_status(422))?;
            self.store
                .create_payment_request(
                    ctx,
                    PaymentRequestDraft {
                        source_document_id: src,
                        party_id,
                        amount,
                        due_date: parse_date(&cmd.due_date)?,
                        budget_code: cmd.budget_code,
                        purpose: cmd.purpose,
                    },
                )
                .await
        })
    }
}

impl CommandHandler<PaymentReqTransitionCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: PaymentReqTransitionCmd,
    ) -> BoxFuture<'a, Result<PaymentRequestRecord, ProblemDetails>> {
        Box::pin(async move {
            let id = PaymentRequestId::parse(&cmd.request_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            self.store
                .transition_payment_request(ctx, &id, &cmd.next_status)
                .await
        })
    }
}

impl QueryHandler<PeriodReadinessQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: PeriodReadinessQuery,
    ) -> BoxFuture<'a, Result<aifina_sdk_accounting::PeriodCloseReadinessReport, ProblemDetails>> {
        Box::pin(async move {
            let as_of = parse_date(&q.as_of)?;
            let docs = self
                .store
                .query_documents(
                    ctx,
                    DocumentQuery {
                        doc_kind: None,
                        status: Some(DocumentStatus::Draft),
                        from_date: None,
                        to_date: Some(as_of),
                        party_id: None,
                        page: default_page(),
                    },
                )
                .await?;
            let findings: Vec<ReadinessFinding> = docs
                .items
                .into_iter()
                .map(|d| ReadinessFinding {
                    code: "unposted_draft".to_owned(),
                    severity: FindingSeverity::Warning,
                    entity_kind: "document".to_owned(),
                    entity_id: d.id.to_string(),
                    message: format!("draft document {} pending", d.number),
                })
                .collect();
            let _ = self.store.list_journal_entries(ctx, as_of, as_of, None).await?;
            evaluate_readiness(&q.period, as_of, findings)
        })
    }
}

impl CommandHandler<PeriodCloseCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: PeriodCloseCmd,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        Box::pin(async move {
            let dt = parse_date(&cmd.locked_through)?;
            let prev = self
                .store
                .get_setting(ctx, PERIOD_LOCKED_THROUGH_SETTING_KEY)
                .await?
                .map(|s| s.version);
            self.store
                .set_setting(
                    ctx,
                    PERIOD_LOCKED_THROUGH_SETTING_KEY,
                    json!(dt.to_string()),
                    prev,
                    1_700_000_000_000,
                )
                .await?;
            Ok(dt.to_string())
        })
    }
}

impl QueryHandler<ReportRunQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: ReportRunQuery,
    ) -> BoxFuture<'a, Result<ReportResultSet, ProblemDetails>> {
        Box::pin(async move {
            self.store
                .run_report(
                    ctx,
                    ReportQueryRequest {
                        report_key: q.report_key,
                        from_date: parse_date(&q.from_date)?,
                        to_date: parse_date(&q.to_date)?,
                        filters: q.filters,
                    },
                )
                .await
        })
    }
}

impl QueryHandler<DrilldownVerifyQuery> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: DrilldownVerifyQuery,
    ) -> BoxFuture<'a, Result<DrilldownVerifyResult, ProblemDetails>> {
        Box::pin(async move {
            let payload = DrilldownUri::verify_and_decode(&q.uri, self.store.drilldown_key())
                .map_err(|e| e.with_status(403))?;
            if payload.scope.org_id != ctx.org_id || payload.scope.actor_id != ctx.actor_id {
                return Err(ProblemDetails::from_code(
                    "aifina.drilldown.scope_mismatch",
                    "drilldown token belongs to another organization or actor",
                )
                .with_status(403));
            }
            Ok(DrilldownVerifyResult {
                valid: true,
                payload,
            })
        })
    }
}

impl CommandHandler<PrintRenderCmd> for CoreErpHandler {
    fn handle<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        _idem: &'a str,
        cmd: PrintRenderCmd,
    ) -> BoxFuture<'a, Result<PrintRenderReceipt, ProblemDetails>> {
        Box::pin(async move {
            let doc_id = DocumentId::parse(&cmd.document_id)
                .map_err(|e| ProblemDetails::from_code("aifina.validation.bad_id", e.to_string()).with_status(422))?;
            self.store
                .render_document(
                    ctx,
                    PrintRenderRequest {
                        template_key: cmd.template_key,
                        document_id: doc_id,
                        format: cmd.format,
                        params: cmd.params,
                    },
                )
                .await
        })
    }
}

fn stable_hash_u64(s: &str) -> u64 {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(s.as_bytes());
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[..8]);
    u64::from_be_bytes(b)
}

/// Builds the built-in first-party `aifina.core.erp` module backed by `store`.
pub fn core_erp_module(
    store: Arc<SqliteSdkStore>,
    host_handle: Arc<CoreErpHostHandle>,
) -> Result<BuiltAifinaModule, ProblemDetails> {
    let h = CoreErpHandler { store, host_handle };
    let b = AifinaModuleBuilder::new("aifina.core.erp", "0.1.0")
        .name("AiFina Core ERP")
        .description("Full 1C-grade ERP core lifecycle backed by persistent SQLite STRICT storage")
        .trust_tier(TrustTier::FirstParty)
        .capability("core.erp")
        .ability("org.profile.read", AbilityWriteTier::Read, AbilitySensitivity::Internal, false, false, "Read organization profile")
        .ability("org.profile.update", AbilityWriteTier::CommitWrite, AbilitySensitivity::Internal, false, false, "Update organization profile and budgets")
        .ability("org.direction.manage", AbilityWriteTier::CommitWrite, AbilitySensitivity::Internal, false, false, "Manage organization directions")
        .ability("org.party.read", AbilityWriteTier::Read, AbilitySensitivity::Internal, false, false, "Read counterparties and catalogs")
        .ability("org.party.upsert", AbilityWriteTier::CommitWrite, AbilitySensitivity::Internal, false, false, "Upsert counterparties, items, warehouses, and catalogs")
        .ability("org.migration.execute", AbilityWriteTier::CommitWrite, AbilitySensitivity::Internal, false, false, "Load opening balances")
        .ability("ledger.coa.read", AbilityWriteTier::Read, AbilitySensitivity::Internal, false, false, "Read chart of accounts")
        .ability("ledger.coa.manage", AbilityWriteTier::CommitWrite, AbilitySensitivity::Internal, false, false, "Manage chart of accounts and FX rates")
        .ability("ledger.entry.read", AbilityWriteTier::Read, AbilitySensitivity::Internal, false, false, "Read ledger reports and drilldowns")
        .ability("doc.primary.read", AbilityWriteTier::Read, AbilitySensitivity::Internal, false, false, "Read documents and print forms")
        .ability("doc.primary.post", AbilityWriteTier::CommitWrite, AbilitySensitivity::Internal, false, false, "Post and reverse documents")
        .ability(
            "sdk.period.close",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            true, // ai_forbidden = true
            false,
            "Close accounting period (forbidden for AI actors)",
        )
        .accumulation_register(
            AccumulationRegisterBuilder::new(CORE_STOCK_REG, "Core Stock")
                .balances()
                .forbid_negative()
                .dimension(field_ref("item", "Item", "core.stock_item", true))
                .money_resource("cost", "Cost")
                .qty_resource("qty", "Qty")
                .build()?,
        )
        .info_register(
            InfoRegisterBuilder::new(CORE_PRICES_REG, "Core Prices")
                .bitemporal()
                .dimension(field_ref("item", "Item", "core.stock_item", true))
                .attribute(field_money("unit_price", "Unit Price", true))
                .build()?,
        )
        .document(
            DocumentBuilder::new(DOC_PURCHASE_ORDER, "Purchase Order")
                .numbering("PO-", true, NumberResetScope::Yearly, 5)
                .build()?,
        )
        .document(
            DocumentBuilder::new(DOC_GOODS_RECEIPT, "Goods Receipt")
                .numbering("GR-", true, NumberResetScope::Yearly, 5)
                .posts_to_ledger()
                .target_register(CORE_STOCK_REG)
                .target_register(CORE_PRICES_REG)
                .build()?,
        )
        .document(
            DocumentBuilder::new(DOC_SALES_INVOICE, "Sales Invoice")
                .numbering("SI-", true, NumberResetScope::Yearly, 5)
                .posts_to_ledger()
                .target_register(CORE_STOCK_REG)
                .build()?,
        )
        .posting_hook(Arc::new(CoreGoodsReceiptHook))
        .posting_hook(Arc::new(CoreSalesInvoiceHook))
        .command::<OrgProfileUpsertCmd, _>(h.clone())
        .query::<EmptyQuery, _>(h.clone())
        .command::<OrgDirectionUpsertCmd, _>(h.clone())
        .query::<OrgDirectionsListQuery, _>(h.clone())
        .command::<TaxRegimeSetCmd, _>(h.clone())
        .command::<CoaAccountUpsertCmd, _>(h.clone())
        .query::<CoaListQuery, _>(h.clone())
        .command::<FxRateSetCmd, _>(h.clone())
        .command::<PartyUpsertCmd, _>(h.clone())
        .query::<PartySearchQuery, _>(h.clone())
        .command::<ContractUpsertCmd, _>(h.clone())
        .command::<StockItemUpsertCmd, _>(h.clone())
        .command::<StockWarehouseUpsertCmd, _>(h.clone())
        .command::<CatalogUpsertCmd, _>(h.clone())
        .query::<CatalogQueryReq, _>(h.clone())
        .query::<CatalogTreeReq, _>(h.clone())
        .command::<OpeningBalancesLoadCmd, _>(h.clone())
        .command::<DocSaveDraftCmd, _>(h.clone())
        .query::<DocGetQuery, _>(h.clone())
        .query::<DocListQuery, _>(h.clone())
        .command::<DocDeriveCmd, _>(h.clone())
        .command::<DocPostCmd, _>(h.clone())
        .command::<DocReverseCmd, _>(h.clone())
        .command::<DocArchiveCmd, _>(h.clone())
        .command::<BudgetSetCmd, _>(h.clone())
        .command::<PaymentReqCreateCmd, _>(h.clone())
        .command::<PaymentReqTransitionCmd, _>(h.clone())
        .query::<PeriodReadinessQuery, _>(h.clone())
        .command::<PeriodCloseCmd, _>(h.clone())
        .query::<ReportRunQuery, _>(h.clone())
        .query::<DrilldownVerifyQuery, _>(h.clone())
        .command::<PrintRenderCmd, _>(h);
    b.build()
}
