//! Application orchestrator enforcing integer SLO ceilings across `F01..F15`.

use crate::adapters::LiveChaosSuiteAdapter;
use crate::domain::{
    ChaosError, ChaosRunMode, ChaosScenarioId, ChaosScenarioReport, ChaosSloMetrics,
    ChaosSuiteReport,
};
use crate::ports::ChaosScenarioPort;

/// Hard ceiling for `F13` online cutover (`<= 4000 ms`).
pub const MAX_CUTOVER_MS: u64 = 4_000;
/// Hard ceiling for `F10` kill-switch engagement (`< 5 ms`).
pub const MAX_KILLSWITCH_MS: u64 = 4;
/// Hard ceiling for `F08` partner staff epoch revocation (`< 1000 ms`).
pub const MAX_STAFF_REVOKE_MS: u64 = 999;
/// Hard ceiling for `F11` malicious WASM trap (`<= 15 ms`).
pub const MAX_WASM_TRAP_MS: u64 = 15;

/// Orchestrates chaos scenarios against a [`ChaosScenarioPort`] and validates SLO budgets.
pub struct ChaosSuiteRunner<P: ChaosScenarioPort> {
    port: P,
}

impl<P: ChaosScenarioPort> ChaosSuiteRunner<P> {
    /// Creates a new suite runner over `port`.
    #[must_use]
    pub const fn new(port: P) -> Self {
        Self { port }
    }

    /// Runs `scenarios` in order, failing closed on any functional or SLO breach.
    pub fn run_suite(
        &self,
        scenarios: &[ChaosScenarioId],
        mode: ChaosRunMode,
    ) -> Result<ChaosSuiteReport, ChaosError> {
        if scenarios.is_empty() {
            return Err(ChaosError::InvalidScenario("empty scenario list".into()));
        }
        let mut reports = Vec::with_capacity(scenarios.len());
        for &id in scenarios {
            let mut report = self.port.execute(id, mode)?;
            check_slo(id, &report.metrics)?;
            report.slo_ok = true;
            if !report.passed {
                return Err(ChaosError::ScenarioFailed {
                    scenario: id.code(),
                    detail: report.detail,
                });
            }
            reports.push(report);
        }
        let n = reports.len();
        Ok(ChaosSuiteReport {
            mode,
            passed: true,
            scenarios_run: n,
            scenarios_passed: n,
            reports,
        })
    }
}

/// Validates every present integer SLO metric against its normative ceiling.
pub fn check_slo(id: ChaosScenarioId, m: &ChaosSloMetrics) -> Result<(), ChaosError> {
    for (metric, observed, limit_ms) in [
        ("cutover_ms", m.cutover_ms, MAX_CUTOVER_MS),
        ("killswitch_ms", m.killswitch_ms, MAX_KILLSWITCH_MS),
        ("staff_revoke_ms", m.staff_revoke_ms, MAX_STAFF_REVOKE_MS),
        ("wasm_trap_ms", m.wasm_trap_ms, MAX_WASM_TRAP_MS),
    ] {
        if let Some(observed_ms) = observed
            && observed_ms > limit_ms
        {
            return Err(ChaosError::SloViolated {
                scenario: id.code(),
                metric,
                observed_ms,
                limit_ms,
            });
        }
    }
    Ok(())
}

/// Runs `scenarios` against the live workspace-primitive adapter.
pub fn run_suite(
    scenarios: &[ChaosScenarioId],
    mode: ChaosRunMode,
) -> Result<ChaosSuiteReport, ChaosError> {
    ChaosSuiteRunner::new(LiveChaosSuiteAdapter).run_suite(scenarios, mode)
}

#[must_use]
pub(crate) fn ok_report(
    id: ChaosScenarioId,
    metrics: ChaosSloMetrics,
    detail: impl Into<String>,
) -> ChaosScenarioReport {
    ChaosScenarioReport {
        scenario: id.code().to_owned(),
        passed: true,
        slo_ok: true,
        metrics,
        detail: detail.into(),
    }
}
