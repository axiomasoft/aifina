//! A real seat bound to each dispatch, including concurrent and spawned commands.
use super::licensed_bus::{activate_license, licensed_bus};
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, licensing::seat_lease::SeatLeaseGrant,
};
use aifina_store_pg::{PgCommandBus, PlacementRouter, licensing::seat_lease_repo::with_seat_grant};
use std::sync::Arc;

pub(crate) struct SeatedBus {
    pub(crate) bus: PgCommandBus,
    pub(crate) grant: SeatLeaseGrant,
}

impl SeatedBus {
    pub(crate) async fn open(
        router: Arc<PlacementRouter>,
        ctx: &TenantCtx,
        activate: bool,
    ) -> Result<Self, String> {
        let bus = licensed_bus(PgCommandBus::new(router.clone(), Arc::default()), router)?;
        if activate {
            activate_license(&bus, ctx, 1).await?;
        }
        let receipt = bus
            .dispatch(
                ctx,
                CommandEnvelope {
                    command_key: "lic.seat.acquire".into(),
                    idempotency_key: CommandReceiptId::generate().to_string(),
                    payload: serde_json::json!({
                        "productCode": aifina_licensing::PRODUCT_CODE,
                        "executionContextId": ctx.session_id,
                        "clientKind": "kiosk_pos",
                    }),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let grant = serde_json::from_value(receipt.data).map_err(|e| e.to_string())?;
        Ok(Self { bus, grant })
    }
}

impl CommandBus for SeatedBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(with_seat_grant(
            Some(self.grant.clone()),
            self.bus.dispatch(ctx, cmd),
        ))
    }
}
