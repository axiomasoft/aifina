//! Library exports for `aifina-server`, exposing the composition root and cross-platform
//! 5-phase [`shutdown::GracefulShutdown`] coordinator.

#![forbid(unsafe_code)]

/// Composition root registering feature-gated country transport packs into `axioma-*` registries.
pub mod composition;
/// Environment parser and validator for development-only dynamic WASM plugin policy.
pub mod dev_wasm_env;
/// Cross-platform 5-phase graceful shutdown coordinator.
pub mod shutdown;
/// Durable outbox relay and distributed scheduled-job workers.
pub mod workers;
