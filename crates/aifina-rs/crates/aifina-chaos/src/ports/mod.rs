//! Pure ports for executing chaos scenarios (`0` SQL/runtime types in signatures).

use crate::domain::{ChaosError, ChaosRunMode, ChaosScenarioId, ChaosScenarioReport};

/// Port implemented by chaos scenario adapters.
pub trait ChaosScenarioPort {
    /// Executes a single chaos scenario under `mode` and returns its integer-SLO report.
    fn execute(
        &self,
        id: ChaosScenarioId,
        mode: ChaosRunMode,
    ) -> Result<ChaosScenarioReport, ChaosError>;
}
