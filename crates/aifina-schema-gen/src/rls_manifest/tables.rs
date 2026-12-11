//! Modular domain builders for the AiFina 2.0 baseline [`TableSpec`] registry (`DDL 01 §2.2-2.3`).

use crate::dual_db_ddl_generator::{
    ColumnSpec, IndexSpec, LogicalType, MutabilityPolicy, RlsConfig, TableSpec, opt, req as col,
};

fn std_tenant(
    name: &'static str,
    mut cols: Vec<ColumnSpec>,
    mutability: MutabilityPolicy,
    rls: RlsConfig,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut base = vec![
        col("id", LogicalType::PrefixedUlid),
        col("org_id", LogicalType::PrefixedUlid),
        col("created_at", LogicalType::UnixEpochMsI64),
    ];
    base.append(&mut cols);
    TableSpec {
        schema: "public",
        name,
        columns: base,
        primary_key: vec!["org_id", "id"],
        mutability,
        rls,
        indexes,
        sync_class: crate::SyncClass::infer_for_baseline(name, mutability, rls),
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

fn std_global(name: &'static str, mut cols: Vec<ColumnSpec>, indexes: Vec<IndexSpec>) -> TableSpec {
    let mut base = vec![
        col("id", LogicalType::PrefixedUlid),
        col("created_at", LogicalType::UnixEpochMsI64),
    ];
    base.append(&mut cols);
    TableSpec {
        schema: "public",
        name,
        columns: base,
        primary_key: vec!["id"],
        mutability: MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::global_catalog(),
        indexes,
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

fn std_global_temporal(
    name: &'static str,
    mut cols: Vec<ColumnSpec>,
    scope_key_col: &'static str,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut base = vec![
        col("id", LogicalType::PrefixedUlid),
        col("created_at", LogicalType::UnixEpochMsI64),
    ];
    base.append(&mut cols);
    TableSpec {
        schema: "public",
        name,
        columns: base,
        primary_key: vec!["id"],
        mutability: MutabilityPolicy::TemporalSupersedeOnly {
            scope_key_col,
            valid_from_col: "valid_from",
            valid_to_col: "valid_to",
        },
        rls: RlsConfig::global_catalog(),
        indexes,
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

fn std_shared(name: &'static str, mut cols: Vec<ColumnSpec>, indexes: Vec<IndexSpec>) -> TableSpec {
    let mut base = vec![
        col("id", LogicalType::PrefixedUlid),
        opt("org_id", LogicalType::PrefixedUlid),
        col("created_at", LogicalType::UnixEpochMsI64),
    ];
    base.append(&mut cols);
    TableSpec {
        schema: "public",
        name,
        columns: base,
        primary_key: vec!["id"],
        mutability: MutabilityPolicy::MutableTenant { allow_delete: true },
        rls: RlsConfig::shared_nullable_org(),
        indexes,
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

fn std_shared_temporal(
    name: &'static str,
    mut cols: Vec<ColumnSpec>,
    scope_key_col: &'static str,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut base = vec![
        col("id", LogicalType::PrefixedUlid),
        opt("org_id", LogicalType::PrefixedUlid),
        col("created_at", LogicalType::UnixEpochMsI64),
    ];
    base.append(&mut cols);
    TableSpec {
        schema: "public",
        name,
        columns: base,
        primary_key: vec!["id"],
        mutability: MutabilityPolicy::TemporalSupersedeOnly {
            scope_key_col,
            valid_from_col: "valid_from",
            valid_to_col: "valid_to",
        },
        rls: RlsConfig::shared_nullable_org(),
        indexes,
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

mod core_and_authz;
pub(super) use core_and_authz::core_and_authz_tables;
mod parties_and_documents;
pub(super) use parties_and_documents::party_doc_ext_imp_tables;
mod catalogs_and_reports;
pub(super) use catalogs_and_reports::ref_rpt_sys_tables;
mod ledger;
pub(super) use ledger::ledger_tables;
mod tax;
pub(super) use tax::tax_tables;
mod queues_and_regcontent;
pub(super) use queues_and_regcontent::queues_and_regcontent_tables;
