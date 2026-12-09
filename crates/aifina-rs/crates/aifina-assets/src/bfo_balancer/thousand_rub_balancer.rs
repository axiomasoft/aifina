//! Largest-remainder presentation of exact balances in thousands of rubles.
use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};

use crate::model::AssetError;
use aifina_core::{
    CurrencyCode, Money, MoneyError, RoundingMode, canonicalize_jcs_string, div_rounded,
};
use serde::Serialize;

const UNIT: i128 = 100_000;

/// One additive leaf. Cash and closing equity retain their independently rounded values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BalanceLine<'a> {
    /// Unique reporting code on this side of the statement.
    pub code: &'a str,
    /// Exact pre-presentation ledger amount.
    pub amount: Money,
    /// Preserve the independent rounding of an additional pack-defined anchor.
    pub frozen: bool,
    /// Pack-designated recipient of a residual outside normal floor/ceiling allocation.
    pub plug: bool,
}

/// Reconciled statement and canonical record of adjustments to independently rounded lines.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BalancedStatement {
    /// Asset leaves in thousands, by reporting code.
    pub assets: BTreeMap<String, i64>,
    /// Liability and equity leaves in thousands, by reporting code.
    pub liabilities: BTreeMap<String, i64>,
    /// Common rounded grand total in thousands.
    pub total: i64,
    /// RFC 8785 array in side and line-code order. Deltas are signed thousands.
    pub plug_trace_jcs: String,
}

fn minor(amount: Money) -> Result<i128, AssetError> {
    Ok(i128::from(
        Money::zero(CurrencyCode::RUB).checked_add(amount)?.minor,
    ))
}

fn thousands(value: i128) -> Result<i64, AssetError> {
    i64::try_from(value).map_err(|_| MoneyError::Overflow.into())
}

#[derive(Serialize)]
struct Adjustment<'a> {
    side: &'static str,
    code: &'a str,
    delta_thousands: String,
    reason: &'static str,
}

fn allocate<'a>(
    side: &'static str,
    lines: &[BalanceLine<'a>],
    target: i64,
    mode: RoundingMode,
    trace: &mut Vec<Adjustment<'a>>,
) -> Result<BTreeMap<String, i64>, AssetError> {
    let mut values = BTreeMap::new();
    let mut independent = BTreeMap::new();
    let mut fractions = Vec::new();
    let mut plug = None;
    let mut missing = i128::from(target);
    for line in lines {
        let amount = i128::from(line.amount.minor);
        let frozen = line.frozen || matches!(line.code, "1250" | "1300") || amount == 0;
        if line.plug && plug.replace((line.code, !frozen)).is_some() {
            return Err(AssetError::Invalid("multiple plug lines on one side"));
        }
        let rounded = thousands(div_rounded(amount, UNIT, mode)?)?;
        let initial = if frozen {
            rounded
        } else {
            thousands(amount.div_euclid(UNIT))?
        };
        if line.code.is_empty() || values.insert(line.code.to_owned(), initial).is_some() {
            return Err(AssetError::Invalid(
                "missing or duplicate statement line code",
            ));
        }
        independent.insert(line.code, rounded);
        missing -= i128::from(initial);
        let remainder = amount.rem_euclid(UNIT);
        if !frozen && remainder != 0 {
            fractions.push((Reverse(remainder), line.code));
        }
    }
    fractions.sort_unstable();
    for (_, code) in fractions {
        if missing <= 0 {
            break;
        }
        *values
            .get_mut(code)
            .ok_or(AssetError::Invalid("missing statement line"))? += 1;
        missing -= 1;
    }
    if missing != 0 {
        let value = plug
            .filter(|(_, adjustable)| *adjustable)
            .and_then(|(code, _)| values.get_mut(code))
            .ok_or(AssetError::Invalid(
                "frozen lines require an adjustable plug",
            ))?;
        *value = thousands(i128::from(*value) + missing)?;
    }
    for (code, rounded) in independent {
        let delta = i128::from(values[code]) - i128::from(rounded);
        if delta != 0 {
            trace.push(Adjustment {
                side,
                code,
                delta_thousands: delta.to_string(),
                reason: if missing != 0 && plug == Some((code, true)) {
                    "PLUG"
                } else {
                    "LARGEST_REMAINDER"
                },
            });
        }
    }
    Ok(values)
}

/// Applies LARGEST_REMAINDER_WITH_PLUG after checking the exact balance identity.
/// Largest remainders rank first, with ascending line code breaking ties.
pub fn balance_statement(
    assets: &[BalanceLine<'_>],
    liabilities: &[BalanceLine<'_>],
    mode: RoundingMode,
) -> Result<BalancedStatement, AssetError> {
    let sum = |lines: &[BalanceLine<'_>]| {
        lines.iter().try_fold(0_i128, |acc, line| {
            Ok::<_, AssetError>(acc + minor(line.amount)?)
        })
    };
    let exact = sum(assets)?;
    if exact != sum(liabilities)? {
        return Err(AssetError::Invalid(
            "statement is unbalanced in minor units",
        ));
    }
    if mode == RoundingMode::WholeUnitHalfUp {
        return Err(AssetError::Invalid(
            "rounding mode must apply to single thousands",
        ));
    }
    let total = thousands(div_rounded(exact, UNIT, mode)?)?;
    let mut trace = Vec::new();
    let assets = allocate("assets", assets, total, mode, &mut trace)?;
    let liabilities = allocate("liabilities", liabilities, total, mode, &mut trace)?;
    let plug_trace_jcs = canonicalize_jcs_string(&trace)
        .map_err(|_| AssetError::Invalid("invalid statement adjustment trace"))?;
    Ok(BalancedStatement {
        assets,
        liabilities,
        total,
        plug_trace_jcs,
    })
}

/// Rounds equity movements to the supplied statement row and column totals (thousands).
/// Each signed cell stays at its floor or ceiling. Integral cells, including zero, stay fixed.
/// Rows and columns follow the caller's stable presentation order for remainder ties.
pub fn balance_equity(
    cells: &[Vec<Money>],
    row_totals: &[i64],
    column_totals: &[i64],
) -> Result<Vec<Vec<i64>>, AssetError> {
    let rows = row_totals.len();
    let cols = column_totals.len();
    if cells.len() != rows || cells.iter().any(|r| r.len() != cols) {
        return Err(AssetError::Invalid("equity matrix shape mismatch"));
    }
    let mut result = Vec::with_capacity(rows);
    let mut column_need: Vec<i128> = column_totals.iter().copied().map(i128::from).collect();
    let mut row_need = Vec::with_capacity(rows);
    // Directed residual graph. A selected cell reverses direction, allowing a later
    // row to reassign the unit without changing an already satisfied row's total.
    let mut edges = vec![Vec::new(); rows + cols];
    for (r, row) in cells.iter().enumerate() {
        let mut values = Vec::with_capacity(cols);
        let mut need = i128::from(row_totals[r]);
        let mut choices = Vec::new();
        for (c, &cell) in row.iter().enumerate() {
            let amount = minor(cell)?;
            let floor = amount.div_euclid(UNIT);
            values.push(thousands(floor)?);
            need -= floor;
            column_need[c] -= floor;
            let rem = amount.rem_euclid(UNIT);
            if rem != 0 {
                choices.push((Reverse(rem), rows + c));
            }
        }
        choices.sort_unstable();
        edges[r].extend(choices.into_iter().map(|(_, c)| c));
        row_need.push(need);
        result.push(values);
    }
    let infeasible = AssetError::Invalid("infeasible equity margins");
    if column_need.iter().chain(&row_need).any(|&v| v < 0)
        || row_need.iter().sum::<i128>() != column_need.iter().sum::<i128>()
    {
        return Err(infeasible);
    }
    let mut queue = VecDeque::new();
    let mut parent = vec![usize::MAX; edges.len()];
    for (r, &need) in row_need.iter().enumerate() {
        for _ in 0..need {
            queue.clear();
            queue.push_back(r);
            parent.fill(usize::MAX);
            parent[r] = r;
            let mut end = loop {
                let v = queue.pop_front().ok_or_else(|| infeasible.clone())?;
                if v >= rows && column_need[v - rows] > 0 {
                    break v;
                }
                for &w in &edges[v] {
                    if parent[w] == usize::MAX {
                        parent[w] = v;
                        queue.push_back(w);
                    }
                }
            };
            column_need[end - rows] -= 1;
            while end != r {
                let prev = parent[end];
                edges[prev].retain(|&v| v != end);
                edges[end].push(prev);
                if prev < rows {
                    result[prev][end - rows] += 1;
                } else {
                    result[end][prev - rows] -= 1;
                }
                end = prev;
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bfo_balancer::rub;

    fn line(code: &str, minor: i64) -> BalanceLine<'_> {
        BalanceLine {
            code,
            amount: rub(minor),
            frozen: false,
            plug: false,
        }
    }

    #[test]
    fn bfo_thousand_rub_balancer_core() -> Result<(), AssetError> {
        let mode = RoundingMode::HalfUp;
        let mut assets = ["e", "c", "a", "b", "d"].map(|code| line(code, 140_000));
        let liabilities = ["y", "x"].map(|code| line(code, 350_000));
        let sheet = balance_statement(&assets, &liabilities, mode)?;
        assert_eq!(sheet.total, 7);
        assert_eq!(
            sheet.assets.values().copied().collect::<Vec<_>>(),
            [2, 2, 1, 1, 1]
        );
        assert_eq!((sheet.liabilities["x"], sheet.liabilities["y"]), (4, 3));
        assets.reverse();
        assert_eq!(sheet, balance_statement(&assets, &liabilities, mode)?);
        assets[0].amount.minor -= 1;
        assert_eq!(
            balance_statement(&assets, &liabilities, mode),
            Err(AssetError::Invalid(
                "statement is unbalanced in minor units"
            ))
        );

        let negative = [line("1250", -250_000)];
        assert_eq!(balance_statement(&negative, &negative, mode)?.total, -3);
        assert_eq!(
            balance_statement(&negative, &negative, RoundingMode::HalfEven)?.total,
            -2
        );
        let mut frozen = [
            line("1250", 150_000),
            line("1300", 250_000),
            line("nil", 0),
            line("other", 400_000),
        ];
        let total = [line("total", 800_000)];
        assert!(balance_statement(&frozen, &total, mode).is_err());
        frozen[3].plug = true;
        let sheet = balance_statement(&frozen, &total, mode)?;
        assert_eq!(
            sheet.assets.values().copied().collect::<Vec<_>>(),
            [2, 3, 0, 3]
        );
        assert_eq!(
            sheet.plug_trace_jcs,
            r#"[{"code":"other","delta_thousands":"-1","reason":"PLUG","side":"assets"}]"#
        );

        // First row prefers column zero, but only that column can satisfy the second row.
        let cells = [vec![rub(65_000), rub(-45_000)], vec![rub(70_000), rub(0)]];
        assert_eq!(
            balance_equity(&cells, &[0, 1], &[1, 0])?,
            [vec![0, 0], vec![1, 0]]
        );
        assert!(balance_equity(&cells, &[0, 1], &[0, 0]).is_err());
        assert!(balance_equity(&cells, &[0, 1], &[-1, 2]).is_err());
        assert!(
            balance_statement(
                &[BalanceLine {
                    amount: Money::zero(CurrencyCode::USD),
                    ..line("a", 0)
                }],
                &[],
                mode
            )
            .is_err()
        );
        Ok(())
    }
}
