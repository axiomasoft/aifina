//! HTTP route modules mounted by `aifina-api`.

pub(crate) mod action_results;
pub(crate) mod admin_access;
pub(crate) mod analytics;
pub(crate) mod assets;
pub(crate) mod attendance;
#[cfg(test)]
mod attendance_smoke;
pub(crate) mod bank_acquiring;
pub(crate) mod bank_connections;
pub(crate) mod bank_payment_orders;
pub(crate) mod bank_runtime;
#[cfg(test)]
mod bank_smoke;
pub(crate) mod bank_statements;
pub(crate) mod catering;
#[cfg(test)]
mod catering_smoke;
pub(crate) mod construction;
pub(crate) mod edo;
pub mod entitlements;
pub(crate) mod federated_reads;
pub(crate) mod holding;
pub(crate) mod hr_pii;
pub(crate) mod inventory;
pub(crate) mod leases;
pub(crate) mod licensing_seats;
pub(crate) mod migration;
pub(crate) mod migration_ingest;
pub(crate) mod org_archive;
pub mod partner;
pub mod personas;
pub mod pii_vault;
pub(crate) mod primary_docs;
pub(crate) mod procurement;
#[cfg(test)]
mod procurement_smoke;
pub mod reghub;
pub(crate) mod scenario;
mod sdk_document_lifecycle;
pub(crate) mod sdk_extensions;
pub(crate) mod sibling_deals;
pub(crate) mod sibling_revocation;
pub(crate) mod sibling_saga;
#[cfg(test)]
mod sibling_smoke;
pub(crate) mod statutory_delivery;
pub(crate) mod tax_regcontent;
pub(crate) mod tax_returns;
mod tks_worker;
pub(crate) mod treasury;
pub(crate) mod ukep;

pub(crate) mod reports;
pub(crate) mod studio;
pub(crate) mod ui_schema;
