//! First-party `aifina-sdk` module descriptor for the Payroll & HR configuration.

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

/// Constructs the first-party `aifina.config.payroll` module registered on `AifinaHost`.
pub fn payroll_module() -> Result<BuiltAifinaModule, ProblemDetails> {
    let employee = CatalogBuilder::new("payroll.employee_profile", "Employee Profiles")
        .field(field_text("display_name", "Display Name", 160, true))
        .field(field_text("department", "Department", 96, false))
        .build()?;

    let pay_kind = CatalogBuilder::new("payroll.pay_kind", "Pay Kinds")
        .field(field_text("title", "Title", 120, true))
        .field(field_text("category", "Category", 48, true))
        .build()?;

    let calc_register =
        AccumulationRegisterBuilder::new("payroll.calc_register", "Payroll Calculation Register")
            .turnovers()
            .dimension(field_ref(
                "employee",
                "Employee",
                "payroll.employee_profile",
                true,
            ))
            .dimension(field_ref("pay_kind", "Pay Kind", "payroll.pay_kind", true))
            .money_resource("amount", "Calculated Amount")
            .build()?;

    let pay_run = DocumentBuilder::new("payroll.pay_run", "Payroll Run")
        .numbering("PAY-", true, NumberResetScope::Yearly, 6)
        .header_field(field_text("period_month", "Period Month", 10, true))
        .tabular_section(
            MetaTabularBuilder::new("lines", "Calculation Lines")
                .field(field_ref(
                    "employee",
                    "Employee",
                    "payroll.employee_profile",
                    true,
                ))
                .field(field_ref("pay_kind", "Pay Kind", "payroll.pay_kind", true))
                .field(field_money("amount", "Amount", true))
                .min_rows(1)
                .build(),
        )
        .posts_to_ledger()
        .target_register("payroll.calc_register")
        .build()?;

    let run_form = FormBuilder::document_form("payroll.pay_run.form", "payroll.pay_run")
        .title("Payroll Run")
        .toolbar(ToolbarBuilder::new("tb_pay").primary(
            "post",
            "Post",
            "payroll.pay_run.post",
            Some("payroll.run.post"),
        ))
        .section(
            SectionBuilder::new("sec_header", "Run Header")
                .field(FieldBuilder::date("f_date", "/economicDate", "Date").required())
                .field(FieldBuilder::text("f_period", "/header/period_month", "Period").required()),
        )
        .tabular_section(
            TabularSectionBuilder::new("tbl_lines", "/lines", "Lines")
                .column("employee", "Employee", UiFieldKind::Reference, true)
                .column("pay_kind", "Pay Kind", UiFieldKind::Reference, true)
                .column("amount", "Amount", UiFieldKind::Money, false)
                .footer_total("amount"),
        )
        .build()?;

    let report = ReportDefinitionBuilder::new(
        "payroll.register_summary",
        "Payroll Register Summary",
        "payroll.calc_register",
    )
    .dimension("employee")
    .dimension("pay_kind")
    .measure("amount", "Calculated Amount", ReportAggregate::Sum)
    .formats(&["json", "xlsx", "pdf"])
    .build()?;

    AifinaModuleBuilder::new("aifina.config.payroll", "0.2.0")
        .name("Payroll & HR Configuration")
        .description("Employee profiles, pay kinds, calculation register, and payroll runs")
        .trust_tier(TrustTier::FirstParty)
        .capability("payroll.runs")
        .ability(
            "payroll.run.post",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Confidential,
            true,
            false,
            "Post payroll calculation runs",
        )
        .ability(
            "payroll.pii.read",
            AbilityWriteTier::Read,
            AbilitySensitivity::Restricted,
            false,
            false,
            "Read protected employee personal data",
        )
        .catalog(employee)
        .catalog(pay_kind)
        .accumulation_register(calc_register)
        .document(pay_run)
        .form(run_form)
        .report(report)
        .nav_item(
            "payroll.runs",
            AifinaNavGroup::Operations,
            "Payroll",
            "/operations/payroll",
            Some("users"),
            60,
            AccessRequirement::require_ability("payroll.run.post"),
        )
        .route(
            "payroll.runs.route",
            "/operations/payroll",
            "payroll.pay_run.list",
            "Payroll",
            AccessRequirement::require_ability("payroll.run.post"),
        )
        .build()
}
