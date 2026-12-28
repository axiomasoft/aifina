//! First-party `aifina-sdk` module descriptor and [`ConsolidationHook`] for Holding.

use std::sync::Arc;

use aifina_core::{AccessRequirement, BusinessDate, ProblemDetails, TenantCtx, TrustTier};
use aifina_sdk::aifina_sdk_domain::{ConsolidationHook, EliminationAdjustment};
use aifina_sdk::aifina_sdk_forms::{ReportAggregate, ReportDefinitionBuilder};
use aifina_sdk::aifina_sdk_metadata::{
    AccumulationRegisterBuilder, CatalogBuilder, DocumentBuilder, InfoRegisterBuilder,
    NumberResetScope, field_money, field_ref, field_text,
};
use aifina_sdk::erp_sdk_ports::BoxFuture;
use aifina_sdk::erp_sdk_ports::{AbilitySensitivity, AbilityWriteTier};
use aifina_sdk::{AifinaModuleBuilder, AifinaNavGroup, BuiltAifinaModule};

/// Default intercompany elimination hook registered by `aifina.config.holding`.
#[derive(Debug, Default)]
pub struct HoldingConsolidationHook;

impl ConsolidationHook for HoldingConsolidationHook {
    fn hook_id(&self) -> &'static str {
        "aifina.config.holding.intercompany_elimination"
    }

    fn compute_eliminations<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<Vec<EliminationAdjustment>, ProblemDetails>> {
        Box::pin(async move { Ok(Vec::new()) })
    }
}

/// Constructs the first-party `aifina.config.holding` module registered on `AifinaHost`.
pub fn holding_module() -> Result<BuiltAifinaModule, ProblemDetails> {
    let member = CatalogBuilder::new("holding.group_member", "Holding Group Members")
        .field(field_text("title", "Entity Name", 160, true))
        .field(field_text("currency", "Functional Currency", 8, true))
        .build()?;

    let ownership = InfoRegisterBuilder::new("holding.ownership_share", "Ownership Shares")
        .bitemporal()
        .dimension(field_ref(
            "member",
            "Group Member",
            "holding.group_member",
            true,
        ))
        .attribute(field_text("share_bps", "Share (bps)", 16, true))
        .build()?;

    let ic_balances =
        AccumulationRegisterBuilder::new("holding.intercompany_balances", "Intercompany Balances")
            .balances()
            .dimension(field_ref(
                "from_member",
                "From Member",
                "holding.group_member",
                true,
            ))
            .dimension(field_ref(
                "to_member",
                "To Member",
                "holding.group_member",
                true,
            ))
            .money_resource("amount", "Balance")
            .build()?;

    let elimination = DocumentBuilder::new("holding.elimination_entry", "Elimination Entry")
        .numbering("ELM-", true, NumberResetScope::Yearly, 6)
        .header_field(field_ref(
            "from_member",
            "From Member",
            "holding.group_member",
            true,
        ))
        .header_field(field_ref(
            "to_member",
            "To Member",
            "holding.group_member",
            true,
        ))
        .header_field(field_money("amount", "Elimination Amount", true))
        .posts_to_ledger()
        .target_register("holding.intercompany_balances")
        .build()?;

    let report = ReportDefinitionBuilder::new(
        "holding.consolidated_balance",
        "Consolidated Intercompany Balance",
        "holding.intercompany_balances",
    )
    .dimension("from_member")
    .dimension("to_member")
    .measure("amount", "Balance", ReportAggregate::Sum)
    .formats(&["json", "xlsx", "pdf"])
    .build()?;

    AifinaModuleBuilder::new("aifina.config.holding", "0.2.0")
        .name("Holding Consolidation Configuration")
        .description("Group entities, ownership shares, intercompany balances, and eliminations")
        .trust_tier(TrustTier::FirstParty)
        .capability("holding.consolidation")
        .ability(
            "holding.consolidation.run",
            AbilityWriteTier::CommitWrite,
            AbilitySensitivity::Internal,
            true,
            false,
            "Execute holding intercompany consolidation and elimination runs",
        )
        .catalog(member)
        .info_register(ownership)
        .accumulation_register(ic_balances)
        .document(elimination)
        .report(report)
        .consolidation_hook(Arc::new(HoldingConsolidationHook))
        .nav_item(
            "holding.consolidation",
            AifinaNavGroup::Analytics,
            "Consolidation",
            "/reports/consolidation",
            Some("layers"),
            50,
            AccessRequirement::require_ability("holding.consolidation.run"),
        )
        .route(
            "holding.consolidation.route",
            "/reports/consolidation",
            "holding.consolidated_balance",
            "Consolidation",
            AccessRequirement::require_ability("holding.consolidation.run"),
        )
        .build()
}
