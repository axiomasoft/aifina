//! `AxiomaSyncSchema`: Hybrid Cloud ↔ Desktop Dual-Zone Sync baseline tables.
//!
//! - PostgreSQL (`Pg18Compat` / PG 19, `FORCE RLS` + InitPlan `(SELECT axioma.current_tenant_id())`):
//!   `sync_tenant_seq`, `sync_devices`, `sync_command_inbox`, `sync_changelog`,
//!   `sync_conflicts`, `sync_snapshots`, `sync_merkle_anchors`.
//! - SQLite3MC `STRICT` client:
//!   `sync_state`, `sync_command_outbox`, `sync_base_shadow`, `sync_conflicts_local`,
//!   `sync_snapshot_progress`, `sync_license_hwm`.

use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, LogicalType as T, MutabilityPolicy, NamedConstraint, RlsConfig,
    SchemaNamespace, SyncClass, TableSpec, ix, opt, req, uq,
};
use crate::schemas::SchemaModule;

/// Server-side PostgreSQL sync table names (`FORCE RLS` + InitPlan scalar subquery).
pub const PG_SYNC_TABLES: [&str; 7] = [
    "sync_tenant_seq",
    "sync_devices",
    "sync_command_inbox",
    "sync_changelog",
    "sync_conflicts",
    "sync_snapshots",
    "sync_merkle_anchors",
];

/// Client-side SQLite3MC `STRICT` sync table names.
pub const SQLITE_SYNC_TABLES: [&str; 6] = [
    "sync_state",
    "sync_command_outbox",
    "sync_base_shadow",
    "sync_conflicts_local",
    "sync_snapshot_progress",
    "sync_license_hwm",
];

/// Composable [`SchemaModule`] for Hybrid Cloud ↔ Desktop Sync tables.
pub struct AxiomaSyncSchema;

impl SchemaModule for AxiomaSyncSchema {
    fn module_id(&self) -> &'static str {
        "core.axioma_sync"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        let mut all = pg_server_tables();
        all.extend(sqlite_client_tables());
        all
    }
}

/// PostgreSQL server-side `sync_*` tables with `FORCE RLS` + InitPlan scalar subquery.
#[must_use]
pub fn pg_server_tables() -> Vec<TableSpec> {
    let mut_no_del = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let worm = MutabilityPolicy::AppendOnlyWorm;

    vec![
        // 1. Late-locked monotonic per-tenant sequence + KMS-wrapped `cas_salt_enc`
        TableSpec {
            schema: "public",
            name: "sync_tenant_seq",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("last_sync_seq", T::UnixEpochMsI64)
                    .with_default("0", "0")
                    .with_check("last_sync_seq >= 0"),
                req("genesis_id", T::CanonicalText),
                req("cas_salt_enc", T::DigestBlob),
                req("policy_epoch", T::UnixEpochMsI64)
                    .with_default("1", "1")
                    .with_check("policy_epoch >= 1"),
                req("updated_at", T::UnixEpochMsI64),
            ],
            primary_key: vec!["tenant_id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant_account(),
            indexes: vec![],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::PostgresOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_tenant_seq_genesis_nonempty",
                "CHECK (length(trim(genesis_id)) > 0)",
            )],
        },
        // 2. Registered sync devices + revocation status (`ACTIVE` / `SUSPENDED` / `REVOKED_WIPE`)
        TableSpec {
            schema: "public",
            name: "sync_devices",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("device_id", T::PrefixedUlid),
                req("user_id", T::PrefixedUlid),
                req("device_short_prefix", T::CanonicalText),
                req("device_pubkey_ed25519", T::DigestBlob),
                req("platform", T::CanonicalText),
                req("schema_version", T::UnixEpochMsI64).with_check("schema_version >= 1"),
                req("last_acked_mutation_id", T::UnixEpochMsI64)
                    .with_default("0", "0")
                    .with_check("last_acked_mutation_id >= 0"),
                req("last_pulled_sync_seq", T::UnixEpochMsI64)
                    .with_default("0", "0")
                    .with_check("last_pulled_sync_seq >= 0"),
                req("min_staff_epoch", T::UnixEpochMsI64)
                    .with_default("1", "1")
                    .with_check("min_staff_epoch >= 1"),
                req("status", T::CanonicalText),
                opt("revoked_at", T::UnixEpochMsI64),
                req("last_seen_at", T::UnixEpochMsI64),
                ColumnSpec::unknown_fields(),
            ],
            primary_key: vec!["tenant_id", "device_id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant_account(),
            indexes: vec![uq(
                "uq_sync_devices_tenant_prefix",
                vec!["tenant_id", "device_short_prefix"],
            )],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::PostgresOnly,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_sync_devices_status",
                    "CHECK (status IN ('ACTIVE','SUSPENDED','REVOKED_WIPE'))",
                ),
                NamedConstraint::dual(
                    "fk_sync_devices_tenant_seq",
                    "FOREIGN KEY (tenant_id) REFERENCES sync_tenant_seq (tenant_id) ON DELETE RESTRICT",
                ),
            ],
        },
        // 3. Idempotent command admission inbox
        TableSpec {
            schema: "public",
            name: "sync_command_inbox",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("idempotency_key", T::CanonicalText),
                req("device_id", T::PrefixedUlid),
                req("mutation_id", T::UnixEpochMsI64).with_check("mutation_id >= 1"),
                req("command_type", T::CanonicalText),
                req("base_sync_seq", T::UnixEpochMsI64).with_check("base_sync_seq >= 0"),
                req("hlc_ts", T::CanonicalText),
                req("local_chain_hash", T::DigestBlob),
                req("device_sig", T::DigestBlob),
                req("payload_cbor", T::DigestBlob),
                req("outcome_status", T::CanonicalText),
                opt("assigned_sync_seq", T::UnixEpochMsI64),
                opt("conflict_id", T::PrefixedUlid),
                opt("error_code", T::CanonicalText),
                req("created_at", T::UnixEpochMsI64),
            ],
            primary_key: vec!["tenant_id", "idempotency_key"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant_account(),
            indexes: vec![uq(
                "uq_sync_command_inbox_device_mut",
                vec!["tenant_id", "device_id", "mutation_id"],
            )],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::PostgresOnly,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_sync_command_inbox_outcome",
                    "CHECK (outcome_status IN ('APPLIED','CONFLICT_QUARANTINED','REJECTED_PERMANENT'))",
                ),
                NamedConstraint::dual(
                    "fk_sync_command_inbox_device",
                    "FOREIGN KEY (tenant_id, device_id) REFERENCES sync_devices (tenant_id, device_id) ON DELETE RESTRICT",
                ),
            ],
        },
        // 4. Append-only per-tenant changelog sliced on whole `sync_seq` boundaries
        TableSpec {
            schema: "public",
            name: "sync_changelog",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("sync_seq", T::UnixEpochMsI64).with_check("sync_seq >= 1"),
                req("op_index", T::UnixEpochMsI64).with_check("op_index >= 0"),
                req("table_id", T::UnixEpochMsI64).with_check("table_id BETWEEN 1 AND 32767"),
                req("entity_id", T::PrefixedUlid),
                req("op_kind", T::CanonicalText),
                req("row_version", T::UnixEpochMsI64).with_check("row_version >= 1"),
                req("hlc_ts", T::CanonicalText),
                req("payload_cbor", T::DigestBlob),
                req("committed_at", T::UnixEpochMsI64),
            ],
            primary_key: vec!["tenant_id", "sync_seq", "op_index"],
            mutability: worm,
            rls: RlsConfig::tenant_account(),
            indexes: vec![ix(
                "idx_sync_changelog_entity",
                vec!["tenant_id", "table_id", "entity_id", "sync_seq"],
            )],
            sync_class: SyncClass::ClassALedgerWorm,
            dialect_scope: DialectScope::PostgresOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_changelog_op_kind",
                "CHECK (op_kind IN ('I','U','D','S'))",
            )],
        },
        // 5. Quarantined conflicts (zero input loss: `client_command_cbor` preserved)
        TableSpec {
            schema: "public",
            name: "sync_conflicts",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("conflict_id", T::PrefixedUlid),
                req("idempotency_key", T::CanonicalText),
                req("source_device_id", T::PrefixedUlid),
                req("source_user_id", T::PrefixedUlid),
                req("conflict_code", T::CanonicalText),
                req("table_id", T::UnixEpochMsI64).with_check("table_id BETWEEN 1 AND 32767"),
                req("entity_id", T::PrefixedUlid),
                req("client_command_cbor", T::DigestBlob),
                req("server_snapshot_cbor", T::DigestBlob),
                req("resolution_state", T::CanonicalText),
                opt("resolved_by", T::PrefixedUlid),
                opt("resolved_at", T::UnixEpochMsI64),
                req("created_at", T::UnixEpochMsI64),
            ],
            primary_key: vec!["tenant_id", "conflict_id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant_account(),
            indexes: vec![ix(
                "idx_sync_conflicts_tenant_state",
                vec!["tenant_id", "resolution_state", "created_at"],
            )],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::PostgresOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_conflicts_resolution_state",
                "CHECK (resolution_state IN ('OPEN','RESOLVED_REAPPLIED','RESOLVED_DRAFTED','DISMISSED'))",
            )],
        },
        // 6. Chunked Initial Sync snapshots
        TableSpec {
            schema: "public",
            name: "sync_snapshots",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("snapshot_id", T::PrefixedUlid),
                req("base_sync_seq", T::UnixEpochMsI64).with_check("base_sync_seq >= 0"),
                req("schema_version", T::UnixEpochMsI64).with_check("schema_version >= 1"),
                req("chunk_count", T::UnixEpochMsI64).with_check("chunk_count >= 0"),
                req("total_rows", T::UnixEpochMsI64).with_check("total_rows >= 0"),
                req("total_zstd_bytes", T::UnixEpochMsI64).with_check("total_zstd_bytes >= 0"),
                req("manifest_json", T::SignedJcsText),
                req("status", T::CanonicalText),
                req("expires_at", T::UnixEpochMsI64),
                req("created_at", T::UnixEpochMsI64),
            ],
            primary_key: vec!["tenant_id", "snapshot_id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant_account(),
            indexes: vec![ix(
                "idx_sync_snapshots_tenant_seq",
                vec!["tenant_id", "base_sync_seq"],
            )],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::PostgresOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_snapshots_status",
                "CHECK (status IN ('BUILDING','READY','EXPIRED','FAILED'))",
            )],
        },
        // 7. WORM Merkle chain anchors signed by KMS
        TableSpec {
            schema: "public",
            name: "sync_merkle_anchors",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("anchor_id", T::PrefixedUlid),
                req("period_key", T::CanonicalText),
                req("from_chain_index", T::UnixEpochMsI64).with_check("from_chain_index >= 0"),
                req("to_chain_index", T::UnixEpochMsI64).with_check("to_chain_index >= 0"),
                req("merkle_root_sha256", T::CanonicalText)
                    .with_check("length(merkle_root_sha256) = 64"),
                req("kms_signature", T::DigestBlob),
                opt("external_anchor_uri", T::CanonicalText),
                req("created_at", T::UnixEpochMsI64),
            ],
            primary_key: vec!["tenant_id", "anchor_id"],
            mutability: worm,
            rls: RlsConfig::tenant_account(),
            indexes: vec![uq(
                "uq_sync_merkle_anchors_period",
                vec!["tenant_id", "period_key", "to_chain_index"],
            )],
            sync_class: SyncClass::ClassALedgerWorm,
            dialect_scope: DialectScope::PostgresOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_merkle_anchors_range",
                "CHECK (to_chain_index >= from_chain_index)",
            )],
        },
    ]
}

/// SQLite3MC `STRICT` client-side `sync_*` tables.
#[must_use]
pub fn sqlite_client_tables() -> Vec<TableSpec> {
    let mut_del = MutabilityPolicy::MutableTenant { allow_delete: true };
    let mut_no_del = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };

    vec![
        // 1. Singleton local sync state (`id = 1`)
        TableSpec {
            schema: "public",
            name: "sync_state",
            columns: vec![
                req("id", T::UnixEpochMsI64).with_default("1", "1"),
                req("tenant_id", T::PrefixedUlid),
                req("tenant_genesis_id", T::CanonicalText),
                req("device_id", T::PrefixedUlid),
                req("device_short_prefix", T::CanonicalText),
                req("sync_mode", T::CanonicalText),
                req("confirmed_sync_seq", T::UnixEpochMsI64).with_default("0", "0"),
                req("next_local_mutation_id", T::UnixEpochMsI64).with_default("1", "1"),
                req("last_acked_mutation_id", T::UnixEpochMsI64).with_default("0", "0"),
                req("last_hlc_ts", T::CanonicalText),
                req("local_chain_head_hash", T::DigestBlob),
                req("local_chain_seq", T::UnixEpochMsI64).with_default("0", "0"),
                req("known_policy_epoch", T::UnixEpochMsI64).with_default("1", "1"),
                req("known_staff_epoch", T::UnixEpochMsI64).with_default("1", "1"),
                req("schema_version", T::UnixEpochMsI64).with_default("1", "1"),
            ],
            primary_key: vec!["id"],
            mutability: mut_no_del,
            rls: RlsConfig::global_catalog(),
            indexes: vec![],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::SqliteOnly,
            constraints: vec![
                NamedConstraint::dual("chk_sync_state_singleton", "CHECK (id = 1)"),
                NamedConstraint::dual(
                    "chk_sync_state_mode",
                    "CHECK (sync_mode IN ('LOCAL_AUTONOMOUS','CLOUD_SYNCED','READ_ONLY_ARCHIVE'))",
                ),
            ],
        },
        // 2. Local offline command outbox
        TableSpec {
            schema: "public",
            name: "sync_command_outbox",
            columns: vec![
                req("mutation_id", T::UnixEpochMsI64).with_check("mutation_id >= 1"),
                req("idempotency_key", T::CanonicalText),
                req("command_type", T::CanonicalText),
                req("target_table_id", T::UnixEpochMsI64),
                req("target_entity_id", T::PrefixedUlid),
                req("base_sync_seq", T::UnixEpochMsI64),
                req("hlc_ts", T::CanonicalText),
                req("payload_cbor", T::DigestBlob),
                req("local_chain_hash", T::DigestBlob),
                req("device_sig", T::DigestBlob),
                req("push_state", T::CanonicalText),
                req("retry_count", T::UnixEpochMsI64)
                    .with_default("0", "0")
                    .with_check("retry_count >= 0"),
                opt("last_error", T::CanonicalText),
                req("created_at_ms", T::UnixEpochMsI64),
            ],
            primary_key: vec!["mutation_id"],
            mutability: mut_del,
            rls: RlsConfig::global_catalog(),
            indexes: vec![uq("uq_sync_command_outbox_idemp", vec!["idempotency_key"])],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::SqliteOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_command_outbox_state",
                "CHECK (push_state IN ('PENDING','IN_FLIGHT','ACKED','QUARANTINED','FAILED_PERMANENT'))",
            )],
        },
        // 3. Base shadow table enabling clean `replay(ConfirmedServerBase, PendingOutbox)`
        TableSpec {
            schema: "public",
            name: "sync_base_shadow",
            columns: vec![
                req("table_id", T::UnixEpochMsI64).with_check("table_id BETWEEN 1 AND 32767"),
                req("entity_id", T::PrefixedUlid),
                req("existed_on_base", T::BoolFlag),
                req("base_sync_seq", T::UnixEpochMsI64),
                opt("base_row_cbor", T::DigestBlob),
            ],
            primary_key: vec!["table_id", "entity_id"],
            mutability: mut_del,
            rls: RlsConfig::global_catalog(),
            indexes: vec![],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::SqliteOnly,
            constraints: vec![],
        },
        // 4. Local mirror of quarantined sync conflicts
        TableSpec {
            schema: "public",
            name: "sync_conflicts_local",
            columns: vec![
                req("conflict_id", T::PrefixedUlid),
                req("idempotency_key", T::CanonicalText),
                req("conflict_code", T::CanonicalText),
                req("table_id", T::UnixEpochMsI64),
                req("entity_id", T::PrefixedUlid),
                req("client_command_cbor", T::DigestBlob),
                req("server_snapshot_cbor", T::DigestBlob),
                req("resolution_state", T::CanonicalText),
                req("created_at_ms", T::UnixEpochMsI64),
                opt("resolved_at_ms", T::UnixEpochMsI64),
            ],
            primary_key: vec!["conflict_id"],
            mutability: mut_no_del,
            rls: RlsConfig::global_catalog(),
            indexes: vec![ix(
                "idx_sync_conflicts_local_state",
                vec!["resolution_state", "created_at_ms"],
            )],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::SqliteOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_conflicts_local_state",
                "CHECK (resolution_state IN ('OPEN','RESOLVED_REAPPLIED','RESOLVED_DRAFTED','DISMISSED'))",
            )],
        },
        // 5. Resumable Initial Sync snapshot chunk progress
        TableSpec {
            schema: "public",
            name: "sync_snapshot_progress",
            columns: vec![
                req("snapshot_id", T::PrefixedUlid),
                req("base_sync_seq", T::UnixEpochMsI64),
                req("total_chunks", T::UnixEpochMsI64).with_check("total_chunks >= 0"),
                req("applied_chunks", T::UnixEpochMsI64).with_check("applied_chunks >= 0"),
                opt("last_chunk_sha256", T::CanonicalText),
                req("status", T::CanonicalText),
                req("updated_at_ms", T::UnixEpochMsI64),
            ],
            primary_key: vec!["snapshot_id"],
            mutability: mut_del,
            rls: RlsConfig::global_catalog(),
            indexes: vec![],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::SqliteOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_snapshot_progress_chunks",
                "CHECK (applied_chunks <= total_chunks)",
            )],
        },
        // 6. 4-Layer Clock-Rollback Defense license High-Water Mark singleton (`id = 1`)
        TableSpec {
            schema: "public",
            name: "sync_license_hwm",
            columns: vec![
                req("id", T::UnixEpochMsI64).with_default("1", "1"),
                req("license_jwt_ed25519", T::CanonicalText),
                req("last_seen_utc_ms", T::UnixEpochMsI64).with_check("last_seen_utc_ms >= 0"),
                req("last_boot_uptime_sec", T::UnixEpochMsI64)
                    .with_check("last_boot_uptime_sec >= 0"),
                req("sticky_expired", T::BoolFlag).with_default("FALSE", "0"),
                req("hmac_seal", T::DigestBlob),
            ],
            primary_key: vec!["id"],
            mutability: mut_no_del,
            rls: RlsConfig::global_catalog(),
            indexes: vec![],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::SqliteOnly,
            constraints: vec![NamedConstraint::dual(
                "chk_sync_license_hwm_singleton",
                "CHECK (id = 1)",
            )],
        },
    ]
}
