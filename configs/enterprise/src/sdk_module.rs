//! Full 1C-grade `aifina-sdk` module descriptor for the first-party Enterprise configuration.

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
use aifina_sdk::aifina_sdk_workflow::{
    AccumulationDelta, ApprovalGraph, ApprovalNode, DocumentPostingHook, PostingCommitPlan,
    PostingContext, RegisterSign,
};
use aifina_core::{Money, QtyMicro};
use aifina_ports::BoxFuture;
use std::collections::BTreeMap;
use std::sync::Arc;
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_sdk::{
    AifinaEntitlementSlot, AifinaModuleBuilder, AifinaNavGroup, AifinaSlot, BuiltAifinaModule,
};

struct SalesOrderBacklogHook;

impl DocumentPostingHook for SalesOrderBacklogHook {
    fn hook_id(&self) -> &str {
        "enterprise.sales_order.backlog_hook"
    }

    fn doc_kinds(&self) -> &[String] {
        static KINDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        KINDS.get_or_init(|| vec!["enterprise.sales_order".to_owned()])
    }

    fn build_posting_plan<'a>(
        &'a self,
        ctx: &'a PostingContext,
    ) -> BoxFuture<'a, Result<PostingCommitPlan, ProblemDetails>> {
        Box::pin(async move {
            let project = ctx.payload["header"]["projectId"]
                .as_str()
                .unwrap_or("default")
                .to_owned();
            let cur_s = ctx.payload["total"]["currency"].as_str().unwrap_or("RUB");
            let currency = aifina_core::CurrencyCode::parse(cur_s)
                .map_err(|e| ProblemDetails::from_code("aifina.enterprise.bad_currency", e.to_string()))?;
            let total_minor = ctx.payload["total"]["minor"]
                .as_str()
                .and_then(|s| s.parse::<i64>().ok())
                .or_else(|| ctx.payload["total"]["minor"].as_i64())
                .unwrap_or(0);
            let mut deltas = Vec::new();
            if let Some(lines) = ctx.payload["lines"].as_array() {
                for line in lines {
                    let item = line["item"].as_str().unwrap_or("unknown").to_owned();
                    let qty_raw = line["qty_micro"]
                        .as_i64()
                        .or_else(|| line["qty"].as_i64())
                        .unwrap_or(QtyMicro::SCALE);
                    let line_minor = line["amount"]["minor"]
                        .as_str()
                        .and_then(|s| s.parse::<i64>().ok())
                        .or_else(|| line["amount"]["minor"].as_i64())
                        .unwrap_or(total_minor);
                    let amount = Money::new(line_minor, currency).map_err(|e| {
                        ProblemDetails::from_code("aifina.enterprise.bad_amount", e.to_string())
                    })?;
                    deltas.push(AccumulationDelta {
                        register_key: "enterprise.order_backlog".to_owned(),
                        sign: RegisterSign::Receipt,
                        dimensions: BTreeMap::from([
                            ("project".to_owned(), project.clone()),
                            ("item".to_owned(), item),
                        ]),
                        money_deltas: BTreeMap::from([("amount".to_owned(), amount)]),
                        qty_deltas: BTreeMap::from([("qty".to_owned(), QtyMicro(qty_raw))]),
                    });
                }
            }
            Ok(PostingCommitPlan {
                document_id: ctx.document_id.clone(),
                doc_kind: ctx.doc_kind.clone(),
                economic_date: ctx.economic_date,
                ledger_legs: Vec::new(),
                accumulation_deltas: deltas,
                info_writes: Vec::new(),
                document_links: Vec::new(),
            })
        })
    }
}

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
        .posting_hook(Arc::new(SalesOrderBacklogHook))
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
