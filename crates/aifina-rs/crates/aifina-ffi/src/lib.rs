//! Transitional crate preserving [`storage_safety_gate`] and [`pkcs11_bridge`]
//! until `P1.6` relocates them into `aifina-store-sqlite` and `aifina-client-bridge`
//! (`00-ARCHITECTURE-OVERRIDE.md §5`: hand-rolled C11 FFI shim removed).

#![deny(unsafe_code)]

pub mod pkcs11_bridge;
pub mod storage_safety_gate;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-ffi";
/// Success status code.
pub const AIFINA_RS_OK: i32 = 0;
