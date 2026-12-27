//! Transaction-bound persistence for the two tax stores.
mod amendments;
pub mod dispatch;
pub mod events;
mod filing_batch;
pub mod filing_bundle;
pub mod install;
mod intervals;
pub mod pack_impact;
pub mod pack_pins;
pub mod pack_recovery;
pub mod precheck;
mod regcloud;

/// A separate monotonic wall-time budget for each live predicate execution.
fn live_deadline() -> impl cel::Interrupt {
    predicate_deadline(std::time::Instant::now)
}

/// Wall-time backstop per predicate. The deterministic bound is the AST audit plus the
/// 2,048-poll guard; the clock only catches a stuck host function. It cannot be sub-tick:
/// at 100 µs one scheduler preemption or a debug build turned a valid quote into
/// `aifina.tax.cel_dos_limit_exceeded`, so the tax outcome depended on machine load.
const PREDICATE_WALL_BUDGET: std::time::Duration = std::time::Duration::from_millis(10);

fn predicate_deadline(now: impl Fn() -> std::time::Instant + Send + Sync) -> impl cel::Interrupt {
    let end = now() + PREDICATE_WALL_BUDGET;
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
    use super::{PREDICATE_WALL_BUDGET, predicate_deadline};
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
        let budget = u64::try_from(PREDICATE_WALL_BUDGET.as_micros())
            .map_err(|e| RuleError::Invalid(e.to_string()))?;
        for (elapsed, expected) in [(budget - 1, Ok(true)), (budget, Err(RuleError::Limit))] {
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
