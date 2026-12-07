//! Randomized conservation, checkpoint parity and bitemporal reproduce-at properties.
use aifina_core::{
    BusinessDate,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_ledger::domain::{
    balance::{SLOT_COUNT, distribute},
    registers::{Checkpoint, balance_as_of},
};
use proptest::prelude::*;

type SliceCheckpoint = (i64, Vec<(BusinessDate, Option<i32>)>);

#[derive(Clone, Debug)]
struct VersionRow {
    id: usize,
    valid: ValidInterval,
    recorded_at: i64,
    superseded_at: Option<i64>,
    value: i32,
}

fn overlaps(a: ValidInterval, b: ValidInterval) -> bool {
    let a_before_b = a.valid_to.is_some_and(|a_end| a_end <= b.valid_from);
    let b_before_a = b.valid_to.is_some_and(|b_end| b_end <= a.valid_from);
    !a_before_b && !b_before_a
}

fn query_as_of(rows: &[VersionRow], slice: TemporalSlice) -> Result<Option<i32>, String> {
    let matches: Vec<i32> = rows
        .iter()
        .filter(|r| r.valid.visible(slice, r.recorded_at, r.superseded_at))
        .map(|r| r.value)
        .collect();
    if matches.len() > 1 {
        return Err(format!(
            "expected at most 1 visible version for {slice:?}, found {matches:?}"
        ));
    }
    Ok(matches.into_iter().next())
}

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
    #[test]
    fn bitemporal_supersede_trace_reproduces_historical_slices(
        ops in prop::collection::vec((1i8..28, prop::option::of(2i8..29), any::<bool>(), -10_000i32..10_000), 1..40),
        probe_days in prop::collection::vec(1i8..29, 1..10),
    ) {
        let date = |d| BusinessDate::new(2026, 3, d).map_err(|e| TestCaseError::fail(e.to_string()));
        let mut rows: Vec<VersionRow> = Vec::new();
        let mut checkpoints: Vec<SliceCheckpoint> = Vec::new();
        let mut now: i64 = 10;

        for (step, (from_day, to_day_opt, supersede_conflict, val)) in ops.into_iter().enumerate() {
            let valid_from = date(from_day)?;
            let valid_to = match to_day_opt {
                Some(end) if end > from_day => Some(date(end)?),
                Some(_) => Some(date(from_day + 1)?),
                None => None,
            };
            let interval = ValidInterval { valid_from, valid_to };
            prop_assert!(interval.is_valid());

            let active_conflicts: Vec<usize> = rows
                .iter()
                .filter(|r| r.superseded_at.is_none() && overlaps(r.valid, interval))
                .map(|r| r.id)
                .collect();

            if active_conflicts.is_empty() {
                rows.push(VersionRow {
                    id: step,
                    valid: interval,
                    recorded_at: now,
                    superseded_at: None,
                    value: val,
                });
            } else if supersede_conflict && active_conflicts.len() == 1 {
                let target_id = active_conflicts[0];
                if let Some(prev) = rows.iter_mut().find(|r| r.id == target_id && r.superseded_at.is_none()) {
                    prev.superseded_at = Some(now);
                }
                rows.push(VersionRow {
                    id: step,
                    valid: interval,
                    recorded_at: now,
                    superseded_at: None,
                    value: val,
                });
            }

            let mut snap = Vec::with_capacity(probe_days.len());
            for &day in &probe_days {
                let d = date(day)?;
                let observed = query_as_of(&rows, TemporalSlice { valid_on: d, known_at_ms: now })
                    .map_err(TestCaseError::fail)?;
                snap.push((d, observed));
            }
            checkpoints.push((now, snap));
            now += 10;
        }

        // Every historical (valid_on, known_at_ms) slice must reproduce identically after all later mutations.
        for (known_at_ms, snap) in checkpoints {
            for (valid_on, expected) in snap {
                let actual = query_as_of(&rows, TemporalSlice { valid_on, known_at_ms })
                    .map_err(TestCaseError::fail)?;
                prop_assert_eq!(actual, expected);
            }
        }
    }
}
