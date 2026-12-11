//! Jurisdiction-neutral holding consolidation, intercompany mirroring, ICMR matching,
//! shadow FIFO/asset URP tracking, and five-class elimination domain.
#![forbid(unsafe_code)]

/// Pure holding consolidation domain logic (zero I/O, zero SQL, zero country tokens).
pub mod domain;
