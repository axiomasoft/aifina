//! Library exports for `aifina-server`, exposing the cross-platform 5-phase
//! [`shutdown::GracefulShutdown`] coordinator for production wiring and
//! end-to-end integration tests.

#![forbid(unsafe_code)]

/// Cross-platform 5-phase graceful shutdown coordinator.
pub mod shutdown;
