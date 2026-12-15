//! `org_placement` (`placement_epoch`) guard for `CommandBus` writes (`W1-M2c`).

use std::{future::Future, sync::Arc};

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{PgPool, PlacementRouter, cp_get_org_placement};

tokio::task_local! {
    static EXPECTED_EPOCH: i64;
}

/// Scopes an expected `placement_epoch` for downstream [`PlacementGuardCommandBus`] writes.
pub async fn with_expected_placement_epoch<F: Future>(epoch: i64, fut: F) -> F::Output {
    EXPECTED_EPOCH.scope(epoch, fut).await
}

/// Verifies `aifina_cp.org_placement` for `org` against `expected`.
pub async fn verify_org_placement_epoch(
    cp: &PgPool,
    org: &str,
    expected: Option<i64>,
) -> Result<(), ProblemDetails> {
    let Some((live, state)) = cp_get_org_placement(cp, org).await? else {
        return Ok(());
    };
    if state != "ACTIVE" || expected.is_some_and(|e| live != e) {
        let m = format!("PLACEMENT_EPOCH_MISMATCH: {org} {state} live={live}");
        return Err(ProblemDetails::from_code("aifina.sys.placement_fenced", m).with_status(409));
    }
    Ok(())
}

/// [`CommandBus`] decorator enforcing `org_placement` (`placement_epoch`) on every write.
pub struct PlacementGuardCommandBus(
    Arc<dyn CommandBus>,
    Option<Arc<PlacementRouter>>,
    Option<PgPool>,
);

impl PlacementGuardCommandBus {
    /// Wraps `inner` with an `org_placement` epoch guard.
    #[must_use]
    pub fn new(
        inner: Arc<dyn CommandBus>,
        router: Option<Arc<PlacementRouter>>,
        cp: Option<PgPool>,
    ) -> Self {
        Self(inner, router, cp)
    }
}

impl CommandBus for PlacementGuardCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let exp = EXPECTED_EPOCH
                .try_with(|v| *v)
                .ok()
                .or_else(|| cmd.payload["placementEpoch"].as_i64());
            let cp = self
                .2
                .clone()
                .or_else(|| self.1.as_ref()?.cp_pool().cloned());
            if let Some(pool) = cp {
                verify_org_placement_epoch(&pool, ctx.org_id.as_str(), exp).await?;
            }
            self.0.dispatch(ctx, cmd).await
        })
    }
}
