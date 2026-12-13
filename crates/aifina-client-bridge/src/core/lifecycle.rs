use super::LocalCoreEngine;
use crate::api::{ProblemDetailsDto, ShutdownReport};
use aifina_store_sqlite::local_authority_anchor::InstanceWriteMode;
use std::time::Duration;

impl LocalCoreEngine {
    /// Returns the current `LocalAuthorityAnchor` write mode (`ACTIVE_WRITER`,
    /// `CLONED_INSTANCE_READ_ONLY`, or `FENCED_RECONCILIATION_MODE`).
    #[must_use]
    pub(crate) fn write_mode(&self) -> InstanceWriteMode {
        self.authority
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mode()
    }

    pub(crate) async fn suspend_storage(&self) -> Result<ShutdownReport, ProblemDetailsDto> {
        let report = self.host.suspend_or_shutdown(false).await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:wal-checkpoint-failed",
                "aifina.infra.wal_checkpoint_failed",
                "WAL Suspend Failed",
                e.to_string(),
                None,
            )
        })?;
        Ok(shutdown_report(report))
    }

    pub(crate) async fn resume_storage(&self) -> Result<(), ProblemDetailsDto> {
        self.host.resume_storage(&self.dek, 2).await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:runtime:shutting_down",
                "aifina.runtime.shutting_down",
                "Storage Resume Failed",
                e.to_string(),
                None,
            )
        })
    }

    pub(crate) async fn shutdown_wal_and_close(
        &self,
        _timeout: Duration,
    ) -> Result<ShutdownReport, ProblemDetailsDto> {
        if let Some(worker) = self.bank_worker.get() {
            worker.abort();
        }
        let report = self.host.suspend_or_shutdown(true).await.map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:infra:wal-checkpoint-failed",
                "aifina.infra.wal_checkpoint_failed",
                "Graceful Shutdown Failed",
                e.to_string(),
                None,
            )
        })?;
        Ok(shutdown_report(report))
    }
}

fn shutdown_report(
    report: aifina_store_sqlite::standalone_db_opener::WalShutdownReport,
) -> ShutdownReport {
    ShutdownReport {
        wal_busy: i32::try_from(report.busy).unwrap_or(i32::MAX),
        wal_log_frames: i32::try_from(report.log).unwrap_or(i32::MAX),
        wal_checkpointed_frames: i32::try_from(report.checkpointed).unwrap_or(i32::MAX),
        open_sqlite_connections: u32::try_from(report.open_connections).unwrap_or(u32::MAX),
        drained_cleanly: report.busy == 0
            && report.log == report.checkpointed
            && report.open_connections == 0,
    }
}
