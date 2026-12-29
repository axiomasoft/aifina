//! First-party `aifina-sdk` module descriptor for the Trade configuration.

use std::sync::Arc;

use aifina_core::{AccessRequirement, ProblemDetails, TrustTier};
use aifina_sdk::aifina_sdk_forms::{
    FieldBuilder, FormBuilder, PrintOutputFormat, PrintTemplateBuilder, ReportAggregate,
    ReportDefinitionBuilder, SectionBuilder, TabularSectionBuilder, ToolbarBuilder, UiFieldKind,
};
use aifina_sdk::aifina_sdk_inventory::{
    CostingStrategy, FifoCostingStrategy, LifoCostingStrategy, WeightedAverageCostingStrategy,
};
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, CatalogBuilder, DocumentBuilder, NumberResetScope,
    TabularSectionBuilder as MetaTabularBuilder, field_money, field_qty, field_ref, field_text,
};
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_sdk::erp_sdk_runtime::{OverrideSource, ServiceContainer};
use aifina_sdk::{AifinaModuleBuilder, AifinaNavGroup, BuiltAifinaModule};

/// Service key for DI-replaceable inventory costing strategy.
pub const COSTING_STRATEGY_SERVICE_KEY: &str = "inventory.costing_strategy";

/// Constructs the first-party `aifina.config.trade` module registered on `AifinaHost`.
pub fn trade_module() -> Result<BuiltAifinaModule, ProblemDetails> {
    let warehouse = CatalogBuilder::new("trade.warehouse", "Warehouses")
        .hierarchical()
        .field(field_text("title", "Title", 160, true))
        .build()?;

    let stock_item = CatalogBuilder::new("trade.stock_item", "Trade Stock Items")
        .field(field_text("sku", "SKU", 64, true))
        .field(field_text("title", "Title", 200, true))
        .money_field("standard_cost", "Standard Cost", false)
        .build()?;

    let stock_balances = AccumulationRegisterBuilder::new("trade.stock_balances", "Stock Balances")
        .balances()
        .forbid_negative()
        .dimension(field_ref("warehouse", "Warehouse", "trade.warehouse", true))
        .dimension(field_ref("item", "Item", "trade.stock_item", true))
        .qty_resource("qty", "On-Hand Quantity")
        .money_resource("amount", "Carrying Cost")
        .build()?;

    let unbilled = AccumulationRegisterBuilder::new("trade.unbilled_receipts", "Unbilled Receipts")
        .balances()
        .dimension(field_ref("item", "Item", "trade.stock_item", true))
        .qty_resource("qty", "Unbilled Qty")
        .money_resource("amount", "Provisional Cost")
        .build()?;

    let goods_receipt = DocumentBuilder::new("trade.goods_receipt", "Goods Receipt")
        .numbering("GR-", true, NumberResetScope::Yearly, 6)
        .header_field(field_ref("warehouse", "Warehouse", "trade.warehouse", true))
        .tabular_section(
            MetaTabularBuilder::new("lines", "Receipt Lines")
                .field(field_ref("item", "Item", "trade.stock_item", true))
                .field(field_qty("qty", "Qty", true))
                .field(field_money("cost", "Cost", true))
                .min_rows(1)
                .build(),
        )
        .posts_to_ledger()
        .target_register("trade.stock_balances")
        .print_template("trade.stocktake_act")
        .build()?;

    let stocktake_count = DocumentBuilder::new("trade.stocktake_count", "Stocktake Count")
        .numbering("STK-", true, NumberResetScope::Yearly, 6)
        .header_field(field_ref("warehouse", "Warehouse", "trade.warehouse", true))
        .tabular_section(
            MetaTabularBuilder::new("lines", "Count Lines")
                .field(field_ref("item", "Item", "trade.stock_item", true))
                .field(field_qty("counted_qty", "Counted Qty", true))
                .min_rows(1)
                .build(),
        )
        .target_register("trade.stock_balances")
        .build()?;

    let receipt_form =
        FormBuilder::document_form("trade.goods_receipt.form", "trade.goods_receipt")
            .title("Goods Receipt")
            .toolbar(
                ToolbarBuilder::new("tb_gr")
                    .primary(
                        "post",
                        "Post",
                        "trade.goods_receipt.post",
                        Some("inventory.stocktake.open"),
                    )
                    .secondary("print", "Print", "trade.goods_receipt.print", None),
            )
            .section(
                SectionBuilder::new("sec_header", "Receipt Header")
                    .field(FieldBuilder::date("f_date", "/economicDate", "Date").required())
                    .field(
                        FieldBuilder::reference(
                            "f_wh",
                            "/header/warehouse",
                            "Warehouse",
                            "trade.warehouse",
                        )
                        .required(),
                    ),
            )
            .tabular_section(
                TabularSectionBuilder::new("tbl_lines", "/lines", "Items")
                    .column("item", "Item", UiFieldKind::Reference, true)
                    .column("qty", "Qty", UiFieldKind::Qty, false)
                    .column("cost", "Cost", UiFieldKind::Money, false)
                    .footer_total("cost"),
            )
            .build()?;

    let report = ReportDefinitionBuilder::new(
        "trade.stock_valuation",
        "Stock Valuation",
        "trade.stock_balances",
    )
    .dimension("warehouse")
    .dimension("item")
    .measure("qty", "Quantity", ReportAggregate::Sum)
    .measure("amount", "Carrying Cost", ReportAggregate::Sum)
    .formats(&["json", "xlsx", "pdf"])
    .build()?;

    let print_tpl = PrintTemplateBuilder::new(
        "trade.stocktake_act",
        "Stocktake Act",
        "typst:trade_stocktake_act_v1",
    )
    .for_doc_kind("trade.stocktake_count")
    .formats(&[PrintOutputFormat::PdfA2u, PrintOutputFormat::Xlsx])
    .build()?;

    AifinaModuleBuilder::new("aifina.config.trade", "0.2.0")
        .name("Trade & Inventory Configuration")
        .description(
            "Warehouses, goods receipts, unbilled receipts, stocktakes, and costing strategies",
        )
        .trust_tier(TrustTier::FirstParty)
        .capability("trade.inventory")
        .capability("trade.stocktake")
        .ability(
            "inventory.stocktake.open",
            AbilityWriteTier::DraftWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Open stocktake count sheets and receive goods",
        )
        .ability(
            "inventory.stocktake.approve_writeoff",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            true,
            false,
            "Approve stocktake write-off adjustments with SoD-07 enforcement",
        )
        .catalog(warehouse)
        .catalog(stock_item)
        .accumulation_register(stock_balances)
        .accumulation_register(unbilled)
        .document(goods_receipt)
        .document(stocktake_count)
        .form(receipt_form)
        .report(report)
        .print_template(print_tpl)
        .nav_item(
            "trade.inventory",
            AifinaNavGroup::Operations,
            "Inventory",
            "/operations/inventory",
            Some("warehouse"),
            20,
            AccessRequirement::require_ability("inventory.stocktake.open"),
        )
        .route(
            "trade.inventory.route",
            "/operations/inventory",
            "trade.goods_receipt.list",
            "Inventory",
            AccessRequirement::require_ability("inventory.stocktake.open"),
        )
        .build()
}

/// Registers the built-in DI-replaceable `CostingStrategy` implementations into `services`.
pub fn register_default_costing_strategies(
    services: &ServiceContainer,
) -> Result<(), ProblemDetails> {
    services.register_named::<dyn CostingStrategy>(
        COSTING_STRATEGY_SERVICE_KEY,
        "default",
        OverrideSource::Default,
        Arc::new(FifoCostingStrategy),
    )?;
    services.register_named::<dyn CostingStrategy>(
        COSTING_STRATEGY_SERVICE_KEY,
        "fifo",
        OverrideSource::Default,
        Arc::new(FifoCostingStrategy),
    )?;
    services.register_named::<dyn CostingStrategy>(
        COSTING_STRATEGY_SERVICE_KEY,
        "lifo",
        OverrideSource::Default,
        Arc::new(LifoCostingStrategy),
    )?;
    services.register_named::<dyn CostingStrategy>(
        COSTING_STRATEGY_SERVICE_KEY,
        "weighted_average",
        OverrideSource::Default,
        Arc::new(WeightedAverageCostingStrategy),
    )?;
    Ok(())
}
