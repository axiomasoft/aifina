//! Live PG 19 + Yandex Odyssey + Axum 0.8 + WebSocket E2E suite for `P2.7`
//! (B2B2C partner conveyor, 500-org zero-fan-out radar, cross-replica `< 1s` revocation,
//! deterministic WS race barriers, TX2 locks/`409`, handover crash/resume, and `oklch` theme).

#![forbid(unsafe_code)]

#[path = "support/jwt_harness.rs"]
mod jwt_harness;
mod partner_e2e;

#[path = "support/seat.rs"]
mod seat;
#[path = "support/seat_header.rs"]
mod seat_header;
