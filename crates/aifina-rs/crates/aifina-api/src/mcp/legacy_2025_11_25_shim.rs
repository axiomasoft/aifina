//! Session-free compatibility handshake for the twelve-month transition.
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
/// Sunset date for the legacy transport.
pub const SUNSET_EPOCH_SECONDS: i64 = 1_816_732_800; // 2027-07-28T00:00:00Z
static MCP_LEGACY_2025_11_25_CALLS_TOTAL: AtomicU64 = AtomicU64::new(0);
/// Number of compatibility handshakes and initialized notifications.
pub fn mcp_legacy_2025_11_25_calls_total() -> u64 {
    MCP_LEGACY_2025_11_25_CALLS_TOTAL.load(Ordering::Relaxed)
}
pub(super) fn reply() -> Value {
    MCP_LEGACY_2025_11_25_CALLS_TOTAL.fetch_add(1, Ordering::Relaxed);
    json!({"protocolVersion":super::stateless_handler::LEGACY,"capabilities":super::stateless_handler::capabilities(),"serverInfo":{"name":"aifina-mcp","version":"2.0.0"},"stateless":true})
}
