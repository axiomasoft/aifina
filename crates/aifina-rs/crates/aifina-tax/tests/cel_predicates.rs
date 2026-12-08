//! Checked CEL grammar, runtime limits, lazy fact inspection, and pre-aggregated replay.
use aifina_tax::domain::cel::{Aggregates, PollGuard, Predicate, RuleError};
use cel::{Interrupt, Value};
use proptest::prelude::*;
use std::{collections::BTreeMap, sync::Arc};

#[test]
fn syntax_and_nested_fact_limits() -> Result<(), String> {
    for source in "dyn(1)|double(1)|1 / 1|1 % 1|'x'.matches('x')|timestamp('now')|duration('1s')|mul_rational(1,1,1,mode)".split('|') {
        assert!(Predicate::compile(source).is_err(), "{source}");
    }
    assert!(matches!(
        Predicate::compile("x > 0.1"),
        Err(RuleError::Float)
    ));
    let program = cel::Program::compile("0.1").map_err(|e| e.to_string())?;
    let number = program
        .execute(&cel::Context::default())
        .map_err(|e| e.to_string())?;
    let nested_map = Value::Map(cel::objects::Map {
        map: Arc::new(std::collections::HashMap::from([(
            cel::objects::Key::String(Arc::new("k".into())),
            number.clone(),
        )])),
    });
    for (expr, key, val) in [
        (
            "items.size() > 0",
            "items",
            Value::List(Arc::new(vec![number.clone()])),
        ),
        ("obj.size() > 0", "obj", nested_map.clone()),
        (
            "items.size() > 0",
            "items",
            Value::List(Arc::new(vec![nested_map])),
        ),
        ("raw == 0", "raw", number),
    ] {
        let facts = BTreeMap::from([(key.into(), val)]);
        assert_eq!(
            Predicate::compile(expr)
                .map_err(|e| e.to_string())?
                .evaluate(&facts, Arc::default(), 2, || || false),
            Err(RuleError::Float),
            "{expr}"
        );
    }
    assert_eq!(
        Predicate::compile("true")
            .map_err(|e| e.to_string())?
            .evaluate(&BTreeMap::new(), Arc::default(), 2, || || true),
        Err(RuleError::Limit)
    );
    let nested = |n: usize| format!("{}matched{}", "!(".repeat(n), ")".repeat(n));
    let list = |n| format!("[{}]", vec!["1"; n].join(","));
    for ok in [format!("{:<4096}", "true"), nested(15), list(255)] {
        assert!(Predicate::compile(&ok).is_ok());
    }
    for bad in [
        format!("{:<4097}", "true"),
        nested(16),
        list(256),
        "[[[1]]].all(a, a.all(b, b.all(c, c > 0)))".into(),
    ] {
        assert!(matches!(Predicate::compile(&bad), Err(RuleError::Limit)));
    }
    assert_eq!(
        Predicate::compile("[[1, 2], [3, 4]].all(r, r.all(x, x > 0))")
            .map_err(|e| e.to_string())?
            .evaluate(&BTreeMap::new(), Arc::default(), 2, || || false),
        Ok(true)
    );
    let iter_pred = Predicate::compile("xs.all(x, x > 0)").map_err(|e| e.to_string())?;
    let mk_xs = |n| BTreeMap::from([("xs".into(), Value::List(Arc::new(vec![Value::Int(1); n])))]);
    assert_eq!(
        iter_pred.evaluate(&mk_xs(1024), Arc::default(), 2, || || false),
        Ok(true)
    );
    assert_eq!(
        iter_pred.evaluate(&mk_xs(1025), Arc::default(), 2, || || false),
        Err(RuleError::Limit)
    );
    let poll = PollGuard::new(&|| false);
    for _ in 0..2048 {
        assert!(!poll.is_interrupted());
    }
    assert!(poll.is_interrupted());
    Ok(())
}

#[test]
fn integer_functions_and_control_bindings() -> Result<(), String> {
    let agg = Arc::new(Aggregates {
        tags: BTreeMap::from([("net".into(), 101)]),
        cells: BTreeMap::from([(("main".into(), "010".into()), 250)]),
        previous: BTreeMap::from([(("main".into(), "010".into()), 200)]),
        rows: BTreeMap::from([(("entries".into(), "tax".into(), "all".into()), 500)]),
        groups: BTreeMap::from([(("entries".into(), "tax".into(), "std".into()), 300)]),
        peers: BTreeMap::from([((("peer".into(), "s1".into(), "l1".into()), -1), 150)]),
        catalog: BTreeMap::from([(("rates".into(), "std".into(), "tier".into()), "A".into())]),
        submissions: std::collections::BTreeSet::from([(
            "general".into(),
            "2026-02".into(),
            "FILED_LOCKED".into(),
        )]),
    });
    for expr in [
        "money_minor('1250050') == 1250050 && max_minor(10, 25) == 25",
        "mul_rational(1005, 1, 10, 'HALF_UP') == 101 && mul_rational(100, 499, 1000, 'WHOLE_UNIT_HALF_UP') == 0",
        "date_between('2026-03-15', '2026-03-01', '2026-03-31')",
        "threshold_ratio_bps(999999, 1000000) <= 9999 && threshold_ratio_bps(1000000, 1000000) == 10000 && threshold_ratio_bps(1000001, 1000000) >= 10001",
        "tag_sum('net') == 101 && read_cell('main', '010', 2) == 500 && read_prev_period_cell('main', '010') == 200",
        "sum_rows('entries', 'tax', 'all') == 500 && group_sum('entries', 'tax', 'std') == 300 && read_peer_cell('peer', 's1', 'l1', -1) == 150",
        "lookup_catalog_attr('rates', 'std', 'tier') == 'A' && submission_exists('general', '2026-02', ['FILED_LOCKED'])",
    ] {
        let pred = Predicate::compile(expr).map_err(|e| e.to_string())?;
        assert_eq!(
            pred.evaluate(&BTreeMap::new(), Arc::clone(&agg), 2, || || false),
            Ok(true),
            "{expr}"
        );
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]
    #[test]
    fn aggregate_permutation_and_replay(seed in 1i64..10000, width in 1i64..=5000,depth in 1usize..=16){
        let rows=(0..width).map(|i|(i*seed)%97).collect::<Vec<_>>();
        let expected=rows.iter().sum::<i64>();
        let (mut expr,base_depth)=match depth {
            1 => ("matched".to_owned(),1),
            2 => (format!("observed == {expected}"),2),
            _ => (format!("sum_rows('rows','amount','all') == {expected}"),3),
        };
        for _ in base_depth..depth{expr=format!("!({expr})");}
        let compiled=Predicate::compile(&expr).map_err(|e|TestCaseError::fail(e.to_string()))?;
        for sum in [rows.iter().sum::<i64>(),rows.iter().rev().sum()]{
            let mut data=Aggregates::default();
            data.rows.insert(("rows".into(),"amount".into(),"all".into()),sum);
            let facts=BTreeMap::from([("observed".into(), Value::Int(sum)), ("matched".into(),Value::Bool(sum==expected))]);
            let started = std::time::Instant::now();
            prop_assert_eq!(compiled.evaluate(&facts,Arc::new(data),2,|| ||false),Ok((depth-base_depth)%2==0));
            prop_assert!(started.elapsed() < std::time::Duration::from_millis(20));
        }
    }
}
