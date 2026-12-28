//! Pure TKS document preparation and operator gateway.

pub mod delivery;
pub mod operator;

pub use aifina_pack_ru_transport_skzi::tks::mchd_envelope;
pub use erp_sdk_submission::approval::forbidden;
pub use operator::TksOperator;

/// Live ability protecting external legal submission.
pub const ABILITY: &str = "tax.declaration.sign_submit";
/// Command key for queueing a signed statutory submission.
pub const SUBMIT: &str = "ru.tks.submit";
