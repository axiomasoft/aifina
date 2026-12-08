//! Checked CEL grammar, runtime limits, lazy fact inspection, and pre-aggregated replay.
use aifina_tax::domain::cel::{Aggregates, Predicate, RuleError};
use cel::Value;
use proptest::prelude::*;
use std::{collections::BTreeMap, sync::Arc};

#[test]
fn syntax_and_nested_fact_limits() -> Result<(), String> {
    for source in [
        "dyn(1)",
        "1 / 1",
        "1 % 1",
        "'x'.matches('x')",
        "timestamp('now')",
        "duration('1s')",
        "mul_rational(1,1,1,mode)",
    ] {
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
    let facts = BTreeMap::from([("items".into(), Value::List(Arc::new(vec![number])))]);
    let pred = Predicate::compile("items.size() > 0").map_err(|e| e.to_string())?;
    assert_eq!(
        pred.evaluate(&facts, Arc::default(), 2, &|| false),
        Err(RuleError::Float)
    );
    assert_eq!(
        pred.evaluate(&facts, Arc::default(), 2, &|| true),
        Err(RuleError::Limit)
    );
    assert!(Predicate::compile(&format!("{:<4096}", "true")).is_ok());
    assert!(matches!(
        Predicate::compile(&format!("{:<4097}", "true")),
        Err(RuleError::Limit)
    ));
    let nested = |n: usize| format!("{}matched{}", "!(".repeat(n), ")".repeat(n));
    assert!(Predicate::compile(&nested(15)).is_ok());
    assert!(matches!(
        Predicate::compile(&nested(16)),
        Err(RuleError::Limit)
    ));
    let list = |n| format!("[{}]", vec!["1"; n].join(","));
    assert!(Predicate::compile(&list(255)).is_ok());
    assert!(matches!(
        Predicate::compile(&list(256)),
        Err(RuleError::Limit)
    ));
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
            prop_assert_eq!(compiled.evaluate(&facts,Arc::new(data),2,&||false),Ok((depth-base_depth)%2==0));
        }
    }
}
