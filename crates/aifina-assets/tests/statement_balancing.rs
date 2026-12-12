//! Signed statement and equity properties through the public presentation API.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_assets::{
    bfo_balancer::{BalanceLine, balance_equity, balance_statement},
    model::AssetError,
};
use aifina_core::{
    CurrencyCode, MAX_SAFE_MONEY_MINOR, Money, MoneyError,
    RoundingMode::{self, *},
    canonicalize_jcs_string,
};
use serde_json::json;

#[path = "statement_balancing/equity.rs"]
mod equity;
#[path = "statement_balancing/examples.rs"]
mod examples;

const UNIT: i64 = 100_000;
const MODES: [RoundingMode; 4] = [HalfUp, HalfEven, Floor, Ceil];
const SEED: i64 = 91_703;
const CASES: usize = 2_000;

type Line = BalanceLine<'static>;

fn money(minor: i64) -> Money {
    Money {
        minor,
        currency: CurrencyCode::RUB,
    }
}

fn line(code: &'static str, minor: i64) -> Line {
    Line {
        code,
        amount: money(minor),
        frozen: false,
        plug: false,
    }
}

// Park-Miller sequence. Each case can be replayed without generating its predecessors.
fn samples(index: usize) -> impl FnMut() -> i64 {
    let mut state = SEED + index as i64;
    move || {
        state = state * 48_271 % 2_147_483_647;
        state
    }
}

fn pair(index: usize) -> (Vec<Line>, Vec<Line>) {
    let mut next = samples(index);
    let mut side = |anchor, plug| {
        let mut lines = vec![
            line(anchor, next() % 600_001 - 300_000),
            line("fixed", next() % 400_001 - 200_000),
            line("zero", 0),
            line(plug, if next() % 2 == 0 { next() } else { -next() }),
        ];
        lines[1].frozen = true;
        lines[3].plug = true;
        for code in ["a", "b", "c", "d"].into_iter().take((next() % 5) as usize) {
            lines.push(line(code, next() - 1_000_000_000));
        }
        lines
    };
    let (assets, mut debts) = match index {
        0 => (
            ["e", "d", "c", "b", "a"].map(|c| line(c, 140_000)).to_vec(),
            vec![line("y", 350_000)],
        ),
        1 => (vec![line("1250", 0), line("z", 0)], vec![line("1300", 0)]),
        2 => {
            let mut fixed = line("fixed", -150_000);
            fixed.frozen = true;
            fixed.plug = true;
            (
                vec![fixed, line("1250", -200_000)],
                vec![line("1300", -350_000)],
            )
        }
        3 | 4 => {
            let edge = if index == 3 {
                MAX_SAFE_MONEY_MINOR
            } else {
                -MAX_SAFE_MONEY_MINOR
            };
            (
                vec![line("a", edge), line("b", edge)],
                vec![line("a", edge)],
            )
        }
        _ => (side("1250", "p"), side("1300", "q")),
    };
    let residual = assets
        .iter()
        .map(|l| i128::from(l.amount.minor))
        .chain(debts.iter().map(|l| -i128::from(l.amount.minor)))
        .try_fold(0_i128, i128::checked_add)
        .and_then(|v| i64::try_from(v).ok());
    assert!(residual.is_some(), "seed={SEED} case={index}");
    let mut last = line("x", residual.unwrap_or_default());
    if index == 2 {
        last.plug = true;
    }
    debts.push(last);
    (assets, debts)
}

// Signed truncation oracle, independent of the production division routine.
fn rounded(value: i64, mode: RoundingMode) -> i64 {
    let whole = value / UNIT;
    let tail = value % UNIT;
    let step = match mode {
        Floor => tail < 0,
        Ceil => tail > 0,
        HalfUp => tail.abs() >= 50_000,
        HalfEven => tail.abs() > 50_000 || (tail.abs() == 50_000 && whole % 2 != 0),
        WholeUnitHalfUp => unreachable!(),
    };
    whole + i64::from(step) * tail.signum()
}

fn fixed(line: &Line) -> bool {
    line.frozen || line.amount.minor == 0 || matches!(line.code, "1250" | "1300")
}

// Rank each free cell against its peers without sorting or consuming a residual.
fn expected(lines: &[Line], target: i64, mode: RoundingMode) -> BTreeMap<&'static str, i64> {
    let mut values = BTreeMap::new();
    let mut ranks = Vec::new();
    for l in lines {
        let v = l.amount.minor;
        let base = if fixed(l) {
            rounded(v, mode)
        } else {
            let low = rounded(v, Floor);
            if low * UNIT != v {
                ranks.push((low * UNIT - v, l.code));
            }
            low
        };
        values.insert(l.code, base);
    }
    let slots = target - values.values().sum::<i64>();
    for key in &ranks {
        let rank = ranks.iter().filter(|other| *other < key).count() as i64;
        if rank < slots {
            *values.entry(key.1).or_default() += 1;
        }
    }
    if let Some(p) = lines.iter().find(|l| l.plug && !fixed(l)) {
        let rest = target - values.values().sum::<i64>();
        *values.entry(p.code).or_default() += rest;
    }
    values
}

#[test]
fn signed_pairs_reconcile_by_code_and_explain_every_change() -> Result<(), String> {
    for index in 0..CASES {
        let (mut assets, mut debts) = pair(index);
        let exact = assets.iter().map(|l| l.amount.minor).sum::<i64>();
        for mode in MODES {
            let context = format!("seed={SEED} case={index} mode={mode:?}");
            let total = rounded(exact, mode);
            let left = expected(&assets, total, mode);
            let right = expected(&debts, total, mode);
            let mut trace = Vec::new();
            for (side, lines, want) in [("assets", &assets, &left), ("liabilities", &debts, &right)]
            {
                for (&code, &value) in want {
                    let Some(l) = lines.iter().find(|l| l.code == code) else {
                        unreachable!()
                    };
                    let v = l.amount.minor;
                    let delta = value - rounded(v, mode);
                    if delta != 0 {
                        assert!(!fixed(l), "{context} {code}");
                        let outside = !(rounded(v, Floor)..=rounded(v, Ceil)).contains(&value);
                        assert!(!outside || l.plug, "{context} {code}");
                        let reason = if outside { "PLUG" } else { "LARGEST_REMAINDER" };
                        trace.push(json!({"side":side,"code":code,"delta_thousands":delta.to_string(),"reason":reason}));
                    }
                }
            }
            let trace = canonicalize_jcs_string(&trace).map_err(|e| format!("{context} {e:?}"))?;
            for order in 0..3 {
                let sheet = balance_statement(&assets, &debts, mode)
                    .map_err(|e| format!("{context} order={order} {e:?}"))?;
                assert_eq!(sheet.total, total, "{context}");
                for (got, want) in [(&sheet.assets, &left), (&sheet.liabilities, &right)] {
                    assert_eq!(got.values().sum::<i64>(), total, "{context}");
                    assert_eq!(got.len(), want.len(), "{context}");
                    for (&code, value) in want {
                        assert_eq!(got.get(code), Some(value), "{context} {code}");
                    }
                }
                assert_eq!(trace, sheet.plug_trace_jcs, "{context}");
                if order == 0 {
                    assets.reverse();
                    debts.reverse();
                } else {
                    assets.rotate_left(1);
                    debts.rotate_right(1);
                }
            }
        }
    }
    Ok(())
}

fn currency_error() -> AssetError {
    AssetError::Money(MoneyError::CurrencyMismatch {
        left: CurrencyCode::RUB,
        right: CurrencyCode::USD,
    })
}
