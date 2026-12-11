//! Structured bank statement facts resolved against the RU pack policy snapshot.

#![forbid(unsafe_code)]

use crate::math::PackErr;
use alloc::{collections::BTreeMap, string::String, vec::Vec};

/// Payroll KBK inventory from `catalogs/payroll_catalog.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayrollBudgetCodes {
    /// Map of payroll tax key -> 20-digit KBK code.
    pub kbk: BTreeMap<String, String>,
}

/// Active KBK rule entry from the policy snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KbkRuleEntry {
    /// Rule code.
    pub rule_code: String,
    /// Inclusive validity start (`YYYY-MM-DD`).
    pub valid_from: String,
    /// Exclusive validity end (`YYYY-MM-DD`), if any.
    pub valid_to: Option<String>,
    /// Target GL role key in `accounts`.
    pub gl_role: String,
}

/// Pack policy subset needed for KBK and FX-transit statement classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategorizerPackPolicy {
    /// Chart role -> GL account code (`pit_payable` -> `"68.01"`, `fx_transit` -> `"52.тр"`).
    pub accounts: BTreeMap<String, String>,
    /// 20-digit KBK -> `rule_code`.
    pub kbk_rule_codes: BTreeMap<String, String>,
    /// Dated tax rules.
    pub rules: Vec<KbkRuleEntry>,
}

/// Resolved statement rule facts for the universal categorizer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatementRuleFacts<'a> {
    /// Matched FX transit account code, if `bank_account_code` equals the pack's `fx_transit` role.
    pub fx_transit_account: Option<&'a str>,
    /// Matched budget GL account code, if `kbk` resolves uniquely.
    pub budget_account: Option<&'a str>,
}

/// Resolve a 20-digit KBK code to its effective GL account code on `day` (`YYYY-MM-DD`).
#[must_use]
pub fn budget_account<'a>(
    pack: &'a CategorizerPackPolicy,
    payroll: &PayrollBudgetCodes,
    kbk: &str,
    day: &str,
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
    let code = pack.kbk_rule_codes.get(kbk)?;
    let mut matching = pack.rules.iter().filter(|r| {
        &r.rule_code == code
            && r.valid_from.as_str() <= day
            && r.valid_to.as_deref().is_none_or(|end| day < end)
    });
    let rule = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    pack.accounts.get(&rule.gl_role).map(String::as_str)
}

/// Resolve the pack's chart-specific transit role and budget classification.
#[must_use]
pub fn statement_rules<'a>(
    pack: &'a CategorizerPackPolicy,
    payroll: &PayrollBudgetCodes,
    day: &str,
    kbk: Option<&str>,
    bank_account_code: &'a str,
) -> StatementRuleFacts<'a> {
    let fx_transit = pack
        .accounts
        .get("fx_transit")
        .map_or("52.тр", String::as_str);
    StatementRuleFacts {
        fx_transit_account: (bank_account_code == fx_transit).then_some(bank_account_code),
        budget_account: kbk.and_then(|k| budget_account(pack, payroll, k, day)),
    }
}

/// Validate that a KBK string is 20 ASCII digits.
pub fn validate_kbk(kbk: &str) -> Result<(), PackErr> {
    if kbk.len() != 20 || !kbk.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PackErr::invalid("KBK must be 20 ASCII digits"));
    }
    Ok(())
}
