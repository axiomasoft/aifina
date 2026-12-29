//! First-party `aifina-sdk` module descriptor for the Marketplaces configuration.

use aifina_core::{AccessRequirement, ProblemDetails, TrustTier};
use aifina_sdk::aifina_sdk_forms::{
    FieldBuilder, FormBuilder, PrintOutputFormat, PrintTemplateBuilder, ReportAggregate,
    ReportDefinitionBuilder, SectionBuilder, TabularSectionBuilder, ToolbarBuilder, UiFieldKind,
};
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, CatalogBuilder, DocumentBuilder, InfoRegisterBuilder,
    NumberResetScope, TabularSectionBuilder as MetaTabularBuilder, field_money, field_ref,
    field_text,
};
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_sdk::{AifinaModuleBuilder, AifinaNavGroup, BuiltAifinaModule};

/// Constructs the first-party `aifina.config.marketplaces` module registered on `AifinaHost`.
pub fn marketplaces_module() -> Result<BuiltAifinaModule, ProblemDetails> {
    let cabinet = CatalogBuilder::new("marketplaces.seller_cabinet", "Seller Cabinets")
        .field(field_text("title", "Title", 160, true))
        .field(field_text("provider", "Provider", 64, true))
        .build()?;

    let order = CatalogBuilder::new("marketplaces.order", "Marketplace Orders")
        .field(field_ref(
            "cabinet",
            "Cabinet",
            "marketplaces.seller_cabinet",
            true,
        ))
        .field(field_text(
            "external_order_id",
            "External Order ID",
            96,
            true,
        ))
        .money_field("gross_amount", "Gross Amount", true)
        .build()?;

    let tariff = InfoRegisterBuilder::new(
        "marketplaces.commission_tariff",
        "Marketplace Commission Tariffs",
    )
    .bitemporal()
    .dimension(field_ref(
        "cabinet",
        "Cabinet",
        "marketplaces.seller_cabinet",
        true,
    ))
    .attribute(field_text("category", "Category", 96, true))
    .attribute(field_money("fee_fixed", "Fixed Fee", false))
    .build()?;

    let settlement_ledger = AccumulationRegisterBuilder::new(
        "marketplaces.settlement_ledger",
        "Marketplace Settlement Ledger",
    )
    .turnovers()
    .dimension(field_ref(
        "cabinet",
        "Cabinet",
        "marketplaces.seller_cabinet",
        true,
    ))
    .money_resource("gross_sales", "Gross Sales")
    .money_resource("commission", "Commission")
    .money_resource("payout", "Payout")
    .build()?;

    let seller_report = DocumentBuilder::new("marketplaces.seller_report", "Seller Report")
        .numbering("MPR-", true, NumberResetScope::Yearly, 6)
        .header_field(field_ref(
            "cabinet",
            "Cabinet",
            "marketplaces.seller_cabinet",
            true,
        ))
        .tabular_section(
            MetaTabularBuilder::new("lines", "Report Lines")
                .field(field_ref(
                    "marketplace_order",
                    "Order",
                    "marketplaces.order",
                    false,
                ))
                .field(field_money("gross_sales", "Gross Sales", true))
                .field(field_money("commission", "Commission", true))
                .field(field_money("payout", "Payout", true))
                .min_rows(1)
                .build(),
        )
        .posts_to_ledger()
        .target_register("marketplaces.settlement_ledger")
        .print_template("marketplaces.reconciliation_act")
        .build()?;

    let report_form = FormBuilder::document_form(
        "marketplaces.seller_report.form",
        "marketplaces.seller_report",
    )
    .title("Seller Report")
    .toolbar(
        ToolbarBuilder::new("tb_mpr")
            .primary(
                "import",
                "Import",
                "marketplaces.seller_report.import",
                Some("marketplaces.report.import"),
            )
            .secondary("print", "Print", "marketplaces.seller_report.print", None),
    )
    .section(
        SectionBuilder::new("sec_header", "Report Header")
            .field(FieldBuilder::date("f_date", "/economicDate", "Date").required())
            .field(
                FieldBuilder::reference(
                    "f_cab",
                    "/header/cabinet",
                    "Cabinet",
                    "marketplaces.seller_cabinet",
                )
                .required(),
            ),
    )
    .tabular_section(
        TabularSectionBuilder::new("tbl_lines", "/lines", "Settlement Lines")
            .column("gross_sales", "Gross Sales", UiFieldKind::Money, false)
            .column("commission", "Commission", UiFieldKind::Money, false)
            .column("payout", "Payout", UiFieldKind::Money, false)
            .footer_total("payout"),
    )
    .build()?;

    let report = ReportDefinitionBuilder::new(
        "marketplaces.payout_reconciliation",
        "Payout Reconciliation",
        "marketplaces.settlement_ledger",
    )
    .dimension("cabinet")
    .measure("gross_sales", "Gross Sales", ReportAggregate::Sum)
    .measure("commission", "Commission", ReportAggregate::Sum)
    .measure("payout", "Payout", ReportAggregate::Sum)
    .formats(&["json", "xlsx", "pdf"])
    .build()?;

    let print_tpl = PrintTemplateBuilder::new(
        "marketplaces.reconciliation_act",
        "Marketplace Reconciliation Act",
        "typst:marketplaces_reconciliation_v1",
    )
    .for_doc_kind("marketplaces.seller_report")
    .formats(&[PrintOutputFormat::PdfA2u, PrintOutputFormat::Xlsx])
    .build()?;

    AifinaModuleBuilder::new("aifina.config.marketplaces", "0.2.0")
        .name("Marketplaces Configuration")
        .description("Seller cabinets, orders, commission tariffs, and payout reconciliation")
        .trust_tier(TrustTier::FirstParty)
        .capability("marketplaces.settlement")
        .ability(
            "marketplaces.report.import",
            AbilityWriteTier::DraftWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Import marketplace seller settlement reports",
        )
        .ability(
            "marketplaces.payout.reconcile",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            true,
            false,
            "Reconcile marketplace payouts with bank settlements",
        )
        .catalog(cabinet)
        .catalog(order)
        .info_register(tariff)
        .accumulation_register(settlement_ledger)
        .document(seller_report)
        .form(report_form)
        .report(report)
        .print_template(print_tpl)
        .nav_item(
            "marketplaces.reports",
            AifinaNavGroup::Operations,
            "Marketplaces",
            "/operations/marketplaces",
            Some("store"),
            30,
            AccessRequirement::require_ability("marketplaces.report.import"),
        )
        .route(
            "marketplaces.reports.route",
            "/operations/marketplaces",
            "marketplaces.seller_report.list",
            "Marketplaces",
            AccessRequirement::require_ability("marketplaces.report.import"),
        )
        .build()
}
