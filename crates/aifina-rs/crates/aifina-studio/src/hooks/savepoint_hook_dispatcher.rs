//! Transaction-independent orchestration. The caller owns the outer posting transaction.
use super::lifecycle_runner::{Hook, HookFailure, PostingDelta, PostingLine, ordered_hooks};
use aifina_core::{ExtensionId, ProblemDetails};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// State of one extension's circuit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CircuitState {
    /// Normal traffic.
    #[default]
    Closed,
    /// Suppress calls during cooldown.
    Open,
    /// Admit one trial after cooldown.
    HalfOpen,
}

/// Five-minute rolling observation window, with a two-minute cooldown.
#[derive(Default)]
pub struct CircuitBreaker {
    samples: VecDeque<(Instant, bool)>,
    failures: usize,
    opened: Option<Instant>,
}

impl CircuitBreaker {
    /// Inspect at a caller-supplied monotonic instant.
    pub fn state(&self, now: Instant) -> CircuitState {
        match self.opened {
            None => CircuitState::Closed,
            Some(t) if now.duration_since(t) >= Duration::from_secs(120) => CircuitState::HalfOpen,
            Some(_) => CircuitState::Open,
        }
    }

    /// Record the completed call at its monotonic completion time.
    pub fn observe(&mut self, now: Instant, failed: bool) {
        if self.opened.is_some() {
            self.opened = failed.then_some(now);
            return;
        }
        while self
            .samples
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) >= Duration::from_secs(300))
        {
            if let Some((_, true)) = self.samples.pop_front() {
                self.failures -= 1;
            }
        }
        self.samples.push_back((now, failed));
        self.failures += usize::from(failed);
        if self.samples.len() >= 100 && self.failures * 100 >= self.samples.len() * 35 {
            self.samples.clear();
            self.failures = 0;
            self.opened = Some(now);
        }
    }
}

/// Transaction-bound savepoint operations. On a rollback/release error the outer
/// transaction must abort. Rollback includes closing the savepoint.
pub trait SavepointHookDispatcher {
    /// Open an extension-local savepoint.
    fn begin(&mut self, extension: &ExtensionId) -> Result<(), ProblemDetails>;
    /// Stage only validated additive lines.
    fn append(&mut self, delta: &PostingDelta) -> Result<(), ProblemDetails>;
    /// Release after staging succeeded.
    fn release(&mut self) -> Result<(), ProblemDetails>;
    /// Undo all effects since begin.
    fn rollback(&mut self) -> Result<(), ProblemDetails>;
}

/// Run hooks in canonical order, validating each against the original and preceding lines.
/// The circuit registry belongs to the caller's tenant scope. A failed trial keeps the circuit open.
pub fn dispatch(
    hooks: &mut [Hook],
    base: &[PostingLine],
    circuits: &mut BTreeMap<ExtensionId, CircuitBreaker>,
    tx: &mut impl SavepointHookDispatcher,
    mut clock: impl FnMut() -> Instant,
    mut invoke: impl FnMut(&Hook) -> Result<PostingDelta, HookFailure>,
) -> Result<(), ProblemDetails> {
    ordered_hooks(hooks).map_err(HookFailure::problem)?;
    let mut existing = base.to_vec();
    for hook in hooks {
        let breaker = circuits.entry(hook.extension_id.clone()).or_default();
        if breaker.state(clock()) == CircuitState::Open {
            return Err(ProblemDetails::from_code(
                "aifina.studio.circuit_open",
                "Posting hook cooldown",
            )
            .with_status(503)
            .with_retryable(true)
            .with_hint("Retry after the two-minute cooldown"));
        }
        tx.begin(&hook.extension_id)?;
        let result = invoke(hook).and_then(|delta| {
            delta.validate(&existing)?;
            Ok(delta)
        });
        let delta = match result {
            Ok(delta) => delta,
            Err(error) => {
                tx.rollback()?;
                breaker.observe(clock(), true);
                return Err(error.problem());
            }
        };
        if let Err(error) = tx.append(&delta).and_then(|()| tx.release()) {
            tx.rollback()?;
            return Err(error);
        }
        breaker.observe(clock(), false);
        existing.extend(delta.lines);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct TxTrace(Vec<&'static str>);
    impl SavepointHookDispatcher for TxTrace {
        fn begin(&mut self, _: &ExtensionId) -> Result<(), ProblemDetails> {
            self.0.push("begin");
            Ok(())
        }
        fn append(&mut self, _: &PostingDelta) -> Result<(), ProblemDetails> {
            self.0.push("append");
            Ok(())
        }
        fn release(&mut self) -> Result<(), ProblemDetails> {
            self.0.push("release");
            Ok(())
        }
        fn rollback(&mut self) -> Result<(), ProblemDetails> {
            self.0.push("rollback");
            Ok(())
        }
    }

    #[test]
    fn posting_hook_savepoint_rolls_back_rejected_additions()
    -> Result<(), Box<dyn std::error::Error>> {
        use aifina_core::{AccountId, CurrencyCode, Money, PrefixedUlid};
        let now = Instant::now();
        let hooks = &mut [2, 1].map(|id| Hook {
            priority: 1,
            extension_id: ExtensionId::from_parts(0, 0, id),
        });
        let mut tx = TxTrace::default();
        let mut circuits = BTreeMap::new();
        let line = PostingLine {
            line_id: PrefixedUlid::from_parts("jln", 0, 0, 9)?,
            account_id: AccountId::from_parts(1, 0, 9),
            debit: Money::zero(CurrencyCode::USD),
            credit: Money::zero(CurrencyCode::USD),
        };
        let mut order = Vec::new();
        let error = dispatch(
            hooks,
            &[],
            &mut circuits,
            &mut tx,
            || now,
            |hook| {
                order.push(hook.extension_id.clone());
                Ok(PostingDelta {
                    lines: vec![line.clone()],
                })
            },
        )
        .err()
        .ok_or("duplicate second addition accepted")?;
        assert_eq!(error.code, "posting-error");
        assert_eq!(order, [1, 2].map(|id| ExtensionId::from_parts(0, 0, id)));
        assert_eq!(tx.0, ["begin", "append", "release", "begin", "rollback"]);
        Ok(())
    }

    #[test]
    fn posting_hook_breaker_window_and_trial() {
        let mut breaker = CircuitBreaker::default();
        let start = Instant::now();
        for _ in 0..99 {
            breaker.observe(start, true);
        }
        assert_eq!(breaker.state(start), CircuitState::Closed);
        let now = start + Duration::from_secs(300);
        for n in 0..100 {
            breaker.observe(now, n >= 66);
        }
        assert_eq!(breaker.state(now), CircuitState::Closed);
        breaker.observe(now, true);
        breaker.observe(now, true);
        assert_eq!(
            breaker.state(now + Duration::from_secs(119)),
            CircuitState::Open
        );
        let trial = now + Duration::from_secs(120);
        assert_eq!(breaker.state(trial), CircuitState::HalfOpen);
        breaker.observe(trial, true);
        assert_eq!(breaker.state(trial), CircuitState::Open);
        breaker.observe(trial + Duration::from_secs(120), false);
        assert_eq!(
            breaker.state(trial + Duration::from_secs(120)),
            CircuitState::Closed
        );
    }
}
