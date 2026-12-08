//! Audit the expanded syntax tree, including macro bodies and map keys.
use super::{RuleError, functions::rounding};
use cel::common::ast::{EntryExpr, Expr, IdedExpr, LiteralValue};

pub(super) fn audit(
    node: &IdedExpr,
    depth: usize,
    comprehensions: usize,
    nodes: &mut usize,
) -> Result<(), RuleError> {
    *nodes += 1;
    if depth > 16 || *nodes > 256 || comprehensions > 2 {
        return Err(RuleError::Limit);
    }
    let mut child = |expr: &IdedExpr| audit(expr, depth + 1, comprehensions, nodes);
    match &node.expr {
        Expr::Literal(LiteralValue::Double(_)) => return Err(RuleError::Float),
        Expr::Literal(_) | Expr::Ident(_) => (),
        Expr::Unspecified | Expr::Struct(_) => return Err(RuleError::Forbidden),
        Expr::Select(s) => child(&s.operand)?,
        Expr::Call(c) => {
            if !matches!(
                c.func_name.as_str(),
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
                    | "endsWith"
                    | "money_minor"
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
                    | "submission_exists"
            ) {
                return Err(RuleError::Forbidden);
            }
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
                child(t)?;
            }
            for arg in &c.args {
                child(arg)?;
            }
        }
        Expr::List(l) => {
            for elem in &l.elements {
                child(elem)?;
            }
        }
        Expr::Map(m) => {
            for entry in &m.entries {
                let EntryExpr::MapEntry(kv) = &entry.expr else {
                    return Err(RuleError::Forbidden);
                };
                child(&kv.key)?;
                child(&kv.value)?;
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
                audit(part, depth + 1, comprehensions + 1, nodes)?;
            }
        }
    }
    Ok(())
}
