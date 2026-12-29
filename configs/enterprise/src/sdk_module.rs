//! Full-featured `aifina-sdk` module descriptor for the first-party Enterprise configuration.

use aifina_core::{AccessRequirement, ProblemDetails, TrustTier};
use aifina_sdk::aifina_sdk_forms::{
    FieldBuilder, FormBuilder, PrintOutputFormat, PrintTemplateBuilder, ReportAggregate,
    ReportDefinitionBuilder, SectionBuilder, TabularSectionBuilder, ToolbarBuilder, UiFieldKind,
};
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, CatalogBuilder, DocumentBuilder, InfoRegisterBuilder,
    NumberResetScope, TabularSectionBuilder as MetaTabularBuilder, field_money, field_qty,
    field_ref, field_text,
};
use aifina_sdk::aifina_sdk_workflow::{ApprovalGraph, ApprovalNode};
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_sdk::{
    AifinaEntitlementSlot, AifinaModuleBuilder, AifinaNavGroup, AifinaSlot, BuiltAifinaModule,
};

/// Constructs the first-party `aifina.config.enterprise` module registered on `AifinaHost`.
pub fn enterprise_module() -> Result<BuiltAifinaModule, ProblemDetails> {
    let project_catalog = CatalogBuilder::new("enterprise.project", "Enterprise Projects")
        .hierarchical()
        .field(field_text("title", "Title", 160, true))
        .money_field("budget", "Budget Limit", false)
        .build()?;

    let price_list = InfoRegisterBuilder::new("enterprise.price_list", "Enterprise Price Lists")
        .bitemporal()
        .dimension(field_ref("item", "Item", "core.stock_item", true))
        .attribute(field_money("unit_price", "Unit Price", true))
        .build()?;

    let backlog = AccumulationRegisterBuilder::new("enterprise.order_backlog", "Order Backlog")
        .balances()
        .forbid_negative()
        .dimension(field_ref("project", "Project", "enterprise.project", false))
        .dimension(field_ref("item", "Item", "core.stock_item", true))
        .qty_resource("qty", "Open Quantity")
        .money_resource("amount", "Open Amount")
        .build()?;

    let sales_order = DocumentBuilder::new("enterprise.sales_order", "Sales Order")
        .numbering("SO-", true, NumberResetScope::Yearly, 6)
        .header_field(field_ref("party", "Customer", "core.party", true))
        .header_field(field_ref("project", "Project", "enterprise.project", false))
        .tabular_section(
            MetaTabularBuilder::new("lines", "Order Lines")
                .field(field_ref("item", "Item", "core.stock_item", true))
                .field(field_qty("qty", "Qty", true))
                .field(field_money("amount", "Amount", true))
                .min_rows(1)
                .build(),
        )
        .posts_to_ledger()
        .target_register("enterprise.order_backlog")
        .print_template("enterprise.sales_order_pdf")
        .build()?;

    let sales_order_form =
        FormBuilder::document_form("enterprise.sales_order.form", "enterprise.sales_order")
            .title("Sales Order")
            .badge("status_badge", "/status", "Status")
            .approval_banner("approval_banner", "enterprise.sales_order", "Approval")
            .toolbar(
                ToolbarBuilder::new("tb_order")
                    .primary(
                        "post",
                        "Post",
                        "enterprise.sales_order.post",
                        Some("doc.primary.draft"),
                    )
                    .secondary("print", "Print", "enterprise.sales_order.print", None),
            )
            .section(
                SectionBuilder::new("sec_header", "Order Header")
                    .field(FieldBuilder::date("f_date", "/economicDate", "Date").required())
                    .field(
                        FieldBuilder::reference("f_party", "/partyId", "Customer", "core.party")
                            .required(),
                    )
                    .field(FieldBuilder::reference(
                        "f_project",
                        "/header/projectId",
                        "Project",
                        "enterprise.project",
                    ))
                    .field(FieldBuilder::money("f_total", "/total", "Total").readonly()),
            )
            .tabular_section(
                TabularSectionBuilder::new("tbl_lines", "/lines", "Items")
                    .column("item", "Item", UiFieldKind::Reference, true)
                    .column("qty", "Qty", UiFieldKind::Qty, false)
                    .column("amount", "Amount", UiFieldKind::Money, false)
                    .footer_total("amount"),
            )
            .build()?;

    let slot_fragment =
        FormBuilder::slot_fragment("enterprise.order_meta.slot", "enterprise.sales_order")
            .title("Enterprise Contract")
            .section(
                SectionBuilder::new("sec_ent_link", "Enterprise Contract").field(
                    FieldBuilder::reference(
                        "f_ent_project",
                        "/projectId",
                        "Project",
                        "enterprise.project",
                    ),
                ),
            )
            .build()?;

    let print_tpl = PrintTemplateBuilder::new(
        "enterprise.sales_order_pdf",
        "Sales Order Form",
        "typst:enterprise_sales_order_v1",
    )
    .for_doc_kind("enterprise.sales_order")
    .formats(&[PrintOutputFormat::PdfA2u, PrintOutputFormat::Xlsx])
    .build()?;

    let report = ReportDefinitionBuilder::new(
        "enterprise.sales_order_turnover",
        "Sales Order Backlog Turnover",
        "enterprise.order_backlog",
    )
    .dimension("project")
    .dimension("item")
    .measure("qty", "Quantity", ReportAggregate::Sum)
    .measure("amount", "Amount", ReportAggregate::Sum)
    .formats(&["json", "xlsx", "pdf"])
    .build()?;

    let approval = ApprovalGraph::new(vec![
        ApprovalNode {
            id: "manager".to_owned(),
            approver_role: "sales_manager".to_owned(),
            sla_ms: 86_400_000,
            next: vec!["cfo".to_owned()],
            escalate_to: Some("ceo".to_owned()),
        },
        ApprovalNode {
            id: "cfo".to_owned(),
            approver_role: "cfo".to_owned(),
            sla_ms: 86_400_000,
            next: vec![],
            escalate_to: None,
        },
    ])?;

    AifinaModuleBuilder::new("aifina.config.enterprise", "0.2.0")
        .name("Enterprise Configuration")
        .description(
            "Projects, contracts, stages, sales orders, backlog registers, and bitemporal pricing",
        )
        .trust_tier(TrustTier::FirstParty)
        .requires_entitlement(AifinaEntitlementSlot::ConfEnterprise)
        .capability("enterprise.orders")
        .capability("enterprise.projects")
        .ability(
            "doc.primary.draft",
            AbilityWriteTier::DraftWrite,
            AbilitySensitivity::Internal,
            false,
            false,
            "Draft enterprise sales orders and contracts",
        )
        .ability(
            "plugin.org.enable",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            true,
            false,
            "Enable or disable enterprise configuration per organization",
        )
        .catalog(project_catalog)
        .info_register(price_list)
        .accumulation_register(backlog)
        .document(sales_order)
        .form(sales_order_form)
        .print_template(print_tpl)
        .report(report)
        .approval_route("enterprise.sales_order", approval)
        .nav_item(
            "enterprise.orders",
            AifinaNavGroup::Operations,
            "Sales Orders",
            "/operations/sales-orders",
            Some("shopping-cart"),
            10,
            AccessRequirement::require_ability("doc.primary.draft")
                .with_entitlement_slot(AifinaEntitlementSlot::ConfEnterprise.as_str()),
        )
        .route(
            "enterprise.orders.route",
            "/operations/sales-orders",
            "enterprise.sales_orders",
            "Sales Orders",
            AccessRequirement::require_ability("doc.primary.draft"),
        )
        .ui_slot_fragment(
            "enterprise.order_meta",
            AifinaSlot::DocSalesInvoiceHeaderRight,
            5,
            "Enterprise Order Link",
            &slot_fragment,
            AccessRequirement::require_ability("doc.primary.draft")
                .with_entitlement_slot(AifinaEntitlementSlot::ConfEnterprise.as_str()),
        )?
        .build()
}
