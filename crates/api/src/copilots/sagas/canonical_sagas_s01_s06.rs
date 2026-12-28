//! Built-in accounting plans, expressed in the live MCP tool catalog's wire names.
use StepSemantics::{Compensable, Pivot, Retriable};
use aifina_ports::scenario::{ScenarioSpec, ScenarioStep, StepSemantics};

fn step(id: &str, tool: &str, semantics: StepSemantics, inverse: Option<&str>) -> ScenarioStep {
    ScenarioStep {
        step_id: id.into(),
        tool: tool.into(),
        semantics,
        compensate_tool: inverse.map(str::to_owned),
    }
}
fn spec(code: &str, steps: Vec<ScenarioStep>) -> ScenarioSpec {
    ScenarioSpec {
        scenario_code: code.into(),
        steps,
    }
}

/// Primary document posting, bank categorization, tax preparation, revaluation,
/// settlement allocation and fulfillment of a reserved deal.
pub fn canonical_sagas() -> [ScenarioSpec; 6] {
    [
        spec(
            "S01",
            vec![
                step(
                    "prepare",
                    "aifina_edo_stage_primary_draft",
                    Compensable,
                    Some("aifina_edo_void_primary_draft"),
                ),
                step("post", "aifina_edo_post_primary_doc", Pivot, None),
                step("print", "aifina_edo_render_typst_print", Retriable, None),
            ],
        ),
        spec(
            "S02",
            vec![
                step(
                    "unmatched",
                    "aifina_bank_list_unmatched_tx",
                    Compensable,
                    None,
                ),
                step(
                    "categorize",
                    "aifina_bank_post_tx_categorization",
                    Pivot,
                    None,
                ),
                step(
                    "balances",
                    "aifina_bank_list_accounts_balances",
                    Retriable,
                    None,
                ),
            ],
        ),
        spec(
            "S03",
            vec![
                step(
                    "prepare",
                    "aifina_tax_generate_return_xml",
                    Compensable,
                    Some("aifina_tax_void_return_draft"),
                ),
                step(
                    "validate",
                    "aifina_tax_validate_return_xsd_ks",
                    Compensable,
                    None,
                ),
                step("container", "aifina_tax_prepare_tks_container", Pivot, None),
            ],
        ),
        spec(
            "S04",
            vec![
                step(
                    "preview",
                    "aifina_gl_preview_fx_revaluation",
                    Compensable,
                    None,
                ),
                step("revalue", "aifina_gl_post_fx_revaluation", Pivot, None),
                step(
                    "reconcile",
                    "aifina_gl_reconcile_rsbu_mgmt_bridge",
                    Retriable,
                    None,
                ),
            ],
        ),
        spec(
            "S05",
            vec![
                step(
                    "preview",
                    "aifina_gl_preview_settlement_alloc",
                    Compensable,
                    None,
                ),
                step("allocate", "aifina_gl_commit_settlement_alloc", Pivot, None),
            ],
        ),
        spec(
            "S06",
            vec![
                step(
                    "reserve",
                    "aifina_inv_reserve_stock_soft",
                    Compensable,
                    Some("aifina_inv_release_stock_soft"),
                ),
                step(
                    "prepare",
                    "aifina_edo_stage_primary_draft",
                    Compensable,
                    Some("aifina_edo_void_primary_draft"),
                ),
                step("post", "aifina_edo_post_primary_doc", Pivot, None),
                step("print", "aifina_edo_render_typst_print", Retriable, None),
            ],
        ),
    ]
}
