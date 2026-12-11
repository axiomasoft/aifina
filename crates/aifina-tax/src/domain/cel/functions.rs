//! Host bindings read only the preloaded period data.
use crate::domain::calculator::calculate;
use aifina_core::{BusinessDate, CurrencyCode, MAX_GL_MINOR, Money, RationalRate, RoundingMode};
use cel::{Context, DeclarationError, ExecutionError, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
type Text = Arc<String>;
type Triple = (String, String, String);
/// Period aggregates keyed by the exact arguments used in the signed controls.
#[derive(Default, Debug)]
pub struct Aggregates {
    /// Totals by tax entry tag.
    pub tags: BTreeMap<String, i64>,
    /// Current section and line cells.
    pub cells: BTreeMap<(String, String), i64>,
    /// Previous period section and line cells.
    pub previous: BTreeMap<(String, String), i64>,
    /// Collection, field and filter totals.
    pub rows: BTreeMap<Triple, i64>,
    /// Collection, field and group totals.
    pub groups: BTreeMap<Triple, i64>,
    /// Peer form, section, line and shift totals.
    pub peers: BTreeMap<(Triple, i64), i64>,
    /// Attributes by catalog, key and attribute name.
    pub catalog: BTreeMap<Triple, String>,
    /// Submitted form, period and state tuples.
    pub submissions: BTreeSet<Triple>,
}

pub(super) fn rounding(mode: &str) -> Option<RoundingMode> {
    use RoundingMode::*;
    Some(match mode {
        "HALF_UP" => HalfUp,
        "HALF_EVEN" => HalfEven,
        "FLOOR" => Floor,
        "CEIL" => Ceil,
        "WHOLE_UNIT_HALF_UP" => WholeUnitHalfUp,
        _ => return None,
    })
}

pub(super) fn bound(n: i64) -> Result<i64, ExecutionError> {
    if (-MAX_GL_MINOR..=MAX_GL_MINOR).contains(&n) {
        Ok(n)
    } else {
        Err(ExecutionError::function_error(
            "minor",
            "outside monetary range",
        ))
    }
}

fn triple(a: &str, b: &str, c: &str) -> Triple {
    (a.into(), b.into(), c.into())
}

fn eval_money_mul_ratio(
    fn_name: &'static str,
    amount_minor: i64,
    num: i64,
    den: i64,
    mode_str: &str,
    exp: u8,
) -> Result<i64, ExecutionError> {
    let mode = rounding(mode_str)
        .ok_or_else(|| ExecutionError::function_error(fn_name, "rounding mode"))?;
    let currency =
        CurrencyCode::parse("XXX").map_err(|e| ExecutionError::function_error(fn_name, e))?;
    calculate(
        Money {
            minor: amount_minor,
            currency,
        },
        RationalRate::new(num, den).map_err(|e| ExecutionError::function_error(fn_name, e))?,
        mode,
        exp,
    )
    .map(|v| v.minor)
    .map_err(|e| ExecutionError::function_error(fn_name, e))
}

/// Registers strictly pure posting-rule functions (`money_mul_ratio`, `money_minor`,
/// `max_minor`, `date_between`) without period-aggregate access.
pub(super) fn register_posting(ctx: &mut Context<'_, '_>, exp: u8) -> Result<(), DeclarationError> {
    ctx.add_function("money_minor", |s: Text| {
        let n = s
            .parse::<i64>()
            .ok()
            .filter(|n| n.to_string() == *s)
            .ok_or_else(|| {
                ExecutionError::function_error("money_minor", "canonical integer required")
            })?;
        bound(n)
    })?;
    ctx.add_function("max_minor", |a: i64, b: i64| {
        Ok::<_, ExecutionError>(bound(a)?.max(bound(b)?))
    })?;
    ctx.add_function("money_mul_ratio", move |a: i64, n: i64, d: i64, m: Text| {
        eval_money_mul_ratio("money_mul_ratio", a, n, d, &m, exp)
    })?;
    ctx.add_function("date_between", |day: Text, from: Text, to: Text| {
        let parse = |s: &str| {
            BusinessDate::parse(s).map_err(|e| ExecutionError::function_error("date_between", e))
        };
        let (d, l, r) = (parse(&day)?, parse(&from)?, parse(&to)?);
        if l > r {
            return Err(ExecutionError::function_error(
                "date_between",
                "inverted interval",
            ));
        }
        Ok((l..=r).contains(&d))
    })
}

pub(super) fn register(
    ctx: &mut Context<'_, '_>,
    data: Arc<Aggregates>,
    exp: u8,
) -> Result<(), DeclarationError> {
    register_posting(ctx, exp)?;
    ctx.add_function("mul_rational", move |a: i64, n: i64, d: i64, m: Text| {
        eval_money_mul_ratio("mul_rational", a, n, d, &m, exp)
    })?;
    ctx.add_function("threshold_ratio_bps", |n: i64, d: i64| {
        if d <= 0 {
            return Err(ExecutionError::function_error(
                "threshold_ratio_bps",
                "denominator",
            ));
        }
        let mut scaled = i128::from(n.max(0)) * 10000;
        if n > d {
            scaled += i128::from(d) - 1;
        }
        i64::try_from(scaled / i128::from(d))
            .map_err(|e| ExecutionError::function_error("threshold_ratio_bps", e))
    })?;
    let a = data.clone();
    ctx.add_function("tag_sum", move |tag: Text| {
        a.tags.get(tag.as_str()).copied().unwrap_or(0)
    })?;
    for (name, group) in [("sum_rows", false), ("group_sum", true)] {
        let a = data.clone();
        ctx.add_function(name, move |x: Text, y: Text, z: Text| {
            let map = if group { &a.groups } else { &a.rows };
            map.get(&triple(&x, &y, &z)).copied().unwrap_or(0)
        })?;
    }
    let a = data.clone();
    ctx.add_function("read_cell", move |s: Text, l: Text, scale: i64| {
        let n = a
            .cells
            .get(&(s.to_string(), l.to_string()))
            .copied()
            .unwrap_or(0);
        n.checked_mul(scale)
            .filter(|_| scale > 0)
            .ok_or_else(|| ExecutionError::function_error("read_cell", "invalid scale or overflow"))
    })?;
    let a = data.clone();
    ctx.add_function("read_prev_period_cell", move |s: Text, l: Text| {
        a.previous
            .get(&(s.to_string(), l.to_string()))
            .copied()
            .unwrap_or(0)
    })?;
    let a = data.clone();
    ctx.add_function(
        "read_peer_cell",
        move |f: Text, s: Text, l: Text, shift: i64| {
            if !(-12..=0).contains(&shift) {
                return Err(ExecutionError::function_error(
                    "read_peer_cell",
                    "invalid shift",
                ));
            }
            Ok(a.peers
                .get(&(triple(&f, &s, &l), shift))
                .copied()
                .unwrap_or(0))
        },
    )?;
    let a = data.clone();
    ctx.add_function("lookup_catalog_attr", move |c: Text, k: Text, n: Text| {
        a.catalog
            .get(&triple(&c, &k, &n))
            .cloned()
            .ok_or_else(|| {
                ExecutionError::function_error("lookup_catalog_attr", "missing attribute")
            })
            .map(Arc::new)
    })?;
    ctx.add_function(
        "submission_exists",
        move |f: Text, p: Text, states: Arc<Vec<Value>>| {
            let mut found = false;
            for state in states.iter() {
                let Value::String(s) = state else {
                    return Err(ExecutionError::function_error(
                        "submission_exists",
                        "expected state string",
                    ));
                };
                found |= data.submissions.contains(&triple(&f, &p, s));
            }
            Ok(found)
        },
    )
}
