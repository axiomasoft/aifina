//! Obtain a real, principal- and placement-bound capability from the licensed bus.
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, licensing::seat_lease::SeatLeaseGrant};

pub(crate) async fn acquire(
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
) -> Result<SeatLeaseGrant, ProblemDetails> {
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
        .await?;
    serde_json::from_value(receipt.data)
        .map_err(|e| ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()))
}
