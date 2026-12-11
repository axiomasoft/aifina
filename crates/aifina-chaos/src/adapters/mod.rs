//! Adapters executing `F01..F15` directly against live AiFina workspace primitives.

pub mod f01_to_f05_ledger_wal;
pub mod f06_to_f10_pitr_authority_killswitch;
pub mod f11_to_f15_wasm_migration_seam_xpia;

use std::time::Instant;

use crate::domain::{ChaosError, ChaosRunMode, ChaosScenarioId, ChaosScenarioReport};
use crate::ports::ChaosScenarioPort;

pub(crate) type BoxErr = Box<dyn std::error::Error>;

/// Live chaos scenario adapter dispatching `F01..F15` to workspace primitives.
#[derive(Debug, Default, Clone, Copy)]
pub struct LiveChaosSuiteAdapter;

impl ChaosScenarioPort for LiveChaosSuiteAdapter {
    fn execute(
        &self,
        id: ChaosScenarioId,
        mode: ChaosRunMode,
    ) -> Result<ChaosScenarioReport, ChaosError> {
        use ChaosScenarioId as S;
        match id {
            S::F01 | S::F02 | S::F03 | S::F04 | S::F05 => f01_to_f05_ledger_wal::execute(id, mode),
            S::F06 | S::F07 | S::F08 | S::F09 | S::F10 => {
                f06_to_f10_pitr_authority_killswitch::execute(id, mode)
            }
            S::F11 | S::F12 | S::F13 | S::F14 | S::F15 => {
                f11_to_f15_wasm_migration_seam_xpia::execute(id, mode)
            }
        }
    }
}

pub(crate) fn wrap(
    id: ChaosScenarioId,
    res: Result<ChaosScenarioReport, BoxErr>,
) -> Result<ChaosScenarioReport, ChaosError> {
    res.map_err(|e| ChaosError::ScenarioFailed {
        scenario: id.code(),
        detail: e.to_string(),
    })
}

pub(crate) fn elapsed_ms(t0: Instant) -> u64 {
    u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX)
}
