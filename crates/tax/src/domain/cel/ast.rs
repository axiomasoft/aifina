//! Audit the expanded syntax tree, including macro bodies and map keys.
use super::{RuleError, functions::rounding};
use cel::common::ast::{EntryExpr, Expr, IdedExpr, LiteralValue};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuditMode {
    /// General tax predicate & KS control mode (bounded comprehensions <= 2).
    ControlPredicate,
    /// Strictly Turing-incomplete posting-rule mode (0 comprehensions, `money_mul_ratio` only).
    PostingRuleAcyclic,
}

pub(super) fn audit(root: &IdedExpr) -> Result<bool, RuleError> {
    let mut budget = Budget::default();
    visit(root, 1, 0, AuditMode::ControlPredicate, &mut budget)?;
    Ok(budget.uses_host_functions)
}

pub(super) fn audit_posting_expr(root: &IdedExpr) -> Result<bool, RuleError> {
    let mut budget = Budget::default();
    visit(root, 1, 0, AuditMode::PostingRuleAcyclic, &mut budget)?;
    Ok(budget.uses_host_functions)
}

#[derive(Default)]
struct Budget {
    nodes: usize,
    uses_host_functions: bool,
}

fn visit(
    node: &IdedExpr,
    depth: usize,
    comprehensions: usize,
    mode: AuditMode,
    budget: &mut Budget,
) -> Result<(), RuleError> {
    budget.nodes += 1;
    let max_comprehensions = match mode {
        AuditMode::ControlPredicate => 2,
        AuditMode::PostingRuleAcyclic => 0,
    };
    if depth > 16 || budget.nodes > 256 || comprehensions > max_comprehensions {
        return Err(RuleError::Limit);
    }
    let child =
        |expr: &IdedExpr, budget: &mut Budget| visit(expr, depth + 1, comprehensions, mode, budget);
    match &node.expr {
        Expr::Literal(LiteralValue::Double(_)) => return Err(RuleError::Float),
        Expr::Literal(_) | Expr::Ident(_) => (),
        Expr::Unspecified | Expr::Struct(_) => return Err(RuleError::Forbidden),
        Expr::Select(s) => child(&s.operand, budget)?,
        Expr::Call(c) => {
            let uses_host = classify_call(c.func_name.as_str(), mode)?;
            budget.uses_host_functions |= uses_host;
            if matches!(c.func_name.as_str(), "mul_rational" | "money_mul_ratio") {
                let [_, _, _, rounding_arg] = c.args.as_slice() else {
                    return Err(RuleError::Forbidden);
                };
                let Expr::Literal(LiteralValue::String(s)) = &rounding_arg.expr else {
                    return Err(RuleError::Forbidden);
                };
                rounding(s.inner()).ok_or(RuleError::Forbidden)?;
                if c.target.is_some() {
                    return Err(RuleError::Forbidden);
                }
            }
            if let Some(t) = &c.target {
                child(t, budget)?;
            }
            for arg in &c.args {
                child(arg, budget)?;
            }
        }
        Expr::List(l) => {
            for elem in &l.elements {
                child(elem, budget)?;
            }
        }
        Expr::Map(m) => {
            for entry in &m.entries {
                let EntryExpr::MapEntry(kv) = &entry.expr else {
                    return Err(RuleError::Forbidden);
                };
                child(&kv.key, budget)?;
                child(&kv.value, budget)?;
            }
        }
        Expr::Comprehension(c) => {
            if mode == AuditMode::PostingRuleAcyclic {
                return Err(RuleError::Forbidden);
            }
            for part in [
                &c.iter_range,
                &c.accu_init,
                &c.loop_cond,
                &c.loop_step,
                &c.result,
            ] {
                visit(part, depth + 1, comprehensions + 1, mode, budget)?;
            }
        }
    }
    Ok(())
}

fn classify_call(func_name: &str, mode: AuditMode) -> Result<bool, RuleError> {
    match func_name {
        "_?_:_"
        | "_&&_"
        | "_||_"
        | "!_"
        | "-_"
        | "_+_"
        | "_-_"
        | "_*_"
        | "_==_"
        | "_!=_"
        | "_>_"
        | "_>=_"
        | "_<_"
        | "_<=_"
        | "@in"
        | "_[_]"
        | "@not_strictly_false"
        | "size"
        | "contains"
        | "startsWith"
        | "endsWith" => Ok(false),
        "money_mul_ratio" | "money_minor" | "max_minor" | "date_between" => Ok(true),
        "mul_rational"
        | "tag_sum"
        | "threshold_ratio_bps"
        | "read_cell"
        | "sum_rows"
        | "group_sum"
        | "read_prev_period_cell"
        | "read_peer_cell"
        | "lookup_catalog_attr"
        | "submission_exists"
            if mode == AuditMode::ControlPredicate =>
        {
            Ok(true)
        }
        _ => Err(RuleError::Forbidden),
    }
}
