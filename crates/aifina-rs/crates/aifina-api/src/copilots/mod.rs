//! Pure decision engines for accounting scenarios and bank review.
pub mod bank_autopilot;
pub mod cfo_whatif;
pub mod month_close;
pub mod sagas;

pub use aifina_docs::legal_rag;
#[path = "legal_rag/service.rs"]
pub mod legal_registry;
