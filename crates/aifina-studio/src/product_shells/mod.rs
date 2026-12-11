//! Product-level persona shells isolated out of generic `aifina-studio` core.
//!
//! Studio core (`domain/`, `ports/`, `application/`) depends only on generic Managed Forms 2.0
//! contracts and [`crate::ports::PersonaShellProvider`], never on accounting-specific shells.

pub mod personas;
