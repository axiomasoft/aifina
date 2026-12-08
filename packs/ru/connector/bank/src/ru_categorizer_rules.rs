//! Structured statement facts resolved against the activated Russian pack.
use aifina_core::BusinessDate;
use aifina_tax::domain::pack::PackData;
use aifina_treasury::categorizer::rule_engine::RuleFacts;

/// The KBK inventory from the activated archive's `catalogs/payroll_catalog.json`.
#[derive(serde::Deserialize)]
pub struct PayrollBudgetCodes {
    kbk: std::collections::BTreeMap<String, String>,
}

/// Resolve a KBK catalog row to its effective tax rule and chart role in the same pinned pack.
pub fn budget_account<'a>(
    pack: &'a PackData,
    payroll: &PayrollBudgetCodes,
    kbk: &str,
    day: BusinessDate,
) -> Option<&'a str> {
    if kbk.len() != 20 || !kbk.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if payroll.kbk.values().any(|code| code == kbk) {
        return Some(
            pack.accounts
                .get("pit_payable")
                .map_or("68.01", String::as_str),
        );
    }
    let code = pack.catalog_attrs.get("kbk")?.get(kbk)?.get("rule_code")?;
    let mut matching = pack.rules.iter().filter(|r| {
        &r.rule_code == code && r.valid_from <= day && r.valid_to.is_none_or(|end| day < end)
    });
    let rule = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    pack.accounts.get(&rule.gl_role).map(String::as_str)
}

/// Resolve the pack's chart-specific transit role and retain confirmed budget classification.
pub fn statement_rules<'a>(
    pack: &'a PackData,
    payroll: &PayrollBudgetCodes,
    day: BusinessDate,
    kbk: Option<&str>,
    bank_account_code: &'a str,
) -> RuleFacts<'a> {
    RuleFacts {
        fx_transit_account: (bank_account_code
            == pack
                .accounts
                .get("fx_transit")
                .map_or("52.тр", String::as_str))
        .then_some(bank_account_code),
        budget_account: kbk.and_then(|k| budget_account(pack, payroll, k, day)),
        ..RuleFacts::default()
    }
}
