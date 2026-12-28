//! Live Axum 8 + PG 19 + Yandex Odyssey E2E suite for P2.6 §4.5, §4.6, and §4.7.

#![forbid(unsafe_code)]

mod entitlement_gate;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;

#[path = "support/seat_header.rs"]
mod seat_header;
