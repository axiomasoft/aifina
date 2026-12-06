//! Accounting-safe Offline-First Sync (`<= 400 LOC` core: `sys_tenant_sync_seq`,
//! `(server_commit_seq, id)` Delta-Pull, PG 19 T14 Outbox Push, and Resumable 1 MiB CAS).

pub mod delta_pull_and_outbox;
pub mod resumable_cas;

pub use aifina_store_sqlite::migration_cdc::OfflineSyncOperation;
pub use delta_pull_and_outbox::{
    DELTA_PULL_MAX_LIMIT, DeltaItem, DeltaPage, OfflineOutboxPushItem, OfflinePushOutcome,
    PullCursor, SyncChangelogDraft, append_sync_changelog, assert_cloud_offline_allowed,
    assert_offline_push_command_admissible, bump_tenant_sync_seq, commit_tenant_tx_with_sync_seq,
    pull_tenant_deltas, push_outbox_t14_idempotent,
};
pub use resumable_cas::{
    CAS_CHUNK_BYTES, CasHeadState, CasUploadMeta, ResumableCasStore, validate_cas_blake3_hex,
    validate_cas_org_id, validate_cas_upload_id, verify_cas_chunk_blake3,
};
