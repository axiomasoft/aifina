//! Pure decision engines for accounting scenarios and bank review.
pub mod agent_guard;
pub mod assistant_provider;
pub mod assistant_transport;
pub mod bank_autopilot;
pub mod cfo_whatif;
mod local_ai_transport;
pub mod month_close;
pub mod sagas;

pub use aifina_docs::legal_rag;
#[path = "legal_rag/service.rs"]
pub mod legal_registry;
