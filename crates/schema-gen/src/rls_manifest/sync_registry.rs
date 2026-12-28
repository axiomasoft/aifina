//! Explicit sync-class and owner registry over [`crate::baseline_table_specs()`].
//!
//! Maps every baseline table to its [`SyncClass`] (`A`/`B`/`C`/`D`), [`SyncOwner`],
//! [`DialectScope`], and sync-exclusion decision, and reconciles the PG19 vs SQLite table sets.

use std::collections::BTreeSet;

use crate::dual_db_ddl_generator::{DialectScope, SyncClass, TableSpec};
use crate::rls_manifest::{RlsTableCategory, baseline_table_specs, classify_table};

/// Authoritative owner of a table's rows for cloud <-> desktop synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOwner {
    /// Cloud PG19 is authoritative; desktop clients replicate read-only snapshots/deltas.
    CloudAuthoritative,
    /// Local SQLite client state only; never replicated to cloud.
    ClientLocalOnly,
    /// Both cloud and client may originate changes under conflict resolution.
    SharedBiDirectional,
    /// Scoped to a specific user/device channel (e.g. vaults, local caches, sessions).
    DeviceScoped,
    /// Global read-only catalog distributed to all tenants.
    GlobalCatalog,
}

/// Explicit sync-classification decision for a single baseline table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncTableEntry {
    /// Table name.
    pub name: &'static str,
    /// Storage/replication sync class (`A`/`B`/`C`/`D`).
    pub sync_class: SyncClass,
    /// Authoritative owner for sync conflict resolution and direction.
    pub owner: SyncOwner,
    /// Target database dialect scope.
    pub dialect_scope: DialectScope,
    /// True when the table must be excluded from tenant sync envelopes (local derived or secret).
    pub excluded_from_sync: bool,
}

/// Summary of PG19 vs SQLite table parity and dialect-specific ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialectParityReport {
    /// Total number of tables in `baseline_table_specs()`.
    pub total_baseline: usize,
    /// All tables compiled for PostgreSQL 19.
    pub pg_tables: Vec<&'static str>,
    /// All tables compiled for SQLite STRICT.
    pub sqlite_tables: Vec<&'static str>,
    /// Tables present in both dialects.
    pub common_tables: Vec<&'static str>,
    /// Tables compiled only for PostgreSQL 19, paired with their owner.
    pub pg_only: Vec<(&'static str, SyncOwner)>,
    /// Tables compiled only for SQLite STRICT, paired with their owner.
    pub sqlite_only: Vec<(&'static str, SyncOwner)>,
}

/// Returns the explicit wire-level tag corresponding to `aifina_schema_gen::SyncClass`.
///
/// `aifina-schema-gen` does not depend on `aifina-ports` to preserve acyclic layering;
/// adapters map these stable tags onto `aifina_ports::SyncClass` at the wire boundary.
#[must_use]
pub const fn wire_sync_class_tag(class: SyncClass) -> &'static str {
    match class {
        SyncClass::ClassALedgerWorm => "A_LEDGER_WORM",
        SyncClass::ClassBDocuments => "B_DOCUMENTS",
        SyncClass::ClassCMasterData => "C_MASTER_DATA",
        SyncClass::ClassDLocalDerived => "D_LOCAL_DERIVED",
    }
}

/// Returns true for tables holding secrets, tokens, or local-only derived state.
#[must_use]
pub fn is_secret_or_local_derived(name: &str, sync_class: SyncClass) -> bool {
    if sync_class == SyncClass::ClassDLocalDerived {
        return true;
    }
    name.contains("secret")
        || name.contains("vault")
        || name.contains("jti_seen")
        || name.contains("api_key")
        || name.contains("session_token")
        || name.contains("password")
}

/// Determines the explicit [`SyncOwner`] for a [`TableSpec`].
#[must_use]
pub fn classify_sync_owner(spec: &TableSpec) -> SyncOwner {
    if spec.dialect_scope == DialectScope::SqliteOnly {
        return SyncOwner::ClientLocalOnly;
    }
    if spec.dialect_scope == DialectScope::PostgresOnly {
        return SyncOwner::CloudAuthoritative;
    }
    if spec.name.starts_with("ai_chat_") {
        return SyncOwner::DeviceScoped;
    }
    if is_secret_or_local_derived(spec.name, spec.sync_class) {
        return match spec.sync_class {
            SyncClass::ClassDLocalDerived => SyncOwner::ClientLocalOnly,
            _ => SyncOwner::DeviceScoped,
        };
    }
    match classify_table(spec) {
        RlsTableCategory::GlobalCatalog => SyncOwner::GlobalCatalog,
        RlsTableCategory::SharedNullableOrg => SyncOwner::CloudAuthoritative,
        RlsTableCategory::TenantScoped => match spec.sync_class {
            SyncClass::ClassALedgerWorm => SyncOwner::CloudAuthoritative,
            SyncClass::ClassBDocuments | SyncClass::ClassCMasterData => {
                SyncOwner::SharedBiDirectional
            }
            SyncClass::ClassDLocalDerived => SyncOwner::ClientLocalOnly,
        },
    }
}

/// Builds the explicit sync-class registry for every table in [`baseline_table_specs()`].
#[must_use]
pub fn sync_registry() -> Vec<SyncTableEntry> {
    baseline_table_specs()
        .into_iter()
        .map(|spec| {
            let owner = classify_sync_owner(&spec);
            let excluded_from_sync = spec.dialect_scope != DialectScope::DualDb
                || is_secret_or_local_derived(spec.name, spec.sync_class);
            SyncTableEntry {
                name: spec.name,
                sync_class: spec.sync_class,
                owner,
                dialect_scope: spec.dialect_scope,
                excluded_from_sync,
            }
        })
        .collect()
}

/// Reconciles the PG19 and SQLite table sets over [`baseline_table_specs()`].
#[must_use]
pub fn reconcile_dialect_tables() -> DialectParityReport {
    let entries = sync_registry();
    let total_baseline = entries.len();
    let mut pg_tables = Vec::new();
    let mut sqlite_tables = Vec::new();
    let mut common_tables = Vec::new();
    let mut pg_only = Vec::new();
    let mut sqlite_only = Vec::new();

    for entry in entries {
        match entry.dialect_scope {
            DialectScope::DualDb => {
                pg_tables.push(entry.name);
                sqlite_tables.push(entry.name);
                common_tables.push(entry.name);
            }
            DialectScope::PostgresOnly => {
                pg_tables.push(entry.name);
                pg_only.push((entry.name, entry.owner));
            }
            DialectScope::SqliteOnly => {
                sqlite_tables.push(entry.name);
                sqlite_only.push((entry.name, entry.owner));
            }
        }
    }

    DialectParityReport {
        total_baseline,
        pg_tables,
        sqlite_tables,
        common_tables,
        pg_only,
        sqlite_only,
    }
}

/// Extracts `CREATE TABLE` names from compiled SQL DDL text (PG19 or SQLite).
#[must_use]
pub fn extract_compiled_table_names(sql: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in sql.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("CREATE TABLE IF NOT EXISTS ")
            .or_else(|| trimmed.strip_prefix("CREATE TABLE "));
        let Some(after) = rest else {
            continue;
        };
        let raw_ident = after
            .split(|c: char| c.is_whitespace() || c == '(')
            .next()
            .unwrap_or_default();
        let clean = raw_ident
            .rsplit('.')
            .next()
            .unwrap_or(raw_ident)
            .trim_matches('"');
        if !clean.is_empty() {
            out.insert(clean.to_owned());
        }
    }
    out
}
