//! Bounded CEL predicates for pack rules, eligibility and return controls.
mod ast;
mod functions;
pub use functions::Aggregates;

use aifina_core::MAX_GL_MINOR;
use cel::{
    Context, Env, ExecutionError, Interrupt, RuntimeOptions, Value,
    common::{ast::IdedExpr, value::CowVal},
    context::VariableResolver,
};
use std::collections::BTreeMap;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use thiserror::Error;

/// Failure before a rule may contribute to a tax decision.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RuleError {
    /// Expression or evaluation cost exceeds the pack budget.
    #[error("aifina.tax.cel_dos_limit_exceeded")]
    Limit,
    /// Non-integer numeric data was supplied.
    #[error("aifina.tax.cel_float_forbidden")]
    Float,
    /// A function or syntax form is outside the tax grammar.
    #[error("aifina.tax.cel_forbidden")]
    Forbidden,
    /// Compilation, binding or evaluation failed.
    #[error("aifina.tax.cel_invalid: {0}")]
    Invalid(String),
}

impl RuleError {
    /// Preserve the CEL refusal code across staging, reads and command receipts.
    pub fn problem(self) -> aifina_core::ProblemDetails {
        let code = match &self {
            Self::Limit => "aifina.tax.cel_dos_limit_exceeded",
            Self::Float => "aifina.tax.cel_float_forbidden",
            Self::Forbidden => "aifina.tax.cel_forbidden",
            Self::Invalid(_) => "aifina.tax.cel_invalid",
        };
        aifina_core::ProblemDetails::from_code(code, self.to_string()).with_status(422)
    }
}

fn env() -> Arc<Env> {
    static ENV: OnceLock<Arc<Env>> = OnceLock::new();
    Arc::clone(ENV.get_or_init(|| {
        let mut env = Env::stdlib().with_optional_support(false);
        env.set_options(RuntimeOptions::default().with_max_iterations(1024));
        Arc::new(env)
    }))
}

struct Facts<'a> {
    values: &'a BTreeMap<String, Value>,
    invalid: AtomicBool,
}

fn allowed_value(v: &Value) -> bool {
    match v {
        Value::Int(_)
        | Value::UInt(_)
        | Value::String(_)
        | Value::Bool(_)
        | Value::Null
        | Value::Bytes(_) => true,
        Value::List(l) => l.iter().all(allowed_value),
        Value::Map(m) => m.map.values().all(allowed_value),
        _ => false,
    }
}
impl VariableResolver for Facts<'_> {
    fn resolve<'b>(&'b self, name: &str) -> Option<CowVal<'b, 'b>> {
        let value = self.values.get(name)?;
        if !allowed_value(value) {
            self.invalid.store(true, Ordering::Relaxed);
            return None;
        }
        value.clone().try_into().ok().map(CowVal::Owned)
    }
}

/// Deterministic poll-step ceiling combined with an optional live-deadline interrupt.
pub struct PollGuard<'a> {
    polls: AtomicU32,
    max_polls: u32,
    deadline: &'a dyn Interrupt,
}

impl<'a> PollGuard<'a> {
    /// Enforce the 2,048-poll ceiling alongside a host deadline or replay interrupt.
    #[must_use]
    pub fn new(deadline: &'a dyn Interrupt) -> Self {
        Self {
            polls: AtomicU32::new(0),
            max_polls: 2048,
            deadline,
        }
    }
}

impl Interrupt for PollGuard<'_> {
    fn is_interrupted(&self) -> bool {
        self.polls.fetch_add(1, Ordering::Relaxed) >= self.max_polls
            || self.deadline.is_interrupted()
    }
}

fn parse_source(source: &str) -> Result<IdedExpr, RuleError> {
    if source.len() > 4096 {
        return Err(RuleError::Limit);
    }
    cel::parser::PrattParser::new()
        .max_recursion_depth(48)
        .max_expression_node_count(256)
        .parse(source)
        .map_err(|e| {
            if e.errors.iter().any(|issue| {
                issue.msg.starts_with("expression recursion limit exceeded")
                    || issue.msg.starts_with("expression count exceeds limit")
            }) {
                RuleError::Limit
            } else {
                RuleError::Invalid(e.to_string())
            }
        })
}

fn eval_ast<I: Interrupt>(
    expression: &IdedExpr,
    facts: &BTreeMap<String, Value>,
    register_fns: impl FnOnce(&mut Context<'_, '_>) -> Result<(), cel::DeclarationError>,
    begin_deadline: impl FnOnce() -> I,
) -> Result<Value, RuleError> {
    let facts = Facts {
        values: facts,
        invalid: AtomicBool::new(false),
    };
    let mut prepared = Context::with_env(env());
    register_fns(&mut prepared).map_err(|e| RuleError::Invalid(e.to_string()))?;
    prepared.set_variable_resolver(&facts);
    let deadline = begin_deadline();
    let guard = PollGuard::new(&deadline);
    let mut ctx = prepared;
    ctx.set_interrupt(&guard);
    if deadline.is_interrupted() {
        return Err(RuleError::Limit);
    }
    let result = Value::resolve(expression, &ctx);
    if facts.invalid.load(Ordering::Relaxed) {
        return Err(RuleError::Float);
    }
    if deadline.is_interrupted() {
        return Err(RuleError::Limit);
    }
    match result {
        Ok(v) if !allowed_value(&v) => Err(RuleError::Float),
        Ok(v) => Ok(v),
        Err(ExecutionError::Interrupted | ExecutionError::IterationBudgetExceeded { .. }) => {
            Err(RuleError::Limit)
        }
        Err(e) => Err(RuleError::Invalid(e.to_string())),
    }
}

/// A program whose complete expanded AST passed the pack policy.
pub struct Predicate {
    expression: IdedExpr,
    uses_host_functions: bool,
}

impl Predicate {
    /// Compile and audit once before activating a rule.
    pub fn compile(source: &str) -> Result<Self, RuleError> {
        let p = parse_source(source)?;
        let uses_host_functions = ast::audit(&p)?;
        Ok(Self {
            expression: p,
            uses_host_functions,
        })
    }

    /// Begin the per-evaluation watchdog after binding preloaded facts and host functions.
    pub fn evaluate<I: Interrupt>(
        &self,
        facts: &BTreeMap<String, Value>,
        aggregates: Arc<Aggregates>,
        exponent: u8,
        begin_deadline: impl FnOnce() -> I,
    ) -> Result<bool, RuleError> {
        let uses = self.uses_host_functions;
        let value = eval_ast(
            &self.expression,
            facts,
            move |ctx| {
                if uses {
                    functions::register(ctx, aggregates, exponent)
                } else {
                    Ok(())
                }
            },
            begin_deadline,
        )?;
        match value {
            Value::Bool(b) => Ok(b),
            _ => Err(RuleError::Invalid("predicate must return bool".into())),
        }
    }
}

/// Turing-incomplete (zero loops/comprehensions, zero float) boolean AST for posting rules.
pub struct PostingPredicate {
    expression: IdedExpr,
    uses_host_functions: bool,
}

impl PostingPredicate {
    /// Compiles and audits a posting-rule `when` expression at pack load time.
    pub fn compile(source: &str) -> Result<Self, RuleError> {
        let p = parse_source(source)?;
        let uses_host_functions = ast::audit_posting_expr(&p)?;
        Ok(Self {
            expression: p,
            uses_host_functions,
        })
    }

    /// Evaluates the compiled predicate using strictly pure posting functions.
    pub fn evaluate<I: Interrupt>(
        &self,
        facts: &BTreeMap<String, Value>,
        exponent: u8,
        begin_deadline: impl FnOnce() -> I,
    ) -> Result<bool, RuleError> {
        let uses = self.uses_host_functions;
        let value = eval_ast(
            &self.expression,
            facts,
            move |ctx| {
                if uses {
                    functions::register_posting(ctx, exponent)
                } else {
                    Ok(())
                }
            },
            begin_deadline,
        )?;
        match value {
            Value::Bool(b) => Ok(b),
            _ => Err(RuleError::Invalid(
                "posting rule `when` expression must return bool".into(),
            )),
        }
    }
}

/// Turing-incomplete (zero loops/comprehensions, zero float) integer AST for posting calculations.
pub struct PostingIntExpr {
    expression: IdedExpr,
    uses_host_functions: bool,
}

impl PostingIntExpr {
    /// Compiles and audits a posting-rule calculation or amount expression at pack load time.
    pub fn compile(source: &str) -> Result<Self, RuleError> {
        let p = parse_source(source)?;
        let uses_host_functions = ast::audit_posting_expr(&p)?;
        Ok(Self {
            expression: p,
            uses_host_functions,
        })
    }

    /// Evaluates the compiled integer expression and enforces `±MAX_GL_MINOR`.
    pub fn evaluate<I: Interrupt>(
        &self,
        facts: &BTreeMap<String, Value>,
        exponent: u8,
        begin_deadline: impl FnOnce() -> I,
    ) -> Result<i64, RuleError> {
        let uses = self.uses_host_functions;
        let value = eval_ast(
            &self.expression,
            facts,
            move |ctx| {
                if uses {
                    functions::register_posting(ctx, exponent)
                } else {
                    Ok(())
                }
            },
            begin_deadline,
        )?;
        match value {
            Value::Int(n) if (-MAX_GL_MINOR..=MAX_GL_MINOR).contains(&n) => Ok(n),
            Value::Int(_) => Err(RuleError::Invalid(
                "posting calculation exceeded safe monetary range".into(),
            )),
            _ => Err(RuleError::Invalid(
                "posting calculation expression must return signed integer".into(),
            )),
        }
    }
}
