//! Parties metadata services (thin product facade over [`axioma_parties`]).
#![forbid(unsafe_code)]

pub use axioma_parties::{adapters, application};
pub mod domain;
pub mod ports;
