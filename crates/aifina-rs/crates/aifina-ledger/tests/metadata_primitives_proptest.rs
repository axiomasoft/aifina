//! Randomized conservation and checkpoint parity.
use aifina_core::BusinessDate;
use aifina_ledger::domain::{
    balance::{SLOT_COUNT, distribute},
    registers::{Checkpoint, balance_as_of},
};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]
    #[test]
    fn stripes_conserve_accepted_movements(trace in prop::collection::vec((0..15usize,-3000i64..3000),1..100)){
        let mut balances=[[0;SLOT_COUNT];15];
        let mut genesis=[0_i128;15];
        for (resource,delta) in trace {
            match distribute(balances[resource],delta){
                Ok(next)=>{genesis[resource]+=i128::from(delta);balances[resource]=next;}
                Err(_)=>prop_assert!(genesis[resource]+i128::from(delta)<0),
            }
            prop_assert!(balances[resource].iter().all(|q|*q>=0));
            prop_assert_eq!(balances[resource].iter().map(|q|i128::from(*q)).sum::<i128>(),genesis[resource]);
        }
    }
    #[test]
    fn checkpoint_matches_genesis(trace in prop::collection::vec((1i8..29,-5000i64..5000),1..80), cut in 0i64..80, through in 1i8..28, on in 1i8..29){
        let date=|d| BusinessDate::new(2026,1,d).map_err(|e|TestCaseError::fail(e.to_string()));
        let mut rows=Vec::new();let mut closing=0;
        for (seq,(day,amount)) in trace.into_iter().enumerate(){rows.push((date(day)?,seq as i64,amount));if seq as i64<=cut && day<=through{closing+=amount;}}
        let checkpoint=Checkpoint{through:date(through)?,watermark:cut,closing};
        prop_assert_eq!(balance_as_of(date(on)?,Some(checkpoint),rows.clone()),balance_as_of(date(on)?,None,rows));
    }
}
