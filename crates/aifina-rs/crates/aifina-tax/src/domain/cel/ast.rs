//! Audit the expanded syntax tree, including macro bodies and map keys.
use super::{RuleError, functions::rounding};
use cel::common::ast::{EntryExpr, Expr, IdedExpr, LiteralValue};

pub(super) fn audit(root: &IdedExpr) -> Result<bool, RuleError> {
    let mut budget = Budget::default();
    visit(root, 1, 0, &mut budget)?;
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
    budget: &mut Budget,
) -> Result<(), RuleError> {
    budget.nodes += 1;
    if depth > 16 || budget.nodes > 256 || comprehensions > 2 {
        return Err(RuleError::Limit);
    }
    let child =
        |expr: &IdedExpr, budget: &mut Budget| visit(expr, depth + 1, comprehensions, budget);
    match &node.expr {
        Expr::Literal(LiteralValue::Double(_)) => return Err(RuleError::Float),
        Expr::Literal(_) | Expr::Ident(_) => (),
        Expr::Unspecified | Expr::Struct(_) => return Err(RuleError::Forbidden),
        Expr::Select(s) => child(&s.operand, budget)?,
        Expr::Call(c) => {
            budget.uses_host_functions |= match c.func_name.as_str() {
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
                | "endsWith" => false,
                "money_minor"
                | "mul_rational"
                | "max_minor"
                | "date_between"
                | "tag_sum"
                | "threshold_ratio_bps"
                | "read_cell"
                | "sum_rows"
                | "group_sum"
                | "read_prev_period_cell"
                | "read_peer_cell"
                | "lookup_catalog_attr"
                | "submission_exists" => true,
                _ => return Err(RuleError::Forbidden),
            };
            if c.func_name == "mul_rational" {
                let [_, _, _, mode] = c.args.as_slice() else {
                    return Err(RuleError::Forbidden);
                };
                let Expr::Literal(LiteralValue::String(s)) = &mode.expr else {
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
            for part in [
                &c.iter_range,
                &c.accu_init,
                &c.loop_cond,
                &c.loop_step,
                &c.result,
            ] {
                visit(part, depth + 1, comprehensions + 1, budget)?;
            }
        }
    }
    Ok(())
}
