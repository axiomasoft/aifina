//! Bitemporal `.atcp` v2 Pack Pinning (`reg_period_pack_pins`) and Leak-Free CAS (`cas_objects`).

use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, LogicalType as T, MutabilityPolicy, NamedConstraint, RlsConfig,
    SchemaNamespace, SyncClass, TableSpec, ix, opt, req,
};
use crate::schemas::SchemaModule;

/// Bitemporal `.atcp` v2 regulatory pack pinning schema (`reg_period_pack_pins`).
///
/// Uses `Pg18Compat` `btree_gist` `EXCLUDE USING gist` on PostgreSQL (zero `FOR PORTION OF`)
/// and symmetric `BEFORE INSERT` / `BEFORE UPDATE` overlap triggers on SQLite3MC `STRICT`.
pub struct BitemporalPackPinSchema;

impl SchemaModule for BitemporalPackPinSchema {
    fn module_id(&self) -> &'static str {
        "core.bitemporal_pack_pins"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        vec![TableSpec {
            schema: "public",
            name: "reg_period_pack_pins",
            columns: vec![
                req("id", T::PrefixedUlid),
                req("org_id", T::PrefixedUlid),
                req("jurisdiction_code", T::CanonicalText)
                    .with_check("length(jurisdiction_code) = 2"),
                req("pack_family", T::CanonicalText),
                req("pack_id", T::CanonicalText),
                req("pack_semver", T::CanonicalText),
                req("pinned_pack_sha256", T::CanonicalText)
                    .with_check("length(pinned_pack_sha256) = 64"),
                opt("calc_wasm_sha256", T::CanonicalText)
                    .with_check("calc_wasm_sha256 IS NULL OR length(calc_wasm_sha256) = 64"),
                opt("rule_trace_sha256", T::CanonicalText)
                    .with_check("rule_trace_sha256 IS NULL OR length(rule_trace_sha256) = 64"),
                opt("retroactive_amendment_of", T::PrefixedUlid),
                req("replay_policy", T::CanonicalText)
                    .with_default("'STRICT_HISTORICAL_REPLAY'", "'STRICT_HISTORICAL_REPLAY'"),
                req("valid_from", T::BusinessDate),
                opt("valid_to", T::BusinessDate),
                req("recorded_at", T::UnixEpochMsI64),
                opt("superseded_by_id", T::PrefixedUlid),
                opt("superseded_at", T::UnixEpochMsI64),
                ColumnSpec::soft_delete_tombstone(),
                ColumnSpec::unknown_fields(),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col: "jurisdiction_code, pack_family",
                valid_from_col: "valid_from",
                valid_to_col: "valid_to",
            },
            rls: RlsConfig::tenant(),
            indexes: vec![ix(
                "idx_reg_period_pack_pins_active",
                vec!["org_id", "jurisdiction_code", "pack_family", "valid_from"],
            )],
            sync_class: SyncClass::ClassCMasterData,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_reg_period_pack_pins_replay_policy",
                    "CHECK (replay_policy IN ('STRICT_HISTORICAL_REPLAY','APPLY_RETROACTIVE_PATCH'))",
                ),
                NamedConstraint::dual(
                    "fk_reg_period_pack_pins_org",
                    "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                ),
            ],
        }]
    }
}

/// Leak-Free Content-Addressed Storage (`cas_objects`) keyed by per-tenant
/// `cas_oid = HMAC-SHA256(tenant_cas_salt, content_bytes)` under `t/{tenant_id}/...`.
pub struct LeakFreeCasSchema;

impl SchemaModule for LeakFreeCasSchema {
    fn module_id(&self) -> &'static str {
        "core.leak_free_cas"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        vec![TableSpec {
            schema: "public",
            name: "cas_objects",
            columns: vec![
                req("tenant_id", T::PrefixedUlid),
                req("cas_oid", T::CanonicalText).with_check("length(cas_oid) = 64"),
                req("storage_key", T::CanonicalText),
                req("byte_size", T::UnixEpochMsI64).with_check("byte_size >= 0"),
                req("content_type", T::CanonicalText),
                ColumnSpec::soft_delete_tombstone(),
                req("created_at", T::UnixEpochMsI64),
                ColumnSpec::unknown_fields(),
            ],
            primary_key: vec!["tenant_id", "cas_oid"],
            mutability: MutabilityPolicy::MutableTenant {
                allow_delete: false,
            },
            rls: RlsConfig::tenant_account(),
            indexes: vec![ix(
                "idx_cas_objects_tenant_created",
                vec!["tenant_id", "created_at"],
            )],
            sync_class: SyncClass::ClassALedgerWorm,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_cas_objects_storage_key_prefix",
                    "CHECK (storage_key LIKE 't/' || tenant_id || '/%')",
                ),
                NamedConstraint::dialect(
                    "chk_cas_objects_oid_hex",
                    "CHECK (cas_oid ~ '^[0-9a-f]{64}$')",
                    "CHECK (cas_oid NOT GLOB '*[^0-9a-f]*')",
                ),
            ],
        }]
    }
}
