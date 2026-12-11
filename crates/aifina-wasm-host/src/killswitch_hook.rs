//! Barrier-3 `RegHub` Kill-Switch for `Wasmtime =51.0.1` (`HardRevoked <= 2 ms`) and
//! `INV-KS-NO-PARTIAL-HOOK` transactional abort guard.

use std::sync::atomic::{AtomicU8, Ordering};

use aifina_core::ProblemDetails;
use aifina_studio::hooks::lifecycle_runner::HookFailure;

use crate::{PluginRuntimeState, WasmHostRuntime};

/// Canonical savepoint rolled back before aborting the enclosing command.
pub const POSTING_HOOK_SAVEPOINT: &str = "sp_module_hook";

/// Outcome returned by [`PostingHookAbortGuard::on_hook_failure`] (`INV-KS-NO-PARTIAL-HOOK`).
#[derive(Debug, Clone)]
pub struct PostingHookAbortDecision {
    /// Savepoint rolled back (`ROLLBACK TO SAVEPOINT sp_module_hook`).
    pub rollback_savepoint: &'static str,
    /// Always `true`: any hook trap or `HardRevoked` aborts the enclosing command.
    pub abort_outer_command: bool,
    /// Canonical RFC 9457 error returned to the caller.
    pub problem: ProblemDetails,
}

/// Enforces `INV-KS-NO-PARTIAL-HOOK`: any hook trap, timeout, or `HardRevoked` rolls back
/// `sp_module_hook` and aborts the outer command cleanly (`0` partial lines).
#[derive(Debug, Default, Clone, Copy)]
pub struct PostingHookAbortGuard;

impl PostingHookAbortGuard {
    /// Classifies a [`HookFailure`] into a mandatory full-command abort decision.
    #[must_use]
    pub fn on_hook_failure(failure: HookFailure) -> PostingHookAbortDecision {
        PostingHookAbortDecision {
            rollback_savepoint: POSTING_HOOK_SAVEPOINT,
            abort_outer_command: true,
            problem: failure.problem(),
        }
    }
}

/// Sets `HardRevoked` (`2`) with `SeqCst` and immediately bumps Wasmtime epochs (`<= 2 ms`).
pub fn hard_revoke_and_bump_epochs(runtime: &WasmHostRuntime, kill_state: &AtomicU8) {
    kill_state.fetch_max(PluginRuntimeState::HardRevoked as u8, Ordering::SeqCst);
    runtime.increment_epochs();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU8;
    use std::time::Duration;
    use wasmtime::Trap;

    use super::*;
    use crate::{DeploymentProfile, WorkloadClass, create_sandboxed_store, map_trap_to_rfc9457};

    #[test]
    fn wasm_hard_revoked_epoch_and_no_partial_hook() -> Result<(), Box<dyn std::error::Error>> {
        let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, true)?;
        let ks = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));
        let st = create_sandboxed_store(
            rt.hook_engine(),
            WorkloadClass::MicroHook,
            "org_01J00000000000000000000001".into(),
            1_700_000_000_000,
            [3; 32],
            Arc::clone(&ks),
        )?;
        let fuel = WorkloadClass::MicroHook.fuel_budget();
        let tp = map_trap_to_rfc9457(
            &wasmtime::Error::from(Trap::Interrupt),
            &st,
            fuel,
            32,
            Duration::from_millis(16),
            "ext.h",
            "doc_1",
        );
        assert_eq!((tp.status, tp.retryable), (503, true));
        let ta = PostingHookAbortGuard::on_hook_failure(HookFailure::Epoch);
        assert!(
            ta.abort_outer_command
                && ta.rollback_savepoint == POSTING_HOOK_SAVEPOINT
                && ta.problem.status == 503
                && ta.problem.retryable
        );

        hard_revoke_and_bump_epochs(&rt, &ks);
        assert_eq!(
            ks.load(Ordering::SeqCst),
            PluginRuntimeState::HardRevoked as u8
        );
        let rp = map_trap_to_rfc9457(
            &wasmtime::Error::from(Trap::Interrupt),
            &st,
            fuel,
            32,
            Duration::from_millis(1),
            "ext.h",
            "doc_1",
        );
        assert_eq!(
            (rp.code, rp.status, rp.retryable),
            ("aifina.plugin.incompatible_or_parked", 503, false)
        );
        let ra = PostingHookAbortGuard::on_hook_failure(HookFailure::Host(Box::new(
            ProblemDetails::from_code(rp.code, rp.detail)
                .with_status(rp.status)
                .with_retryable(rp.retryable),
        )));
        assert!(
            ra.abort_outer_command
                && ra.problem.code == "aifina.plugin.incompatible_or_parked"
                && !ra.problem.retryable
        );
        Ok(())
    }
}
