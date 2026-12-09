//! Strict IR admission and deterministic preparation of declarative posting amounts.
use crate::{
    domain::invalid,
    domain::{form_session::DirtyConeDag, key_ledger_reconciler::IrKeyLedger},
};
use aifina_core::{
    CurrencyCode, Money, ProblemDetails, RoundingMode, canonicalize_jcs_bytes, div_rounded,
    jcs_sha256_hex, scan_json_strict,
};
use cel::{
    IdedExpr, Program,
    common::ast::{Expr, LiteralValue},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

pub(crate) const IR_SCHEMA: &str =
    include_str!("../../../../../../plan/examples/schemas/axioma-ir-v2.schema.json");

/// Schema-validated bundle. The original signed AST is retained losslessly.
pub struct AxiomaIrBundle {
    pub(crate) ast: Value,
    ledger: IrKeyLedger,
    rules: Vec<DeclarativePostingRule>,
}

pub(crate) fn items<'a>(node: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    node[key].as_array().into_iter().flatten()
}

impl AxiomaIrBundle {
    /// Decode against the checked-in Draft 2020-12 schema and check local IR closure.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(invalid)?;
        let ast: Value = serde_json::from_slice(bytes).map_err(invalid)?;
        crate::domain::catalog_guard::reject_xpath(&ast)?;
        static VALIDATOR: OnceLock<Result<jsonschema::Validator, String>> = OnceLock::new();
        let validator = VALIDATOR
            .get_or_init(|| {
                let schema = serde_json::from_str(IR_SCHEMA).map_err(|e| e.to_string())?;
                jsonschema::draft202012::options()
                    .should_validate_formats(true)
                    .build(&schema)
                    .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(invalid)?;
        validator.validate(&ast).map_err(invalid)?;
        let ledger: IrKeyLedger =
            serde_json::from_value(ast["keyLedger"].clone()).map_err(invalid)?;
        ledger.reconcile(&ast, None)?;
        validate_expressions(&ast)?;
        let mut rules = Vec::new();
        for doc in items(&ast, "documents") {
            for rule in items(doc, "postingRules") {
                let rule: DeclarativePostingRule =
                    serde_json::from_value(rule.clone()).map_err(invalid)?;
                if matches!(
                    rule.nu_policy,
                    NuPolicy::ExplicitExpr | NuPolicy::TemporaryDiff
                ) && rule.nu_amount_minor_expr.is_none()
                {
                    return Err(invalid("Missing nuAmountMinorExpr"));
                }
                rules.push(rule);
            }
        }
        Ok(Self { ast, ledger, rules })
    }
    /// Exact canonical bundle, including the attestation.
    pub fn jcs(&self) -> Result<Vec<u8>, ProblemDetails> {
        canonicalize_jcs_bytes(&self.ast).map_err(invalid)
    }
    /// Digest covered by the attestation. Remove exactly that subtree before hashing.
    pub fn ast_digest(&self) -> Result<String, ProblemDetails> {
        let mut ast = self.ast.clone();
        ast["publishGates"]
            .as_object_mut()
            .ok_or_else(|| invalid("Missing publish gates"))?
            .remove("attestation");
        Ok(format!("sha256:{}", jcs_sha256_hex(&ast).map_err(invalid)?))
    }
    /// Check persistent identity history when replacing an active module.
    pub fn reconcile(&self, previous: &Self) -> Result<(), ProblemDetails> {
        if self.ast["moduleKey"] != previous.ast["moduleKey"] {
            return Err(invalid("Module mismatch"));
        }
        self.ledger.reconcile(&self.ast, Some(&previous.ledger))
    }
    /// Rules in their declaration order.
    pub fn posting_rules(&self) -> &[DeclarativePostingRule] {
        &self.rules
    }
}

/// Closed tax-accounting policy on a posting rule.
#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum NuPolicy {
    #[default]
    SameAsBu,
    ExplicitExpr,
    NonDeductiblePerm,
    TemporaryDiff,
}
/// Schema-checked accounting rule projected from the signed bundle.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativePostingRule {
    /// Debit account code from the bundle.
    pub debit_account: String,
    /// Credit account code from the bundle.
    pub credit_account: String,
    /// Rounding required by the rule.
    pub rounding_mode: RoundingMode,
    amount_minor_expr: String,
    nu_amount_minor_expr: Option<String>,
    #[serde(default)]
    nu_policy: NuPolicy,
    #[serde(rename = "cel_expr")]
    predicate: Option<String>,
    when_axf_expr: Option<String>,
}

impl DeclarativePostingRule {
    /// Evaluate predicates, then book and tax amounts with checked wide intermediates.
    pub fn amounts(
        &self,
        fields: &BTreeMap<String, i64>,
        currency: CurrencyCode,
    ) -> Result<Option<(Money, Money)>, ProblemDetails> {
        let mut ctx = cel::Context::default();
        ctx.add_variable("doc", fields).map_err(invalid)?;
        for (name, value) in fields {
            if name != "doc" {
                ctx.add_variable_from_value(name, *value);
            }
        }
        for pred in [&self.when_axf_expr, &self.predicate].into_iter().flatten() {
            match checked_program(pred)?.0.execute(&ctx).map_err(invalid)? {
                cel::Value::Bool(true) => (),
                cel::Value::Bool(false) => return Ok(None),
                _ => return Err(invalid("Posting predicate must be boolean")),
            }
        }
        let eval = |source: &str| {
            let p = checked_expression(source, true)?.0;
            let v = integer_amount(p.expression(), fields, self.rounding_mode)?;
            Money::new(i64::try_from(v).map_err(invalid)?, currency).map_err(invalid)
        };
        let book = eval(&self.amount_minor_expr)?;
        let tax = match self.nu_policy {
            NuPolicy::SameAsBu => book,
            NuPolicy::NonDeductiblePerm => Money::zero(currency),
            NuPolicy::ExplicitExpr | NuPolicy::TemporaryDiff => eval(
                self.nu_amount_minor_expr
                    .as_deref()
                    .ok_or_else(|| invalid("Missing tax amount expression"))?,
            )?,
        };
        Ok(Some((book, tax)))
    }
}

fn integer_amount(
    node: &IdedExpr,
    fields: &BTreeMap<String, i64>,
    rounding: RoundingMode,
) -> Result<i128, ProblemDetails> {
    let lookup = |key: &str| {
        fields
            .get(key)
            .copied()
            .map(i128::from)
            .ok_or_else(|| invalid(format!("Unknown amount field {key}")))
    };
    match &node.expr {
        Expr::Literal(LiteralValue::Int(i)) => Ok(i128::from(i.into_inner())),
        Expr::Ident(id) => lookup(id),
        Expr::Select(s) if matches!(&s.operand.expr,Expr::Ident(v) if v=="doc") => lookup(&s.field),
        Expr::Call(c) => {
            let eval = |n: &IdedExpr| integer_amount(n, fields, rounding);
            let result = match (c.func_name.as_str(), c.args.as_slice()) {
                ("-_", [a]) => eval(a)?.checked_neg(),
                ("_+_", [a, b]) => eval(a)?.checked_add(eval(b)?),
                ("_-_", [a, b]) => eval(a)?.checked_sub(eval(b)?),
                ("_*_", [a, b]) => eval(a)?.checked_mul(eval(b)?),
                ("_/_", [a, b]) => {
                    return div_rounded(eval(a)?, eval(b)?, rounding).map_err(invalid);
                }
                _ => return Err(invalid("Expected integer amount expression")),
            };
            result.ok_or_else(|| invalid("Amount overflow"))
        }
        _ => Err(invalid("Expected integer amount expression")),
    }
}

fn checked_program(source: &str) -> Result<(Program, BTreeSet<String>), ProblemDetails> {
    checked_expression(source, false)
}

fn checked_expression(
    source: &str,
    amount: bool,
) -> Result<(Program, BTreeSet<String>), ProblemDetails> {
    if source.len() > 2048 {
        return Err(invalid("Expression exceeds IR source budget"));
    }
    let p = Program::compile(source).map_err(invalid)?;
    let mut pending = vec![p.expression()];
    let mut deps = BTreeSet::new();
    while let Some(node) = pending.pop() {
        if amount
            && !matches!(
                &node.expr,
                Expr::Ident(_) | Expr::Select(_) | Expr::Literal(LiteralValue::Int(_))
            )
            && !matches!(&node.expr,Expr::Call(c) if matches!(c.func_name.as_str(),"-_"|"_+_"|"_-_"|"_*_"|"_/_"))
        {
            return Err(invalid("Expected an integer posting amount"));
        }
        match &node.expr {
            Expr::Literal(
                LiteralValue::Int(_)
                | LiteralValue::Boolean(_)
                | LiteralValue::String(_)
                | LiteralValue::Null,
            ) => (),
            Expr::Ident(key) => {
                deps.insert(key.clone());
            }
            Expr::Select(s) if matches!(&s.operand.expr,Expr::Ident(v) if v=="doc") => {
                deps.insert(s.field.clone());
            }
            Expr::List(l) => pending.extend(&l.elements),
            Expr::Call(c)
                if c.target.is_none()
                    && matches!(
                        c.func_name.as_str(),
                        "_+_"
                            | "_-_"
                            | "_*_"
                            | "_/_"
                            | "_%_"
                            | "-_"
                            | "_==_"
                            | "_!=_"
                            | "_<_"
                            | "_<=_"
                            | "_>_"
                            | "_>=_"
                            | "_&&_"
                            | "_||_"
                            | "!_"
                            | "_?_:_"
                            | "@in"
                    ) =>
            {
                pending.extend(&c.args)
            }
            _ => return Err(invalid("Expression outside the zero-float CEL subset")),
        }
    }
    Ok((p, deps))
}

fn validate_expressions(node: &Value) -> Result<(), ProblemDetails> {
    match node {
        Value::Array(values) => {
            for v in values {
                validate_expressions(v)?;
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                match k.as_str() {
                    "visibleRules" => {
                        for rule in v.as_object().into_iter().flat_map(|o| o.values()) {
                            checked_program(
                                rule.as_str()
                                    .ok_or_else(|| invalid("Expected CEL predicate"))?,
                            )?;
                        }
                    }
                    "fields" | "headerFields" => {
                        let mut edges = Vec::new();
                        for field in v.as_array().into_iter().flatten() {
                            if let Some(key) = field["key"].as_str() {
                                for src in ["cel_expr", "defaultAxfExpr"]
                                    .into_iter()
                                    .filter_map(|s| field[s].as_str())
                                {
                                    edges.extend(
                                        checked_program(src)?
                                            .1
                                            .into_iter()
                                            .map(|d| (d, key.to_owned())),
                                    );
                                }
                            }
                        }
                        DirtyConeDag::new(edges)
                            .map_err(|_| crate::domain::ir_problem("IR_CEL_DEPENDENCY_CYCLE"))?;
                        validate_expressions(v)?;
                    }
                    _ if k == "cel_expr" || k.ends_with("Expr") => {
                        if let Some(source) = v.as_str() {
                            checked_expression(
                                source,
                                matches!(k.as_str(), "amountMinorExpr" | "nuAmountMinorExpr"),
                            )?;
                        }
                    }
                    _ => validate_expressions(v)?,
                }
            }
        }
        _ => (),
    }
    Ok(())
}
