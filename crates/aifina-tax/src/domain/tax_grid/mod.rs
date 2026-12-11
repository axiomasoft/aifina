//! Layer-1 `TaxGridAggregator` (Odoo `account.tag` / tax grid model) and `KsRuleAst` evaluator.
//!
//! Aggregates signed posting tags into hierarchical statutory report lines in exact `i64`/`i128`
//! minor units, populates [`Aggregates`] (`tags` + `cells`), and evaluates compiled cross-line
//! control invariants (`KsRuleAst`) via the bounded zero-float CEL engine.

mod graph;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aifina_core::{CurrencyCode, Money, ProblemDetails, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::cel::{Aggregates, Predicate, RuleError};
use super::posting_rules::EvaluatedPostingLine;
use graph::{LineKey, bounded_minor, parse_signed_tag, topo_sort_lines};

/// Arithmetic sign applied when accumulating a tag or referenced report line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GridSign {
    /// Add term to the report line (`+1`).
    Add,
    /// Subtract term from the report line (`-1`).
    Sub,
}

impl GridSign {
    #[must_use]
    const fn factor(self) -> i128 {
        match self {
            Self::Add => 1,
            Self::Sub => -1,
        }
    }
}

/// Severity level of a cross-line control invariant (`KsRuleAst`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum KsSeverity {
    /// Blocks filing submission on failure.
    Critical,
    /// Recorded as an advisory finding without blocking submission.
    Warning,
}

/// Single contributor term inside a [`TaxGridLineSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaxGridTerm {
    /// Accumulate signed posting totals for `tag` (bare tag name without `+`/`-` prefix).
    Tag {
        /// Canonical tag identifier (e.g. `"SALES_GROSS_STD"`).
        tag: String,
        /// Sign applied when adding the tag total into the line.
        sign: GridSign,
    },
    /// Reference another report line `(section, line_code)` in the same form.
    LineRef {
        /// Target section code.
        section: String,
        /// Target line code.
        line_code: String,
        /// Sign applied to the referenced line total.
        sign: GridSign,
    },
}

/// Declarative report line definition loaded from `.atcp` `tax_grids.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxGridLineSpec {
    /// Report section identifier (e.g. `"SEC_01"`).
    pub section: String,
    /// Line identifier within the section (e.g. `"010"`).
    pub line_code: String,
    /// Human-readable description.
    #[serde(default)]
    pub description: String,
    /// Ordered tag and line-reference terms summed into this line.
    pub terms: Vec<TaxGridTerm>,
}

/// Cross-line control rule specification loaded from `.atcp` `tax_grids.json` / `ks_rules_ast`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KsRuleSpec {
    /// Unique control rule code (e.g. `"KS_01"`).
    pub code: String,
    /// Blocking vs warning severity.
    pub severity: KsSeverity,
    /// Bounded zero-float CEL predicate over `read_cell(...)` / `tag_sum(...)`.
    pub expression: String,
    /// Optional statutory citation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_ref: Option<String>,
}

/// Complete declarative tax grid & cross-line control specification for one form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxGridSpec {
    /// Form identifier inside the pack.
    pub form_code: String,
    /// Currency minor-unit exponent (`0..=6`) used by CEL rounding helpers.
    pub currency_exponent: u8,
    /// Report line definitions.
    pub lines: Vec<TaxGridLineSpec>,
    /// Cross-line control invariants.
    #[serde(default)]
    pub ks_rules: Vec<KsRuleSpec>,
}

/// Compiled cross-line control AST backed by bounded zero-float [`Predicate`].
pub struct KsRuleAst {
    /// Unique control code.
    pub code: String,
    /// Control severity.
    pub severity: KsSeverity,
    /// Original CEL source expression.
    pub expression: String,
    /// Optional statutory citation.
    pub legal_ref: Option<String>,
    predicate: Predicate,
}

impl KsRuleAst {
    /// Compiles and audits a [`KsRuleSpec`] at pack load time.
    pub fn compile(spec: KsRuleSpec) -> Result<Self, TaxGridError> {
        if spec.code.trim().is_empty() {
            return Err(TaxGridError::InvalidSpec(
                "ks rule code must be non-empty".to_owned(),
            ));
        }
        let predicate = Predicate::compile(&spec.expression)?;
        Ok(Self {
            code: spec.code,
            severity: spec.severity,
            expression: spec.expression,
            legal_ref: spec.legal_ref,
            predicate,
        })
    }

    /// Evaluates this compiled cross-line invariant against pre-aggregated grid totals.
    pub fn evaluate(
        &self,
        aggregates: Arc<Aggregates>,
        currency_exponent: u8,
    ) -> Result<bool, RuleError> {
        self.predicate
            .evaluate(&BTreeMap::new(), aggregates, currency_exponent, || || false)
    }
}

/// Single tagged monetary amount fed into [`TaxGridAggregator`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaggedPostingAmount {
    /// Exact monetary value in reporting currency.
    pub amount: Money,
    /// Signed tags (`"+TAG"`, `"-TAG"`, or `"TAG"` treated as `+TAG`).
    pub tax_grid_tags: Vec<String>,
}

impl From<&EvaluatedPostingLine> for TaggedPostingAmount {
    fn from(line: &EvaluatedPostingLine) -> Self {
        Self {
            amount: line.amount,
            tax_grid_tags: line.tax_grid_tags.clone(),
        }
    }
}

/// Failed cross-line control finding emitted by [`TaxGridAggregator::aggregate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KsFinding {
    /// Failed control rule code.
    pub code: String,
    /// Blocking vs warning severity.
    pub severity: KsSeverity,
    /// Optional statutory reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_ref: Option<String>,
}

/// Aggregated report lines, tag totals, and evaluated cross-line control results.
#[derive(Debug)]
pub struct TaxGridReport {
    /// Form code.
    pub form_code: String,
    /// Reporting currency enforced uniformly across all inputs.
    pub currency: CurrencyCode,
    /// Accumulated signed tag totals in exact minor units.
    pub tag_totals: BTreeMap<String, Money>,
    /// Computed report lines keyed by `(section, line_code)`.
    pub lines: BTreeMap<(String, String), Money>,
    /// Populated [`Aggregates`] ready for downstream `cel::Predicate` controls.
    pub aggregates: Aggregates,
    /// Failed `KsRuleAst` cross-line invariants.
    pub ks_findings: Vec<KsFinding>,
    /// `true` iff zero `KsSeverity::Critical` invariants failed.
    pub all_critical_passed: bool,
    /// Canonical RFC 8785 JCS SHA-256 digest of `(form_code, tag_totals, lines, ks_findings)`.
    pub report_jcs_sha256: String,
}

/// Failure while compiling or evaluating [`TaxGridAggregator`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TaxGridError {
    /// Malformed grid or line specification.
    #[error("invalid tax grid specification: {0}")]
    InvalidSpec(String),
    /// Duplicate `(section, line_code)` or `KsRuleSpec.code`.
    #[error("duplicate tax grid identifier `{0}`")]
    DuplicateId(String),
    /// A `LineRef` term points to a missing line.
    #[error("line `{from}` references unknown line `{target}`")]
    UnknownLineRef {
        /// Referencing line key.
        from: String,
        /// Missing target line key.
        target: String,
    },
    /// Line references contain a dependency cycle.
    #[error("cyclic line reference involving `{0}`")]
    CyclicLineReference(String),
    /// Input posting uses a currency different from the report currency.
    #[error("currency mismatch in tax grid aggregation: expected {expected}, got {actual}")]
    CurrencyMismatch {
        /// Expected report currency.
        expected: CurrencyCode,
        /// Actual posting currency.
        actual: CurrencyCode,
    },
    /// Invalid signed tag string (empty or bare sign).
    #[error("invalid tax grid tag `{0}`")]
    InvalidTag(String),
    /// Monetary accumulation overflow or ceiling exceeded.
    #[error("integer overflow in tax grid aggregation")]
    Overflow,
    /// Underlying CEL compile/evaluation error.
    #[error("{0}")]
    Cel(#[from] RuleError),
}

impl TaxGridError {
    /// Maps this error to an RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn problem(self) -> ProblemDetails {
        if let Self::Cel(err) = self {
            return err.problem();
        }
        ProblemDetails::from_code("aifina.tax.tax_grid_error", self.to_string()).with_status(422)
    }
}

/// Load-time validated tax grid aggregator with compiled [`KsRuleAst`] cross-line invariants.
pub struct TaxGridAggregator {
    form_code: String,
    currency_exponent: u8,
    eval_order: Vec<TaxGridLineSpec>,
    ks_rules: Vec<KsRuleAst>,
}

impl TaxGridAggregator {
    /// Validates lines, computes an acyclic topological order, and compiles all [`KsRuleAst`]s.
    pub fn compile(spec: TaxGridSpec) -> Result<Self, TaxGridError> {
        if spec.form_code.trim().is_empty() || spec.currency_exponent > 6 {
            return Err(TaxGridError::InvalidSpec(
                "form_code must be non-empty and currency_exponent <= 6".to_owned(),
            ));
        }

        let mut lines_by_key: BTreeMap<LineKey, TaxGridLineSpec> = BTreeMap::new();
        for line in spec.lines {
            if line.section.trim().is_empty() || line.line_code.trim().is_empty() {
                return Err(TaxGridError::InvalidSpec(
                    "line section and line_code must be non-empty".to_owned(),
                ));
            }
            for term in &line.terms {
                if let TaxGridTerm::Tag { tag, .. } = term
                    && (tag.trim().is_empty() || tag.starts_with('+') || tag.starts_with('-'))
                {
                    return Err(TaxGridError::InvalidTag(tag.clone()));
                }
            }
            let key = (line.section.clone(), line.line_code.clone());
            if lines_by_key.insert(key.clone(), line).is_some() {
                return Err(TaxGridError::DuplicateId(format!("{}:{}", key.0, key.1)));
            }
        }

        let eval_order = topo_sort_lines(&lines_by_key)?;

        let mut ks_seen = BTreeSet::new();
        let mut ks_rules = Vec::with_capacity(spec.ks_rules.len());
        for ks in spec.ks_rules {
            if !ks_seen.insert(ks.code.clone()) {
                return Err(TaxGridError::DuplicateId(ks.code));
            }
            ks_rules.push(KsRuleAst::compile(ks)?);
        }

        Ok(Self {
            form_code: spec.form_code,
            currency_exponent: spec.currency_exponent,
            eval_order,
            ks_rules,
        })
    }

    /// Parses and compiles `.atcp` `tax_grids.json`.
    pub fn from_json(raw_json: &str) -> Result<Self, TaxGridError> {
        let spec: TaxGridSpec =
            serde_json::from_str(raw_json).map_err(|e| TaxGridError::InvalidSpec(e.to_string()))?;
        Self::compile(spec)
    }

    /// Returns compiled cross-line [`KsRuleAst`] invariants.
    #[must_use]
    pub fn ks_rules(&self) -> &[KsRuleAst] {
        &self.ks_rules
    }

    /// Aggregates tagged postings into report lines and runs all compiled [`KsRuleAst`] checks.
    pub fn aggregate(
        &self,
        currency: CurrencyCode,
        postings: &[TaggedPostingAmount],
    ) -> Result<TaxGridReport, TaxGridError> {
        let mut raw_tags: BTreeMap<String, i128> = BTreeMap::new();
        for posting in postings {
            if posting.amount.currency != currency {
                return Err(TaxGridError::CurrencyMismatch {
                    expected: currency,
                    actual: posting.amount.currency,
                });
            }
            for raw_tag in &posting.tax_grid_tags {
                let (sign, name) = parse_signed_tag(raw_tag)?;
                let delta = i128::from(posting.amount.minor)
                    .checked_mul(sign.factor())
                    .ok_or(TaxGridError::Overflow)?;
                let slot = raw_tags.entry(name.to_owned()).or_insert(0);
                *slot = slot.checked_add(delta).ok_or(TaxGridError::Overflow)?;
            }
        }

        let mut tag_totals = BTreeMap::new();
        let mut aggregates = Aggregates::default();
        for (tag, total) in raw_tags {
            let minor = bounded_minor(total)?;
            tag_totals.insert(
                tag.clone(),
                Money::new(minor, currency).map_err(|_| TaxGridError::Overflow)?,
            );
            aggregates.tags.insert(tag, minor);
        }

        let mut lines = BTreeMap::new();
        for line in &self.eval_order {
            let mut sum: i128 = 0;
            for term in &line.terms {
                let value = match term {
                    TaxGridTerm::Tag { tag, sign } => {
                        let base = i128::from(aggregates.tags.get(tag).copied().unwrap_or(0));
                        base.checked_mul(sign.factor())
                            .ok_or(TaxGridError::Overflow)?
                    }
                    TaxGridTerm::LineRef {
                        section,
                        line_code,
                        sign,
                    } => {
                        let base = i128::from(
                            aggregates
                                .cells
                                .get(&(section.clone(), line_code.clone()))
                                .copied()
                                .unwrap_or(0),
                        );
                        base.checked_mul(sign.factor())
                            .ok_or(TaxGridError::Overflow)?
                    }
                };
                sum = sum.checked_add(value).ok_or(TaxGridError::Overflow)?;
            }
            let minor = bounded_minor(sum)?;
            let key = (line.section.clone(), line.line_code.clone());
            lines.insert(
                key.clone(),
                Money::new(minor, currency).map_err(|_| TaxGridError::Overflow)?,
            );
            aggregates.cells.insert(key, minor);
        }

        let shared_agg = Arc::new(aggregates);
        let mut ks_findings = Vec::new();
        for ks in &self.ks_rules {
            if !ks.evaluate(Arc::clone(&shared_agg), self.currency_exponent)? {
                ks_findings.push(KsFinding {
                    code: ks.code.clone(),
                    severity: ks.severity,
                    legal_ref: ks.legal_ref.clone(),
                });
            }
        }
        let all_critical_passed = !ks_findings
            .iter()
            .any(|f| f.severity == KsSeverity::Critical);
        let aggregates = Arc::try_unwrap(shared_agg).unwrap_or_default();

        let digest_payload = (
            &self.form_code,
            &tag_totals,
            lines
                .iter()
                .map(|((s, l), m)| (format!("{s}:{l}"), *m))
                .collect::<BTreeMap<_, _>>(),
            &ks_findings,
        );
        let report_jcs_sha256 = jcs_sha256_hex(&digest_payload)
            .map_err(|e| TaxGridError::InvalidSpec(e.to_string()))?;

        Ok(TaxGridReport {
            form_code: self.form_code.clone(),
            currency,
            tag_totals,
            lines,
            aggregates,
            ks_findings,
            all_critical_passed,
            report_jcs_sha256,
        })
    }
}
