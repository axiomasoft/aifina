//! Obtain a real grant before exercising a protected command on the PG bus.
use aifina_core::{CommandReceiptId, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, licensing::seat_lease::SeatLeaseGrant};

pub(super) async fn acquire(
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
) -> Result<SeatLeaseGrant, String> {
    let cmd = CommandEnvelope {
        command_key: "lic.seat.acquire".into(),
        idempotency_key: CommandReceiptId::generate().to_string(),
        payload: serde_json::json!({"productCode": aifina_licensing::PRODUCT_CODE,
            "executionContextId":"workbench","clientKind":"web_browser"}),
    };
    let receipt = bus.dispatch(ctx, cmd).await.map_err(|e| e.to_string())?;
    assert_eq!(receipt.status_code, 200);
    serde_json::from_value(receipt.data).map_err(|e| e.to_string())
}
