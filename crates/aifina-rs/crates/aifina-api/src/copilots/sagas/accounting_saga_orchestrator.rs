//! Pre-step-zero validation and deterministic recovery for a committed prefix.
use std::collections::BTreeSet;

use aifina_core::{BusinessDate, JcsError, OrgId, PrefixedUlid, ProblemDetails, jcs_sha256_hex};
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_ports::scenario::{ScenarioSpec, ScenarioStep, StepSemantics};
use serde::Serialize;

use crate::mcp::catalog::ToolCatalog;

/// Discriminator in the canonical idempotency preimage.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Forward invocation, including all retries.
    Execute,
    /// Reverse invocation, including all retries.
    Compensate,
}

/// Pure recovery decision following a confirmed failure of the next step.
#[derive(Debug, PartialEq, Eq)]
pub enum Recovery<'a> {
    /// Undo these steps in the given order, using each compensation tool and key.
    Compensate(Vec<&'a ScenarioStep>),
    /// Retry this invocation with the same execution key.
    Retry(&'a ScenarioStep),
    /// Every execution receipt is present.
    Complete,
}

/// Retains an immutable validated plan for the lifetime of a run.
pub struct AccountingSagaOrchestrator<'a> {
    plan: &'a ScenarioSpec,
    pivot: Option<usize>,
}

fn invalid(message: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", message)
}

impl<'a> AccountingSagaOrchestrator<'a> {
    /// Validate every forward and inverse tool before exposing the first step.
    pub fn prepare(plan: &'a ScenarioSpec) -> Result<Self, ProblemDetails> {
        if plan.scenario_code.trim().is_empty() || !(1..=64).contains(&plan.steps.len()) {
            return Err(invalid("scenario requires an identity and 1..64 steps"));
        }
        let catalog = ToolCatalog::canonical()?;
        let mut ids = BTreeSet::new();
        let mut pivot = None;
        for (i, step) in plan.steps.iter().enumerate() {
            if step.step_id.trim().is_empty() || !ids.insert(&step.step_id) {
                return Err(invalid("duplicate or empty step identity"));
            }
            let lookup = |name: &str| {
                let tool = catalog
                    .get(name)
                    .ok_or_else(|| invalid("unknown scenario tool"))?;
                if tool.ai_forbidden() {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.ai_execution_forbidden",
                        "human-only saga tool",
                    ));
                }
                Ok(tool)
            };
            let forward = lookup(&step.tool)?;
            let inverse = step.compensate_tool.as_deref().map(lookup).transpose()?;
            match step.semantics {
                StepSemantics::Compensable
                    if pivot.is_none()
                        && match inverse {
                            Some(undo) => {
                                !forward.annotations.read_only_hint
                                    && !undo.annotations.read_only_hint
                            }
                            None => forward.annotations.read_only_hint,
                        } => {}
                StepSemantics::Pivot if pivot.is_none() && step.compensate_tool.is_none() => {
                    pivot = Some(i)
                }
                StepSemantics::Retriable
                    if pivot.is_some()
                        && step.compensate_tool.is_none()
                        && forward.annotations.idempotent_hint => {}
                _ => return Err(invalid("invalid compensation contract or pivot ordering")),
            }
        }
        Ok(Self { plan, pivot })
    }

    /// Select the next forward invocation from a contiguous prefix of committed receipts.
    pub fn next_step(&self, completed: usize) -> Result<Option<&'a ScenarioStep>, ProblemDetails> {
        self.plan
            .steps
            .get(completed..)
            .map(|pending| pending.first())
            .ok_or_else(|| invalid("receipt count exceeds plan"))
    }

    /// The stable, org-scoped receipt key for the same run, step and direction.
    pub fn receipt_key(
        org: &OrgId,
        run: &PrefixedUlid,
        step_id: &str,
        direction: Direction,
    ) -> Result<String, JcsError> {
        #[derive(Serialize)]
        struct Preimage<'a> {
            org_id: &'a OrgId,
            scenario_run_id: &'a PrefixedUlid,
            step_id: &'a str,
            direction: Direction,
        }
        jcs_sha256_hex(&Preimage {
            org_id: org,
            scenario_run_id: run,
            step_id,
            direction,
        })
    }

    /// Decide from durable receipts. An ambiguous pivot must first be reconciled by its key.
    pub fn on_failure(&self, completed: usize) -> Result<Recovery<'a>, ProblemDetails> {
        let steps = &self.plan.steps;
        let Some(next) = self.next_step(completed)? else {
            return Ok(Recovery::Complete);
        };
        if self.pivot.is_some_and(|pivot| pivot < completed) {
            return Ok(Recovery::Retry(next));
        }
        Ok(Recovery::Compensate(
            steps[..completed]
                .iter()
                .rev()
                .filter(|s| s.compensate_tool.is_some())
                .collect(),
        ))
    }
}

/// Select the original open accounting date or the earliest subsequent open date for storno.
pub struct SameOrNextOpenPeriod;
impl SameOrNextOpenPeriod {
    /// Candidates are trusted period-calendar dates in the same organization and ledger.
    pub fn route(
        original: BusinessDate,
        calendar: impl IntoIterator<Item = (BusinessDate, PeriodLockState)>,
    ) -> Option<BusinessDate> {
        calendar
            .into_iter()
            .filter(|(date, lock)| *date >= original && lock.is_open_for_rewind())
            .map(|(date, _)| date)
            .min()
    }
}

#[test]
fn scenario_runner_s01_s06_validation_and_jcs_keys() -> Result<(), Box<dyn std::error::Error>> {
    use super::canonical_sagas_s01_s06::canonical_sagas;
    let plans = canonical_sagas();
    for (n, plan) in (1..).zip(&plans) {
        assert_eq!(plan.scenario_code, format!("S{n:02}"));
        AccountingSagaOrchestrator::prepare(plan)?;
    }
    let scenario = &plans[5];
    let runner = AccountingSagaOrchestrator::prepare(scenario)?;
    assert_eq!(runner.next_step(0)?, scenario.steps.first());
    assert_eq!(runner.next_step(scenario.steps.len())?, None);
    assert_eq!(
        runner.on_failure(2)?,
        Recovery::Compensate(vec![&scenario.steps[1], &scenario.steps[0]])
    );
    assert_eq!(runner.on_failure(3)?, Recovery::Retry(&scenario.steps[3]));
    assert_eq!(runner.on_failure(4)?, Recovery::Complete);
    assert!(runner.on_failure(5).is_err());
    let mut invalid = scenario.clone();
    invalid.steps[1].step_id = invalid.steps[0].step_id.clone();
    assert!(AccountingSagaOrchestrator::prepare(&invalid).is_err());
    for (i, semantics) in [
        (0, StepSemantics::Retriable),
        (3, StepSemantics::Pivot),
        (3, StepSemantics::Compensable),
    ] {
        let mut invalid = scenario.clone();
        invalid.steps[i].compensate_tool = None;
        invalid.steps[i].semantics = semantics;
        assert!(AccountingSagaOrchestrator::prepare(&invalid).is_err());
    }
    for inverse in [false, true] {
        let mut invalid = scenario.clone();
        let forbidden = "aifina_bank_execute_payment_direct".to_owned();
        if inverse {
            invalid.steps[0].compensate_tool = Some(forbidden);
        } else {
            invalid.steps[0].tool = forbidden;
        }
        assert_eq!(
            AccountingSagaOrchestrator::prepare(&invalid)
                .err()
                .ok_or("forbidden tool admitted")?
                .status,
            403
        );
    }
    let org = "org_00000000000000000000000001".parse()?;
    let run = PrefixedUlid::parse("run_00000000000000000000000002")?;
    for (direction, expected) in [
        (
            Direction::Execute,
            "8bb5eac04054f8038032a4fc4d1e1ec437cefc90a482c74bebed9f2970b6c911",
        ),
        (
            Direction::Compensate,
            "2bd38aaeeb96665218036e7340aebeb5ee1e07ce5cb29c1b41a278a9ff77f8f1",
        ),
    ] {
        assert_eq!(
            AccountingSagaOrchestrator::receipt_key(&org, &run, "prepare", direction)?,
            expected
        );
    }
    let original = BusinessDate::parse("2026-01-31")?;
    let next = original.checked_add_days(1)?;
    for (state, expected) in [
        (PeriodLockState::Open, original),
        (PeriodLockState::HardClosed, next),
    ] {
        assert_eq!(
            SameOrNextOpenPeriod::route(
                original,
                [(next, PeriodLockState::Open), (original, state)]
            ),
            Some(expected)
        );
    }
    Ok(())
}
