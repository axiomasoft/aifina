//! Transaction-bound persistence for the two tax stores.
mod amendments;
pub mod dispatch;
pub mod events;
mod filing_batch;
pub mod install;
mod intervals;
pub mod pack_pins;
pub mod precheck;
mod regcloud;

/// A separate monotonic wall-time budget for each live predicate execution.
fn live_deadline() -> impl cel::Interrupt {
    predicate_deadline(std::time::Instant::now)
}

fn predicate_deadline(now: impl Fn() -> std::time::Instant + Send + Sync) -> impl cel::Interrupt {
    let end = now() + std::time::Duration::from_micros(100);
    move || now() >= end
}
mod procedure;
pub mod provision;
pub mod records;
pub mod returns;
pub mod sql_repo;
pub mod storage;
pub mod thresholds;
pub mod vat_dispatch;

#[cfg(test)]
mod tests {
    use super::predicate_deadline;
    use crate::domain::cel::{Predicate, RuleError};
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicUsize, Ordering},
        time::{Duration, Instant},
    };

    #[test]
    fn watchdog_checks_the_finish_of_straight_line_code_and_interrupts_iterations()
    -> Result<(), RuleError> {
        let literal = Predicate::compile("true")?;
        let facts = BTreeMap::new();
        let epoch = Instant::now();
        for (elapsed, expected) in [(99, Ok(true)), (100, Err(RuleError::Limit))] {
            let calls = AtomicUsize::new(0);
            let result = literal.evaluate(&facts, Default::default(), 2, || {
                predicate_deadline(|| match calls.fetch_add(1, Ordering::Relaxed) {
                    0 | 1 => epoch, // Arm and check before executing.
                    _ => epoch + Duration::from_micros(elapsed),
                })
            });
            assert_eq!(result, expected);
        }
        let polls = AtomicUsize::new(0);
        let repeated = Predicate::compile("[1, 2, 3].all(x, x > 0)")?;
        let result = repeated.evaluate(&facts, Default::default(), 2, || {
            || polls.fetch_add(1, Ordering::Relaxed) == 1
        });
        assert_eq!(result, Err(RuleError::Limit));
        Ok(())
    }
}
