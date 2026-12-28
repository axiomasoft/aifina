//! Acquire once per test client and reuse the grant across retries and replicas.
use aifina_core::{CommandReceiptId, canonicalize_jcs_string};
use aifina_ports::licensing::seat_lease::SeatLeaseGrant;

pub(crate) async fn acquire(addr: std::net::SocketAddr, bearer: &str) -> Result<String, String> {
    let id = CommandReceiptId::generate();
    let body = canonicalize_jcs_string(&serde_json::json!({
        "productCode": aifina_licensing::PRODUCT_CODE,
        "executionContextId": id,
        "clientKind": "kiosk_pos",
    }))
    .map_err(|e| e.to_string())?;
    let response = reqwest::Client::new()
        .post(format!("http://{addr}/api/v1/licensing/seats/acquire"))
        .bearer_auth(bearer)
        .header("Idempotency-Key", id.as_str())
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "acquire seat {status}: {}",
            String::from_utf8_lossy(&bytes)
        ));
    }
    let grant: SeatLeaseGrant = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    canonicalize_jcs_string(&grant).map_err(|e| e.to_string())
}
