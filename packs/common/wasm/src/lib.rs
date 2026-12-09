//! Freestanding integer arithmetic and strict JSON shared by the country tax pack guests.
#![no_std]

extern crate alloc;

/// Strict zero-float JSON parser and RFC 8785 JCS serializer.
pub mod json;
/// Checked integer arithmetic, explicit rounding modes, and Hamilton allocation.
pub mod math;
