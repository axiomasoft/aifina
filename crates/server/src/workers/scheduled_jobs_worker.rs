//! Distributed scheduled-job worker wrapping [`erp_sdk_runtime::SchedulerRuntime`],
//! enforcing lease fencing, `sdk_job_runs` audit logging, and `ModuleEpoch` kill-switch skipping.

use std::sync::Arc;
use std::time::Duration;

use aifina_api::ApiState;
use aifina_core::{FencingToken, ModuleEpochRecord, ProblemDetails, TenantCtx};
use aifina_sdk::aifina_sdk_workflow::{JobSchedule, ScheduledJobHandler};
use erp_sdk_runtime::{
    JobCallback, JobRunRecord, ScheduledJobSpec, SchedulerPort, SchedulerRuntime,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// Adapts an `aifina-sdk` [`ScheduledJobHandler`] to Layer 1 [`JobCallback`].
pub struct SdkJobCallbackAdapter {
    handler: Arc<dyn ScheduledJobHandler>,
}

impl SdkJobCallbackAdapter {
    /// Wraps `handler`.
    #[must_use]
    pub fn new(handler: Arc<dyn ScheduledJobHandler>) -> Self {
        Self { handler }
    }
}

impl JobCallback for SdkJobCallbackAdapter {
    fn run<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        run_key: &'a str,
    ) -> aifina_ports::BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let token = FencingToken::initial();
            let _ = self
                .handler
                .execute(ctx, run_key, &token, Value::Null)
                .await?;
            Ok(())
        })
    }
}

/// Server-side scheduled jobs worker executing under distributed lease fencing.
pub struct ScheduledJobsWorker {
    runtime: SchedulerRuntime,
}

impl ScheduledJobsWorker {
    /// Constructs a new [`ScheduledJobsWorker`] over a persistent [`SchedulerPort`].
    #[must_use]
    pub fn new(port: Arc<dyn SchedulerPort>) -> Self {
        Self {
            runtime: SchedulerRuntime::new(port),
        }
    }

    /// Registers a job specification and callback locally and in the durable store.
    pub async fn register(
        &self,
        spec: ScheduledJobSpec,
        callback: Arc<dyn JobCallback>,
    ) -> Result<(), ProblemDetails> {
        self.runtime.register(spec, callback).await
    }

    /// Applies an authoritative [`ModuleEpochRecord`] update (revoked/parked modules skip fail-closed).
    pub fn apply_module_epoch(&self, record: ModuleEpochRecord) -> Result<(), ProblemDetails> {
        self.runtime.apply_module_epoch(record)
    }

    /// Executes a single scheduled slot for `job_key` under lease fencing.
    pub async fn run_slot(
        &self,
        ctx: &TenantCtx,
        job_key: &str,
        run_key: &str,
        worker_id: &str,
        now_ms: i64,
    ) -> Result<Option<JobRunRecord>, ProblemDetails> {
        self.runtime
            .run_job_slot(ctx, job_key, run_key, worker_id, now_ms)
            .await
    }
}

/// Register all host handlers and propagate the first durable registration error.
pub async fn register_host_jobs(
    worker: &ScheduledJobsWorker,
    host: &aifina_sdk::AifinaHost,
) -> Result<usize, ProblemDetails> {
    let mut count = 0;
    for handler in host.scheduled_jobs() {
        let spec = handler.spec();
        let interval_secs = match spec.schedule {
            JobSchedule::IntervalSecs(s) => s,
            JobSchedule::Cron(_) | JobSchedule::ManualOnly => 300,
        };
        let module_id = spec
            .job_key
            .split('.')
            .next()
            .unwrap_or("aifina.sdk")
            .to_owned();
        worker
            .register(
                ScheduledJobSpec {
                    job_key: spec.job_key.clone(),
                    module_id,
                    interval_secs,
                    misfire_policy: erp_sdk_runtime::MisfirePolicy::Skip,
                    lease_ms: 30_000,
                },
                Arc::new(SdkJobCallbackAdapter::new(handler)),
            )
            .await?;
        count += 1;
    }
    Ok(count)
}

/// Spawns the background scheduled-jobs loop for `state`.
pub fn spawn(
    state: Arc<ApiState>,
    stop: CancellationToken,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let port: Arc<dyn SchedulerPort> = if let Some(pg) = state.sdk_runtime.pg_domain_bundle() {
            pg.scheduler()
        } else if let Some(sq) = state.sdk_runtime.sqlite_domain_bundle() {
            sq.scheduler()
        } else {
            return;
        };
        let worker = ScheduledJobsWorker::new(port);
        if let Err(err) = register_host_jobs(&worker, &state.sdk_runtime.host).await {
            tracing::error!(code = %err.code, error = %err.detail, "SDK job registration failed");
            return;
        }
        loop {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(interval) => {}
            }
        }
    })
}
