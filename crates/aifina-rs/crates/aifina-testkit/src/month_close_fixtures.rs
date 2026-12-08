//! Static E2E-05 policy and stage-data fixtures for `month_close_scenario`.

use aifina_core::PrefixedUlid;
use serde_json::{Value, json};

use crate::period_scenario::tax_pack_seed::{TEST_PACK_SHA256, TEST_POLICY_SNAPSHOT_HASH};

pub(crate) fn new_id(prefix: &str) -> Result<String, String> {
    PrefixedUlid::generate(prefix)
        .map(|u| u.to_string())
        .map_err(|e| e.to_string())
}

const CLOSE_ROLES_JSON: &str = r#"{
  "fa_depreciation":"02.01","intangible_amort":"05.01","lease_interest":"76.07.5",
  "prepaid_expense":"97.21","deferred_revenue":"98.01","vacation_reserve":"96.01",
  "inventory":"41.01","doubtful_debt":"63.01","service_pool":"29.01",
  "auxiliary_pool":"23.01","manufacturing_overhead":"25.01","main_production":"20.01",
  "admin_overhead":"26","selling_expense":"44.01","revenue":"90.01.1",
  "cogs":"90.02.1","selling_close":"90.07.1","admin_close":"90.08.1",
  "sales_pnl_hub":"90.09","other_income":"91.01","other_expense":"91.02",
  "other_pnl_hub":"91.09","profit_summary":"99.01.1","special_regime_pnl":"99.01.2",
  "current_tax_expense":"99.02.Т","deferred_tax_pnl":"99.02.О","year_reformation_hub":"99.09",
  "profit_tax_payable":"68.04.1","special_tax_payable":"68.12","vat_payable":"68.02",
  "vat_input_pool":"19.04","deferred_tax_asset":"09","deferred_tax_liability":"77",
  "deferred_tax_oci":"83.09","retained_earnings":"84.01","uncovered_loss":"84.02",
  "cash_in_transit":"57.01"
}"#;

/// Canonical pinned month-close policy JSON (`FSBU 10/2026`, 5% VAT barrier, 8%/17% profit tax).
#[must_use]
pub fn close_policy_json() -> Value {
    let bindings: Value = serde_json::from_str(CLOSE_ROLES_JSON).unwrap_or_else(|_| Value::Null);
    json!({
        "forcePeriodCostFrom": "2026-01-01",
        "directCostingEnabled": false,
        "transitMaxBusinessDays": 3,
        "vatBarrierThreshold": {"num": 5, "den": 100},
        "lossCarryforwardCap": {"num": 50, "den": 100},
        "profitTaxFbRate": {"num": 8, "den": 100},
        "profitTaxRbRate": {"num": 17, "den": 100},
        "rounding": "HALF_UP",
        "specialTaxRegime": false,
        "packSha256": TEST_PACK_SHA256,
        "ruleSnapshotHash": TEST_POLICY_SNAPSHOT_HASH,
        "roles": { "bindings": bindings }
    })
}

/// Canonical E2E-05 stage inputs (25.01 Hamilton 1:1:1, 26 FSBU 10, 6V VAT 170, 3-channel PBU 18).
pub fn e2e05_stage_data(dir: &str, art: &str, year_reformation: bool) -> Result<Value, String> {
    let (a_pnl, a_oci, a_eq) = (new_id("ast")?, new_id("ast")?, new_id("ast")?);
    let mut year_bal = serde_json::Map::new();
    if year_reformation {
        year_bal.insert("90.01.1".into(), json!(15_000_000));
        year_bal.insert("90.02.1".into(), json!(-4_500_000));
        year_bal.insert("90.09".into(), json!(-10_500_000));
        year_bal.insert("99.01.1".into(), json!(10_500_000));
    }
    Ok(json!({
        "vat170": {
            "taxableOnlyVatMinor": 10_000,
            "exemptOnlyVatMinor": 5_000,
            "mixedPoolVatMinor": 100_000,
            "taxableRevenueMinor": 800_000,
            "exemptRevenueMinor": 200_000,
            "directExemptCostMinor": 60_000,
            "allocatedOhrExemptMinor": 0,
            "totalAggregateCostMinor": 1_000_000
        },
        "costClosing": {
            "service29BuMinor": 0, "service29NuMinor": 0,
            "auxiliary23BuMinor": 0, "auxiliary23NuMinor": 0,
            "overhead25BuMinor": 1_000_000, "overhead25NuMinor": 1_000_000,
            "direct20BuMinor": 0, "direct20NuMinor": 0,
            "admin26BuMinor": 2_000_000, "admin26NuMinor": 500_000,
            "selling44BuMinor": 0, "selling44NuMinor": 0,
            "unsoldInventoryMinor": 0, "totalMerchandiseBaseMinor": 0,
            "targets": [
                {"targetKey": "ord_1", "revenueWeight": 1, "directLaborWeight": 1, "directMaterialWeight": 1},
                {"targetKey": "ord_2", "revenueWeight": 1, "directLaborWeight": 1, "directMaterialWeight": 1},
                {"targetKey": "ord_3", "revenueWeight": 1, "directLaborWeight": 1, "directMaterialWeight": 1}
            ]
        },
        "pnlBalances": {
            "currency": "RUB",
            "salesBuMinor": 10_500_000, "salesNuMinor": 9_500_000,
            "otherBuMinor": 0, "otherNuMinor": 0,
            "permDiffSignedMinor": 1_500_000,
            "unclassifiedBuNuPnlDiffMinor": 0,
            "priorYtdTaxBaseMinor": 0, "priorYtdCurrentTaxMinor": 0,
            "availableLossCarryforwardMinor": 0, "priorPeriodTaxPnl99Minor": 0,
            "yearEndSubaccountBalances": year_bal
        },
        "deferredTaxObjects": [
            {
                "pbu18Category": "FA_DEPR", "pbu18Origin": "pnl_99",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": a_pnl,
                "carryingBuMinor": 2_500_000, "carryingNuMinor": 0, "openingTdMinor": 0,
                "rate": {"num": 25, "den": 100}
            },
            {
                "pbu18Category": "FA_REVAL", "pbu18Origin": "oci_83",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": a_oci,
                "carryingBuMinor": 10_000_000, "carryingNuMinor": 0, "openingTdMinor": 0,
                "rate": {"num": 25, "den": 100}
            },
            {
                "pbu18Category": "RETRO_PBU22", "pbu18Origin": "equity_84",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": a_eq,
                "carryingBuMinor": 4_000_000, "carryingNuMinor": 0, "openingTdMinor": 0,
                "rate": {"num": 25, "den": 100}
            }
        ],
        "priorDeferredBalances": [],
        "defaultDirectionId": dir,
        "defaultArticleId": art
    }))
}
