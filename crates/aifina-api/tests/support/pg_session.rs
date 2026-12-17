//! Licensed clients for database contracts that exercise business commands.
//! Keep the raw bus for negative admission, entitlement and fencing tests.
use super::journal_host;
#[path = "seat_client.rs"]
pub(crate) mod client;
#[path = "seat.rs"]
mod seat;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, licensing::seat_lease::SeatLeaseGrant,
};
use aifina_store_pg::{PgCommandBus, PlacementRouter, licensing::seat_lease_repo::with_seat_grant};
use std::sync::Arc;
use tokio::sync::Mutex;

type Clients = Arc<Mutex<Vec<(TenantCtx, SeatLeaseGrant, std::time::Instant)>>>;
tokio::task_local! {
    /// Preserve the client's proof while restarting the host connection pools.
    pub(crate) static CLIENTS: Clients;
}

pub(crate) struct SessionBus {
    pub(crate) inner: PgCommandBus,
    router: Arc<PlacementRouter>,
    clients: Clients,
}

impl SessionBus {
    pub(crate) fn new(bus: PgCommandBus, router: Arc<PlacementRouter>) -> Result<Self, String> {
        Ok(Self {
            inner: client::license::licensed_bus(bus, router.clone())?,
            router,
            clients: CLIENTS.try_with(Arc::clone).unwrap_or_default(),
        })
    }

    pub(crate) async fn grant(&self, c: &TenantCtx) -> Result<SeatLeaseGrant, ProblemDetails> {
        let mut clients = self.clients.lock().await;
        // A deliberately forged tenant on an existing session must reach the
        // storage boundary with the original proof, never activate a license.
        if let Some((_, grant, _)) = clients.iter().find(|(v, _, _)| {
            v.org_id == c.org_id
                && v.actor_id == c.actor_id
                && v.session_id == c.session_id
                && v.tenant_id != c.tenant_id
        }) {
            return Ok(grant.clone());
        }
        if let Some((_, grant, touched)) = clients.iter_mut().find(|(v, _, _)| {
            v.org_id == c.org_id
                && v.tenant_id == c.tenant_id
                && v.actor_id == c.actor_id
                && v.session_id == c.session_id
        }) {
            if touched.elapsed().as_secs() >= u64::from(grant.heartbeat_after_sec) {
                let heartbeat = CommandEnvelope {
                    command_key: "lic.seat.heartbeat".into(),
                    idempotency_key: aifina_core::CommandReceiptId::generate().to_string(),
                    payload: serde_json::json!({}),
                };
                let reply =
                    with_seat_grant(Some(grant.clone()), self.inner.dispatch(c, heartbeat)).await?;
                *grant = serde_json::from_value(reply.data).map_err(|e| {
                    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                })?;
                *touched = std::time::Instant::now();
            }
            return Ok(grant.clone());
        }
        let grant = client::connect(self.router.clone(), c).await?;
        clients.push((c.clone(), grant.clone(), std::time::Instant::now()));
        Ok(grant)
    }
}

impl CommandBus for SessionBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if cmd.command_key.starts_with("lic.") {
                return self.inner.dispatch(ctx, cmd).await;
            }
            let grant = self.grant(ctx).await?;
            with_seat_grant(Some(grant), self.inner.dispatch(ctx, cmd)).await
        })
    }
}
