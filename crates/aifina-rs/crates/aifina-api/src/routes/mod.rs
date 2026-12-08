//! HTTP route modules mounted by `aifina-api`.

pub mod entitlements;
pub mod partner;
pub mod personas;
pub mod pii_vault;
pub(crate) mod tax_regcontent;
pub(crate) mod tax_returns;
mod tks_worker;
