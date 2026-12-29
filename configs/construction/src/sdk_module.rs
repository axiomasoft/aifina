//! First-party `aifina-sdk` module descriptor for the Construction configuration.

use aifina_core::{AccessRequirement, ProblemDetails, TrustTier};
use aifina_sdk::aifina_sdk_forms::{
    FieldBuilder, FormBuilder, ReportAggregate, ReportDefinitionBuilder, SectionBuilder,
    TabularSectionBuilder, ToolbarBuilder, UiFieldKind,
};
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, CatalogBuilder, DocumentBuilder, NumberResetScope,
    TabularSectionBuilder as MetaTabularBuilder, field_money, field_ref, field_text,
};
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_sdk::{AifinaModuleBuilder, AifinaNavGroup, BuiltAifinaModule};

/// Constructs the first-party `aifina.config.construction` module registered on `AifinaHost`.
pub fn construction_module() -> Result<BuiltAifinaModule, ProblemDetails> {
    let site = CatalogBuilder::new("construction.site", "Construction Sites")
        .hierarchical()
        .field(field_text("title", "Title", 160, true))
        .money_field("budget", "Contract Budget", false)
        .build()?;

    let subcontract = CatalogBuilder::new("construction.subcontract", "Subcontracts")
        .field(field_ref("site", "Site", "construction.site", true))
        .field(field_text("contractor_name", "Contractor", 160, true))
        .money_field("limit_amount", "Subcontract Limit", true)
        .build()?;

    let wip_costs = AccumulationRegisterBuilder::new("construction.wip_costs", "WIP Costs")
        .balances()
        .dimension(field_ref("site", "Site", "construction.site", true))
        .money_resource("amount", "WIP Amount")
        .build()?;

    let retainage = AccumulationRegisterBuilder::new("construction.retainage", "Retainage")
        .balances()
        .dimension(field_ref(
            "subcontract",
            "Subcontract",
            "construction.subcontract",
            true,
        ))
        .money_resource("held_amount", "Held Amount")
        .build()?;

    let acceptance_act = DocumentBuilder::new("construction.acceptance_act", "Acceptance Act")
        .numbering("ACT-", true, NumberResetScope::Yearly, 6)
        .header_field(field_ref("site", "Site", "construction.site", true))
        .header_field(field_ref(
            "subcontract",
            "Subcontract",
            "construction.subcontract",
            false,
        ))
        .tabular_section(
            MetaTabularBuilder::new("lines", "Work Items")
                .field(field_text("work_item", "Work Item", 200, true))
                .field(field_money("amount", "Amount", true))
                .min_rows(1)
                .build(),
        )
        .posts_to_ledger()
        .target_register("construction.wip_costs")
        .build()?;

    let act_form = FormBuilder::document_form(
        "construction.acceptance_act.form",
        "construction.acceptance_act",
    )
    .title("Acceptance Act")
    .toolbar(ToolbarBuilder::new("tb_act").primary(
        "post",
        "Post",
        "construction.acceptance_act.post",
        Some("construction.act.post"),
    ))
    .section(
        SectionBuilder::new("sec_header", "Act Header")
            .field(FieldBuilder::date("f_date", "/economicDate", "Date").required())
            .field(
                FieldBuilder::reference("f_site", "/header/site", "Site", "construction.site")
                    .required(),
            ),
    )
    .tabular_section(
        TabularSectionBuilder::new("tbl_lines", "/lines", "Work Items")
            .column("work_item", "Work Item", UiFieldKind::Text, true)
            .column("amount", "Amount", UiFieldKind::Money, false)
            .footer_total("amount"),
    )
    .build()?;

    let report = ReportDefinitionBuilder::new(
        "construction.progress_summary",
        "Construction Progress Summary",
        "construction.wip_costs",
    )
    .dimension("site")
    .measure("amount", "WIP Amount", ReportAggregate::Sum)
    .formats(&["json", "xlsx", "pdf"])
    .build()?;

    AifinaModuleBuilder::new("aifina.config.construction", "0.2.0")
        .name("Construction Configuration")
        .description("Sites, subcontracts, WIP cost tracking, retainage, and acceptance acts")
        .trust_tier(TrustTier::FirstParty)
        .capability("construction.accounting")
        .ability(
            "construction.act.post",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            true,
            false,
            "Post construction acceptance acts and retainage adjustments",
        )
        .catalog(site)
        .catalog(subcontract)
        .accumulation_register(wip_costs)
        .accumulation_register(retainage)
        .document(acceptance_act)
        .form(act_form)
        .report(report)
        .nav_item(
            "construction.acts",
            AifinaNavGroup::Operations,
            "Construction",
            "/operations/construction",
            Some("building"),
            40,
            AccessRequirement::require_ability("construction.act.post"),
        )
        .route(
            "construction.acts.route",
            "/operations/construction",
            "construction.acceptance_act.list",
            "Construction",
            AccessRequirement::require_ability("construction.act.post"),
        )
        .build()
}
