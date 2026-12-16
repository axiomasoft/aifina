//! Shared integration-test fixtures.
#![forbid(unsafe_code)]
mod pg19;
pub use pg19::TestPg19;

pub mod analytics_visibility_scenario;
pub mod archive_evidence_scenario;
pub mod archive_retention_scenario;
pub mod archive_upgrade_scenario;
pub mod asset_disposal_scenario;
pub mod asset_history_scenario;
pub mod document_scenario;
pub mod edo_delivery_scenario;
pub mod lease_history_scenario;
pub mod license;

pub mod journal_scenario;
pub mod number_scenario;
pub mod ocr_attachment_scenario;
pub mod ocr_evidence_scenario;
pub mod ocr_intake_scenario;
mod register_scenario;
pub mod report_delivery_scenario;
pub mod report_drilldown_scenario;
pub mod rollup_snapshot_scenario;
#[cfg(feature = "ru-harness")]
pub mod seller_scenario;

#[cfg(feature = "migration-archive")]
pub mod extractor_archive;
pub mod grid_windows_scenario;
pub mod journal_compaction_scenario;
pub mod journal_fixture;
pub mod journal_grid;
pub mod journal_history;
pub mod journal_probe;
pub mod journal_visibility;
pub mod month_close_fixtures;
pub mod month_close_scenario;
pub mod payroll_egress;
pub mod period_scenario;
#[cfg(feature = "wasm-guest")]
pub mod posting_guest;
#[cfg(feature = "wasm-guest")]
pub mod posting_recovery_scenario;
pub mod primary_posting_scenario;
pub mod regcloud;
pub mod regcloud_import;
pub mod settlement_scenario;
pub mod signature_claims_scenario;
pub mod statement_seal_scenario;
pub mod studio_indexes_scenario;
pub mod studio_revisions_scenario;
pub mod tax_bundle;
pub mod tax_guards;
pub mod tax_history;
pub mod tax_reconcile;
pub mod tax_scenario;
pub mod tks_history;
pub mod tks_receipts;
pub mod usn_scenario;
pub mod vat_advance;
pub mod vat_scenario;
pub mod workbench_receipts_scenario;

#[cfg(feature = "finbridge")]
pub mod finbridge;
#[cfg(feature = "ru-harness")]
pub mod ru_harness;

use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};

/// Fresh organization and human session with full visibility for a specific role.
pub fn human_ctx(role: &str) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: role.into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}
