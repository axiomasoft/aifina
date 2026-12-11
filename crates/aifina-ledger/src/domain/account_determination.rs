//! Five-axis SAP OBYC/VKOA account determination matrix with Catala prioritized defaults.
//!
//! Core and industry configs emit semantic tuples
//! `(event, account_role, valuation_class, tax_regime, counterparty_class)`.
//! Signed `.atcp` `account_determination.json` resolves those tuples into jurisdiction
//! Chart of Accounts codes via explicit `overrides` chains and `"*"` wildcard fallbacks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

/// Wildcard axis token matching any semantic value on that axis.
pub const WILDCARD_AXIS: &str = "*";

/// Failure while loading, validating, or resolving an [`AccountDeterminationMatrix`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountDeterminationError {
    /// Matrix JSON failed parsing or structural validation.
    InvalidRule {
        /// Rule identifier (or `<matrix>` for top-level errors).
        rule_id: String,
        /// Human-readable validation detail.
        detail: String,
    },
    /// Two rules share the same `rule_id`.
    DuplicateRuleId(String),
    /// A rule's `overrides` field references an unknown `rule_id`.
    UnknownOverrideTarget {
        /// Rule declaring the override.
        rule_id: String,
        /// Missing target rule identifier.
        target: String,
    },
    /// The `overrides` graph contains a cycle.
    CyclicOverride(String),
    /// No rule matched the 5-axis query.
    NoMatchingRule {
        /// Queried business event.
        event: String,
        /// Queried semantic account role.
        account_role: String,
    },
    /// Multiple active rules tied on `(priority, specificity)` with conflicting accounts.
    AmbiguousMatch {
        /// First tied rule.
        left_rule: String,
        /// Account resolved by first rule.
        left_account: String,
        /// Second tied rule.
        right_rule: String,
        /// Account resolved by second rule.
        right_account: String,
    },
}

impl fmt::Display for AccountDeterminationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRule { rule_id, detail } => {
                write!(
                    f,
                    "invalid account determination rule `{rule_id}`: {detail}"
                )
            }
            Self::DuplicateRuleId(id) => {
                write!(f, "duplicate account determination rule `{id}`")
            }
            Self::UnknownOverrideTarget { rule_id, target } => {
                write!(f, "rule `{rule_id}` overrides unknown rule `{target}`")
            }
            Self::CyclicOverride(id) => {
                write!(f, "cyclic override chain involving rule `{id}`")
            }
            Self::NoMatchingRule {
                event,
                account_role,
            } => write!(
                f,
                "no account determination rule matched query ({event}, {account_role})"
            ),
            Self::AmbiguousMatch {
                left_rule,
                left_account,
                right_rule,
                right_account,
            } => write!(
                f,
                "ambiguous account determination between `{left_rule}` ({left_account}) and `{right_rule}` ({right_account})"
            ),
        }
    }
}

impl std::error::Error for AccountDeterminationError {}

impl AccountDeterminationError {
    /// Maps the error into an RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn problem(self) -> ProblemDetails {
        let code = match &self {
            Self::NoMatchingRule { .. } => "aifina.ledger.account_determination_missing",
            Self::AmbiguousMatch { .. } => "aifina.ledger.account_determination_ambiguous",
            Self::InvalidRule { .. }
            | Self::DuplicateRuleId(_)
            | Self::UnknownOverrideTarget { .. }
            | Self::CyclicOverride(_) => "aifina.ledger.account_determination_invalid",
        };
        ProblemDetails::from_code(code, self.to_string()).with_status(422)
    }
}

/// Five-axis semantic lookup tuple emitted by core or industry configurations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountDeterminationQuery {
    /// Semantic business event (e.g. `"SALES_INVOICE"`, `"GOODS_RECEIPT"`).
    pub event: String,
    /// Semantic ledger role (e.g. `"AR_CUSTOMER"`, `"REVENUE_MERCHANDISE"`, `"OUTPUT_TAX"`).
    pub account_role: String,
    /// Inventory/asset valuation class (e.g. `"MERCHANDISE"`, `"SERVICE"`, `"*"`).
    pub valuation_class: String,
    /// Active tax regime identifier (e.g. `"STANDARD"`, `"SIMPLIFIED"`, `"EXEMPT"`).
    pub tax_regime: String,
    /// Counterparty classification (e.g. `"DOMESTIC"`, `"EXPORT"`, `"RELATED_PARTY"`).
    pub counterparty_class: String,
}

/// Single declarative rule loaded from `.atcp` `account_determination.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountDeterminationRule {
    /// Stable unique rule identifier inside the pack.
    pub rule_id: String,
    /// Higher priority wins when neither rule overrides the other.
    pub priority: i32,
    /// Optional parent default rule suppressed whenever this rule also matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<String>,
    /// Axis 1: business event or `"*"`.
    pub event: String,
    /// Axis 2: semantic account role or `"*"`.
    pub account_role: String,
    /// Axis 3: valuation class or `"*"`.
    pub valuation_class: String,
    /// Axis 4: tax regime or `"*"`.
    pub tax_regime: String,
    /// Axis 5: counterparty class or `"*"`.
    pub counterparty_class: String,
    /// Target Chart of Accounts code in the jurisdiction pack.
    pub account_code: String,
    /// Optional statutory or methodology reference for audit traces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_ref: Option<String>,
}

impl AccountDeterminationRule {
    fn axes(&self) -> [&str; 5] {
        [
            self.event.as_str(),
            self.account_role.as_str(),
            self.valuation_class.as_str(),
            self.tax_regime.as_str(),
            self.counterparty_class.as_str(),
        ]
    }

    fn matches(&self, query: &AccountDeterminationQuery) -> Option<u8> {
        let query_axes = [
            query.event.as_str(),
            query.account_role.as_str(),
            query.valuation_class.as_str(),
            query.tax_regime.as_str(),
            query.counterparty_class.as_str(),
        ];
        let mut specificity = 0_u8;
        for (rule_axis, query_axis) in self.axes().into_iter().zip(query_axes) {
            if rule_axis == WILDCARD_AXIS {
                continue;
            }
            if rule_axis != query_axis {
                return None;
            }
            specificity += 1;
        }
        Some(specificity)
    }
}

/// Resolved account mapping with full override and specificity provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountDeterminationMatch {
    /// Winning rule identifier.
    pub rule_id: String,
    /// Resolved Chart of Accounts code.
    pub account_code: String,
    /// Winning rule priority.
    pub priority: i32,
    /// Number of exact (non-wildcard) axes matched (`0..=5`).
    pub specificity: u8,
    /// Default rule directly overridden by the winning rule, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overridden_rule_id: Option<String>,
    /// Optional statutory reference from the winning rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_ref: Option<String>,
}

/// Validated, immutable 5-axis account determination matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountDeterminationMatrix {
    rules: Vec<AccountDeterminationRule>,
    overrides_by_rule: BTreeMap<String, String>,
}

impl AccountDeterminationMatrix {
    /// Validates rules, checks override target existence and acyclicity, and builds the matrix.
    pub fn compile(
        rules: Vec<AccountDeterminationRule>,
    ) -> Result<Self, AccountDeterminationError> {
        let mut by_id = BTreeMap::new();
        for rule in &rules {
            if rule.rule_id.trim().is_empty() {
                return Err(AccountDeterminationError::InvalidRule {
                    rule_id: "<empty>".to_owned(),
                    detail: "rule_id must be non-empty".to_owned(),
                });
            }
            if rule.account_code.trim().is_empty() {
                return Err(AccountDeterminationError::InvalidRule {
                    rule_id: rule.rule_id.clone(),
                    detail: "account_code must be non-empty".to_owned(),
                });
            }
            if rule.axes().into_iter().any(|axis| axis.trim().is_empty()) {
                return Err(AccountDeterminationError::InvalidRule {
                    rule_id: rule.rule_id.clone(),
                    detail: "all five determination axes must be non-empty (use '*' for wildcard)"
                        .to_owned(),
                });
            }
            if by_id.insert(rule.rule_id.clone(), rule).is_some() {
                return Err(AccountDeterminationError::DuplicateRuleId(
                    rule.rule_id.clone(),
                ));
            }
        }

        let mut overrides_by_rule = BTreeMap::new();
        for rule in &rules {
            if let Some(target) = &rule.overrides {
                if !by_id.contains_key(target) {
                    return Err(AccountDeterminationError::UnknownOverrideTarget {
                        rule_id: rule.rule_id.clone(),
                        target: target.clone(),
                    });
                }
                overrides_by_rule.insert(rule.rule_id.clone(), target.clone());
            }
        }

        for start in overrides_by_rule.keys() {
            let mut visited = BTreeSet::new();
            let mut cursor = Some(start.as_str());
            while let Some(node) = cursor {
                if !visited.insert(node) {
                    return Err(AccountDeterminationError::CyclicOverride(start.clone()));
                }
                cursor = overrides_by_rule.get(node).map(String::as_str);
            }
        }

        Ok(Self {
            rules,
            overrides_by_rule,
        })
    }

    /// Parses and validates `.atcp` `account_determination.json`.
    pub fn from_json(raw_json: &str) -> Result<Self, AccountDeterminationError> {
        let rules: Vec<AccountDeterminationRule> =
            serde_json::from_str(raw_json).map_err(|err| {
                AccountDeterminationError::InvalidRule {
                    rule_id: "<matrix>".to_owned(),
                    detail: err.to_string(),
                }
            })?;
        Self::compile(rules)
    }

    /// Returns the compiled rules in deterministic pack order.
    #[must_use]
    pub fn rules(&self) -> &[AccountDeterminationRule] {
        &self.rules
    }

    /// Resolves a 5-axis semantic query using prioritized overrides and wildcard fallbacks.
    pub fn resolve(
        &self,
        query: &AccountDeterminationQuery,
    ) -> Result<AccountDeterminationMatch, AccountDeterminationError> {
        let matched: Vec<(&AccountDeterminationRule, u8)> = self
            .rules
            .iter()
            .filter_map(|rule| rule.matches(query).map(|spec| (rule, spec)))
            .collect();

        if matched.is_empty() {
            return Err(AccountDeterminationError::NoMatchingRule {
                event: query.event.clone(),
                account_role: query.account_role.clone(),
            });
        }

        // Suppress any matched rule overridden (directly or transitively) by another matched rule.
        let mut suppressed = BTreeSet::new();
        for (rule, _) in &matched {
            let mut cursor = self
                .overrides_by_rule
                .get(&rule.rule_id)
                .map(String::as_str);
            while let Some(target) = cursor {
                suppressed.insert(target);
                cursor = self.overrides_by_rule.get(target).map(String::as_str);
            }
        }

        let mut active: Vec<(&AccountDeterminationRule, u8)> = matched
            .into_iter()
            .filter(|(rule, _)| !suppressed.contains(rule.rule_id.as_str()))
            .collect();

        active.sort_by(|(l_rule, l_spec), (r_rule, r_spec)| {
            r_rule
                .priority
                .cmp(&l_rule.priority)
                .then_with(|| r_spec.cmp(l_spec))
                .then_with(|| l_rule.rule_id.cmp(&r_rule.rule_id))
        });

        let (winner, winner_spec) = active[0];
        for (other, other_spec) in active.iter().skip(1) {
            if other.priority == winner.priority
                && *other_spec == winner_spec
                && other.account_code != winner.account_code
            {
                return Err(AccountDeterminationError::AmbiguousMatch {
                    left_rule: winner.rule_id.clone(),
                    left_account: winner.account_code.clone(),
                    right_rule: other.rule_id.clone(),
                    right_account: other.account_code.clone(),
                });
            }
        }

        Ok(AccountDeterminationMatch {
            rule_id: winner.rule_id.clone(),
            account_code: winner.account_code.clone(),
            priority: winner.priority,
            specificity: winner_spec,
            overridden_rule_id: winner.overrides.clone(),
            legal_ref: winner.legal_ref.clone(),
        })
    }
}

#[cfg(test)]
mod tests;
