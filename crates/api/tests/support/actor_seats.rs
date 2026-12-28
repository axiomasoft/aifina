//! Multi-actor scenarios rotate the real seat for each independent principal.
//! Keep license commands outside the receipt observer and business transaction.
#[path = "seat.rs"]
mod seat;
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{PgCommandBus, licensing::seat_lease_repo::with_seat_grant};

pub(crate) struct ActorSeats(pub(crate) PgCommandBus);

impl CommandBus for ActorSeats {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let grant = seat::acquire(&self.0, ctx).await?;
            with_seat_grant(Some(grant), async {
                let result = self.0.dispatch(ctx, cmd).await;
                self.0
                    .dispatch(
                        ctx,
                        CommandEnvelope {
                            command_key: "lic.seat.release".into(),
                            idempotency_key: CommandReceiptId::generate().to_string(),
                            payload: serde_json::json!({}),
                        },
                    )
                    .await?;
                result
            })
            .await
        })
    }
}
