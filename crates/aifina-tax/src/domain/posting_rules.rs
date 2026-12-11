//! Layer-1 declarative `PostingRuleEngine` backed by Turing-incomplete typed CEL ASTs.
//!
//! Compiles `.atcp` `posting_rules.json` at pack load time with:
//! - Zero loops/comprehensions and zero recursion (strictly Turing-incomplete).
//! - Zero floats anywhere in facts, literals, or arithmetic.
//! - Rational money arithmetic exclusively via `money_mul_ratio(amount_i64, num, den, RoundingMode)`.
//! - Catala prioritized default overrides + deterministic RFC 8785 JCS rule trace hashing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use aifina_core::{CurrencyCode, Money, jcs_sha256_hex};
use cel::objects::{Key as CelKey, Map as CelMap};
use serde::{Deserialize, Serialize};

use super::cel::{PostingIntExpr, PostingPredicate, RuleError};

/// Zero-float typed fact value passed into [`PostingRuleEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CelFactValue {
    /// Null literal.
    Null,
    /// Boolean flag.
    Bool(bool),
    /// Exact signed 64-bit integer (minor units, rational numerators/denominators, counts).
    Int(i64),
    /// Canonical string token (document types, classes, dates).
    Str(String),
    /// Ordered list of zero-float values.
    List(Vec<Self>),
    /// Sorted map of zero-float values.
    Map(BTreeMap<String, Self>),
}

impl CelFactValue {
    /// Converts this zero-float fact into a `cel::Value`.
    #[must_use]
    pub fn to_cel_value(&self) -> cel::Value {
        match self {
            Self::Null => cel::Value::Null,
            Self::Bool(b) => cel::Value::Bool(*b),
            Self::Int(n) => cel::Value::Int(*n),
            Self::Str(s) => cel::Value::String(Arc::new(s.clone())),
            Self::List(items) => {
                cel::Value::List(Arc::new(items.iter().map(Self::to_cel_value).collect()))
            }
            Self::Map(entries) => {
                let mut map = HashMap::with_capacity(entries.len());
                for (k, v) in entries {
                    map.insert(CelKey::String(Arc::new(k.clone())), v.to_cel_value());
                }
                cel::Value::Map(CelMap { map: Arc::new(map) })
            }
        }
    }
}

/// Named intermediate integer calculation inside a declarative posting rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalculationStepSpec {
    /// Variable identifier bound for subsequent calculations and posting lines.
    pub var: String,
    /// Turing-incomplete CEL integer expression (using `money_mul_ratio` for rational math).
    pub expr: String,
}

/// Declarative debit/credit posting emission template inside a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostingTemplateSpec {
    /// Semantic debit account role (resolved via `AccountDeterminationMatrix`).
    pub debit_role: String,
    /// Semantic credit account role (resolved via `AccountDeterminationMatrix`).
    pub credit_role: String,
    /// Turing-incomplete CEL integer expression for the posting amount in minor units.
    pub amount: String,
    /// Signed tax-grid tags (e.g. `"+SALES_GROSS_STD"`, `"-SALES_RETURN"`).
    #[serde(default)]
    pub tax_grid_tags: Vec<String>,
}

/// Single declarative posting rule loaded from `.atcp` `posting_rules.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostingRuleSpec {
    /// Stable unique rule identifier.
    pub rule_id: String,
    /// Priority for deterministic ordering and tie-breaking within an override group.
    pub priority: i32,
    /// Optional default rule suppressed whenever this rule matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<String>,
    /// Optional statutory/methodology citation for audit trace provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_ref: Option<String>,
    /// Turing-incomplete boolean CEL guard expression.
    pub when: String,
    /// Sequential integer calculations bound into local variables.
    #[serde(default)]
    pub calculations: Vec<CalculationStepSpec>,
    /// Declarative paired posting emissions.
    pub postings: Vec<PostingTemplateSpec>,
}

/// Single evaluated paired posting emitted by [`PostingRuleEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluatedPostingLine {
    /// Emitting rule identifier.
    pub rule_id: String,
    /// Semantic debit role.
    pub debit_role: String,
    /// Semantic credit role.
    pub credit_role: String,
    /// Exact positive monetary amount in minor units.
    pub amount: Money,
    /// Signed tax-grid tags attached to this emission.
    pub tax_grid_tags: Vec<String>,
}

/// Immutable trace record for one executed posting rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleCalcTrace {
    /// Executed rule identifier.
    pub rule_id: String,
    /// Overridden default rule identifier, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<String>,
    /// Statutory/methodology reference, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_ref: Option<String>,
    /// Ordered variable values produced by `calculations`.
    pub calculated_vars: BTreeMap<String, i64>,
    /// Number of non-zero posting lines emitted by this rule.
    pub emitted_line_count: usize,
}

/// Complete deterministic output of evaluating [`PostingRuleEngine`] over document facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostingEvaluationResult {
    /// Emitted balanced debit/credit semantic lines.
    pub lines: Vec<EvaluatedPostingLine>,
    /// Audit traces of all winning rules in execution order.
    pub traces: Vec<RuleCalcTrace>,
    /// Total debit (equal to total credit) minor units in the target currency.
    pub balanced_total: Money,
    /// Canonical RFC 8785 JCS SHA-256 digest of `(lines, traces)` for immutable stamping.
    pub rule_trace_sha256: String,
}

struct CompiledCalcStep {
    var: String,
    expr: PostingIntExpr,
}

struct CompiledPostingTemplate {
    debit_role: String,
    credit_role: String,
    amount: PostingIntExpr,
    tax_grid_tags: Vec<String>,
}

struct CompiledPostingRule {
    rule_id: String,
    priority: i32,
    overrides: Option<String>,
    legal_ref: Option<String>,
    when: PostingPredicate,
    calculations: Vec<CompiledCalcStep>,
    postings: Vec<CompiledPostingTemplate>,
}

/// Load-time compiled declarative posting rule engine (zero loops, zero floats).
pub struct PostingRuleEngine {
    rules: Vec<CompiledPostingRule>,
    overrides_by_rule: BTreeMap<String, String>,
    currency_exponent: u8,
}

impl PostingRuleEngine {
    /// Compiles and audits all `.atcp` posting rules at load time.
    pub fn compile(rules: Vec<PostingRuleSpec>, currency_exponent: u8) -> Result<Self, RuleError> {
        if currency_exponent > 6 {
            return Err(RuleError::Invalid("currency exponent must be <= 6".into()));
        }
        let mut seen_ids = BTreeSet::new();
        let mut overrides_by_rule = BTreeMap::new();
        let mut compiled = Vec::with_capacity(rules.len());

        for spec in rules {
            if spec.rule_id.trim().is_empty() {
                return Err(RuleError::Invalid("rule_id must be non-empty".into()));
            }
            if !seen_ids.insert(spec.rule_id.clone()) {
                return Err(RuleError::Invalid(format!(
                    "duplicate posting rule `{}`",
                    spec.rule_id
                )));
            }
            if spec.postings.is_empty() {
                return Err(RuleError::Invalid(format!(
                    "posting rule `{}` must declare at least one posting",
                    spec.rule_id
                )));
            }
            if let Some(target) = &spec.overrides {
                overrides_by_rule.insert(spec.rule_id.clone(), target.clone());
            }

            let when = PostingPredicate::compile(&spec.when)?;
            let mut vars_seen = BTreeSet::new();
            let mut calculations = Vec::with_capacity(spec.calculations.len());
            for step in spec.calculations {
                if step.var.trim().is_empty() || !vars_seen.insert(step.var.clone()) {
                    return Err(RuleError::Invalid(format!(
                        "invalid or duplicate calculation var `{}` in rule `{}`",
                        step.var, spec.rule_id
                    )));
                }
                calculations.push(CompiledCalcStep {
                    var: step.var,
                    expr: PostingIntExpr::compile(&step.expr)?,
                });
            }

            let mut postings = Vec::with_capacity(spec.postings.len());
            for tmpl in spec.postings {
                if tmpl.debit_role.trim().is_empty() || tmpl.credit_role.trim().is_empty() {
                    return Err(RuleError::Invalid(format!(
                        "empty debit/credit role in rule `{}`",
                        spec.rule_id
                    )));
                }
                postings.push(CompiledPostingTemplate {
                    debit_role: tmpl.debit_role,
                    credit_role: tmpl.credit_role,
                    amount: PostingIntExpr::compile(&tmpl.amount)?,
                    tax_grid_tags: tmpl.tax_grid_tags,
                });
            }

            compiled.push(CompiledPostingRule {
                rule_id: spec.rule_id,
                priority: spec.priority,
                overrides: spec.overrides,
                legal_ref: spec.legal_ref,
                when,
                calculations,
                postings,
            });
        }

        for (rule_id, target) in &overrides_by_rule {
            if !seen_ids.contains(target) {
                return Err(RuleError::Invalid(format!(
                    "rule `{rule_id}` overrides unknown rule `{target}`"
                )));
            }
            let mut visited = BTreeSet::new();
            let mut cursor = Some(rule_id.as_str());
            while let Some(node) = cursor {
                if !visited.insert(node) {
                    return Err(RuleError::Invalid(format!(
                        "cyclic override chain involving `{rule_id}`"
                    )));
                }
                cursor = overrides_by_rule.get(node).map(String::as_str);
            }
        }

        Ok(Self {
            rules: compiled,
            overrides_by_rule,
            currency_exponent,
        })
    }

    /// Parses and compiles `.atcp` `posting_rules.json` at load time.
    pub fn from_json(raw_json: &str, currency_exponent: u8) -> Result<Self, RuleError> {
        let specs: Vec<PostingRuleSpec> =
            serde_json::from_str(raw_json).map_err(|e| RuleError::Invalid(e.to_string()))?;
        Self::compile(specs, currency_exponent)
    }

    /// Number of compiled rules loaded in this engine.
    #[must_use]
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Evaluates compiled posting rules over zero-float document facts.
    pub fn evaluate(
        &self,
        facts: &BTreeMap<String, CelFactValue>,
        currency: CurrencyCode,
    ) -> Result<PostingEvaluationResult, RuleError> {
        let base_cel: BTreeMap<String, cel::Value> = facts
            .iter()
            .map(|(k, v)| (k.clone(), v.to_cel_value()))
            .collect();

        let mut matched: Vec<&CompiledPostingRule> = Vec::new();
        for rule in &self.rules {
            if rule
                .when
                .evaluate(&base_cel, self.currency_exponent, || || false)?
            {
                matched.push(rule);
            }
        }

        let winners = self.resolve_overrides(matched)?;

        let mut lines = Vec::new();
        let mut traces = Vec::new();
        let mut debit_total: i128 = 0;
        let mut credit_total: i128 = 0;

        for rule in winners {
            let mut scope = base_cel.clone();
            let mut calculated_vars = BTreeMap::new();
            for step in &rule.calculations {
                let value = step
                    .expr
                    .evaluate(&scope, self.currency_exponent, || || false)?;
                calculated_vars.insert(step.var.clone(), value);
                scope.insert(step.var.clone(), cel::Value::Int(value));
            }

            let mut emitted = 0_usize;
            for tmpl in &rule.postings {
                let minor = tmpl
                    .amount
                    .evaluate(&scope, self.currency_exponent, || || false)?;
                if minor < 0 {
                    return Err(RuleError::Invalid(format!(
                        "posting rule `{}` produced negative amount {minor}",
                        rule.rule_id
                    )));
                }
                if minor == 0 {
                    continue;
                }
                let money =
                    Money::new(minor, currency).map_err(|e| RuleError::Invalid(e.to_string()))?;
                debit_total = debit_total
                    .checked_add(i128::from(money.minor))
                    .ok_or_else(|| RuleError::Invalid("debit sum overflow".into()))?;
                credit_total = credit_total
                    .checked_add(i128::from(money.minor))
                    .ok_or_else(|| RuleError::Invalid("credit sum overflow".into()))?;
                lines.push(EvaluatedPostingLine {
                    rule_id: rule.rule_id.clone(),
                    debit_role: tmpl.debit_role.clone(),
                    credit_role: tmpl.credit_role.clone(),
                    amount: money,
                    tax_grid_tags: tmpl.tax_grid_tags.clone(),
                });
                emitted += 1;
            }

            traces.push(RuleCalcTrace {
                rule_id: rule.rule_id.clone(),
                overrides: rule.overrides.clone(),
                legal_ref: rule.legal_ref.clone(),
                calculated_vars,
                emitted_line_count: emitted,
            });
        }

        if debit_total != credit_total {
            return Err(RuleError::Invalid("unbalanced posting evaluation".into()));
        }
        let total_minor = i64::try_from(debit_total)
            .map_err(|_| RuleError::Invalid("balanced total overflow".into()))?;
        let balanced_total =
            Money::new(total_minor, currency).map_err(|e| RuleError::Invalid(e.to_string()))?;
        let rule_trace_sha256 =
            jcs_sha256_hex(&(&lines, &traces)).map_err(|e| RuleError::Invalid(e.to_string()))?;

        Ok(PostingEvaluationResult {
            lines,
            traces,
            balanced_total,
            rule_trace_sha256,
        })
    }

    fn resolve_overrides<'a>(
        &'a self,
        matched: Vec<&'a CompiledPostingRule>,
    ) -> Result<Vec<&'a CompiledPostingRule>, RuleError> {
        let mut suppressed = BTreeSet::new();
        for rule in &matched {
            let mut cursor = self
                .overrides_by_rule
                .get(&rule.rule_id)
                .map(String::as_str);
            while let Some(target) = cursor {
                suppressed.insert(target);
                cursor = self.overrides_by_rule.get(target).map(String::as_str);
            }
        }

        let surviving: Vec<&CompiledPostingRule> = matched
            .into_iter()
            .filter(|r| !suppressed.contains(r.rule_id.as_str()))
            .collect();

        // If multiple surviving rules override the same target, pick strictly highest priority.
        let mut by_override_target: BTreeMap<&str, Vec<&CompiledPostingRule>> = BTreeMap::new();
        let mut winners: Vec<&CompiledPostingRule> = Vec::new();
        for rule in surviving {
            if let Some(target) = rule.overrides.as_deref() {
                by_override_target.entry(target).or_default().push(rule);
            } else {
                winners.push(rule);
            }
        }
        for (target, mut competitors) in by_override_target {
            competitors.sort_by(|l, r| {
                r.priority
                    .cmp(&l.priority)
                    .then_with(|| l.rule_id.cmp(&r.rule_id))
            });
            if competitors.len() > 1 && competitors[0].priority == competitors[1].priority {
                return Err(RuleError::Invalid(format!(
                    "ambiguous override priority tie for `{target}` between `{}` and `{}`",
                    competitors[0].rule_id, competitors[1].rule_id
                )));
            }
            winners.push(competitors[0]);
        }

        winners.sort_by(|l, r| {
            r.priority
                .cmp(&l.priority)
                .then_with(|| l.rule_id.cmp(&r.rule_id))
        });
        Ok(winners)
    }
}

#[cfg(test)]
mod tests;
