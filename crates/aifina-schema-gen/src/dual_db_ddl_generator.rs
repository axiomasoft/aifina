//! Single-Source Dual-DB DDL compiler (`PostgreSQL 19.0 / Pg18Compat` <-> `SQLite 3.54+ STRICT`).
//!
//! Implements the normative type mapping, `T01..T14` dialect-parity guarantees, Clean Core
//! namespaces, `SyncClass` enforcement, 3-Tier HR PII Vault hooks, and `Pg18Compat` checks.

use thiserror::Error;

pub mod namespace;
pub mod parity;
mod postgres;
mod sqlite;
mod validate;

pub use namespace::{
    SchemaNamespace, classify_table_namespace, is_valid_sql_ident, validate_plugin_ddl,
    validate_strict_namespace,
};
pub use parity::{
    ColumnSemantic, DialectScope, NamedConstraint, PiiColumnMeta, PiiTier, SyncClass,
    validate_pg18_compat, validate_sqlite_text_json_only,
};

/// Errors emitted when validating or compiling a [`TableSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SchemaGenError {
    /// Table definition violates a structural or parity invariant.
    #[error("invalid TableSpec `{table}`: {detail}")]
    InvalidTableSpec {
        /// Canonical table name.
        table: String,
        /// Human-readable invariant failure detail.
        detail: String,
    },
}

/// Canonical domain-safe logical column types mapped 1:1 across PG and SQLite 3.54 STRICT (`T01..T14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalType {
    /// Prefixed Crockford Base32 ULID (`30..=31` chars, `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`).
    PrefixedUlid,
    /// Signed 64-bit ISO 4217 minor units (`BIGINT` / `INTEGER`, 0 float/real).
    MoneyMinorI64,
    /// Fixed `10^6` micro-scaled quantity (`BIGINT` / `INTEGER`).
    QtyMicroI64,
    /// Fixed `10^11` exact quantity (`NUMERIC(28, 0)` in PG / canonical decimal `TEXT` in SQLite).
    QtyScaled11,
    /// ISO-8601 calendar date `'YYYY-MM-DD'` (`axioma.is_valid_iso_date` / `date(col,'+0 days') IS col`).
    BusinessDate,
    /// Unix epoch milliseconds (`BIGINT` / `INTEGER`).
    UnixEpochMsI64,
    /// Boolean flag (`BOOLEAN` in PG / `INTEGER CHECK (col IN (0, 1))` in SQLite).
    BoolFlag,
    /// Cryptographically signed RFC 8785 JCS JSON text (`TEXT COLLATE "C"` / `json_valid(col) = 1`).
    SignedJcsText,
    /// Indexed JSON document (`JSONB` in PG / `TEXT CHECK (json_valid(col) = 1)` in SQLite).
    SearchableJson,
    /// Byte-order canonical text (`TEXT COLLATE "C"` in PG / `TEXT COLLATE BINARY` in SQLite).
    CanonicalText,
    /// Raw binary digest or ciphertext (`BYTEA` / `BLOB`).
    DigestBlob,
    /// PostgreSQL full transaction identifier, or the standalone sequence as text.
    SnapshotXid,
}

/// Mutability and trigger enforcement policy compiled symmetrically to PG and SQLite STRICT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutabilityPolicy {
    /// Absolute append-only WORM (`BEFORE UPDATE OR DELETE` + `BEFORE TRUNCATE` in PG; `BEFORE UPDATE/DELETE` in SQLite).
    AppendOnlyWorm,
    /// Generic WORM header with deferred FK to a seal table (replaces accounting-specific `LedgerSealedHeader`).
    DeferredSealHeader {
        /// Target seal table name (e.g. `"fin_entry_seal"`).
        seal_table: &'static str,
        /// Ordered local columns referencing the seal table primary key (e.g. `&["org_id", "seal_entry_id"]`).
        key_columns: &'static [&'static str],
    },
    /// Legacy compatibility variant kept until downstream store adapters migrate to
    /// [`Self::DeferredSealHeader`]. Never emitted by `aifina-schema-gen` baseline specs.
    LedgerSealedHeader,
    /// Sentinel-free bitemporal slice `[valid_from, valid_to)` allowing only `NULL -> (superseded_by_id, superseded_at)`.
    TemporalSupersedeOnly {
        /// Scope grouping key column(s) (e.g. `"account_id"`, `"jurisdiction_code, pack_family"`).
        scope_key_col: &'static str,
        /// Inclusive slice start column (`BusinessDate` or `UnixEpochMsI64`).
        valid_from_col: &'static str,
        /// Exclusive nullable slice end column (`BusinessDate` or `UnixEpochMsI64`).
        valid_to_col: &'static str,
    },
    /// Standard mutable table (drafts, queues, mutable catalogs).
    MutableTenant {
        /// Whether `axioma_app` is permitted to execute `DELETE` under RLS.
        allow_delete: bool,
    },
}

impl MutabilityPolicy {
    /// Canonical `fin_entry_seal` deferred-seal header policy.
    #[must_use]
    pub const fn fin_entry_seal_header() -> Self {
        Self::DeferredSealHeader {
            seal_table: "fin_entry_seal",
            key_columns: &["org_id", "seal_entry_id"],
        }
    }

    /// Returns `true` for append-only WORM policies (including deferred-seal headers).
    #[must_use]
    pub const fn is_append_only(self) -> bool {
        matches!(
            self,
            Self::AppendOnlyWorm | Self::DeferredSealHeader { .. } | Self::LedgerSealedHeader
        )
    }
}

/// Row-Level Security configuration compiled strictly into `axg_*` policies (0 hand-written policies).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RlsConfig {
    /// True for strictly tenant-scoped tables (paired `ENABLE + FORCE RLS`).
    pub tenant_scoped: bool,
    /// Tenant or org key column (`"org_id"` for L2 tables, `"id"` for `core_organization`, `"tenant_id"` for L1 sync/CAS).
    pub org_column: &'static str,
    /// Optional direction scope column for InitPlan array predicate (`direction_id` or `id`).
    pub direction_column: Option<&'static str>,
    /// Optional vertical sensitivity column (`is_sensitive` or `is_sensitive_entry`).
    pub sensitive_column: Option<&'static str>,
    /// Whether sandbox sessions (`axioma.sandbox = 'true'`) may write (TRUE only for `cst_record`/Studio).
    pub allow_in_sandbox: bool,
    /// Shared nullable-org catalogs (`org_id IS NULL` global reads, non-null own `org_id` writes).
    pub shared_nullable_org: bool,
    /// When `true`, `FORCE RLS` predicates use InitPlan `(SELECT axioma.current_tenant_id())` on `org_column`.
    pub tenant_account_scoped: bool,
}

impl RlsConfig {
    /// Standard L2 organization-scoped table keyed on `org_id`.
    #[must_use]
    pub const fn tenant() -> Self {
        Self {
            tenant_scoped: true,
            org_column: "org_id",
            direction_column: None,
            sensitive_column: None,
            allow_in_sandbox: false,
            shared_nullable_org: false,
            tenant_account_scoped: false,
        }
    }

    /// L1 tenant-account-scoped table keyed on `tenant_id` (`FORCE RLS` + InitPlan `axioma.current_tenant_id()`).
    #[must_use]
    pub const fn tenant_account() -> Self {
        Self {
            tenant_scoped: true,
            org_column: "tenant_id",
            direction_column: None,
            sensitive_column: None,
            allow_in_sandbox: false,
            shared_nullable_org: false,
            tenant_account_scoped: true,
        }
    }

    /// Global read-only catalog (`GRANT SELECT` only to `axioma_app` and `axioma_ledger_guard`).
    #[must_use]
    pub const fn global_catalog() -> Self {
        Self {
            tenant_scoped: false,
            org_column: "org_id",
            direction_column: None,
            sensitive_column: None,
            allow_in_sandbox: false,
            shared_nullable_org: false,
            tenant_account_scoped: false,
        }
    }

    /// Shared nullable-org catalog (`org_id IS NULL` global rows + own tenant rows under `FORCE RLS`).
    #[must_use]
    pub const fn shared_nullable_org() -> Self {
        Self {
            tenant_scoped: false,
            org_column: "org_id",
            direction_column: None,
            sensitive_column: None,
            allow_in_sandbox: false,
            shared_nullable_org: true,
            tenant_account_scoped: false,
        }
    }
}

/// Declarative column specification inside a [`TableSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnSpec {
    /// Column SQL identifier.
    pub name: &'static str,
    /// Domain-safe logical type.
    pub ty: LogicalType,
    /// Whether `NULL` is permitted.
    pub nullable: bool,
    /// Optional extra SQL `CHECK (...)` predicate (dialect-neutral).
    pub extra_check: Option<&'static str>,
    /// Optional PostgreSQL `DEFAULT ...` expression.
    pub default_pg: Option<&'static str>,
    /// Optional SQLite `DEFAULT ...` expression.
    pub default_sqlite: Option<&'static str>,
    /// Optional `#[pii]` metadata activating 3-Tier HR PII Vault schema checks (`dek_version` / `pii_bidx`).
    pub pii: Option<PiiColumnMeta>,
    /// Optional column semantic hint (`SearchNorm`, `UnknownFieldsJson`, `FxRateNumeric`).
    pub semantic: Option<ColumnSemantic>,
}

impl ColumnSpec {
    /// Constructs a `NOT NULL` column without extra check.
    #[must_use]
    pub const fn not_null(name: &'static str, ty: LogicalType) -> Self {
        Self {
            name,
            ty,
            nullable: false,
            extra_check: None,
            default_pg: None,
            default_sqlite: None,
            pii: None,
            semantic: None,
        }
    }

    /// Constructs a nullable column without extra check.
    #[must_use]
    pub const fn nullable(name: &'static str, ty: LogicalType) -> Self {
        Self {
            name,
            ty,
            nullable: true,
            extra_check: None,
            default_pg: None,
            default_sqlite: None,
            pii: None,
            semantic: None,
        }
    }

    /// Attaches an extra SQL `CHECK` predicate to this column.
    #[must_use]
    pub const fn with_check(mut self, check: &'static str) -> Self {
        self.extra_check = Some(check);
        self
    }

    /// Attaches dialect-specific constant `DEFAULT` expressions to this column.
    #[must_use]
    pub const fn with_default(mut self, pg: &'static str, sqlite: &'static str) -> Self {
        self.default_pg = Some(pg);
        self.default_sqlite = Some(sqlite);
        self
    }

    /// Marks this column as `#[pii]` under the 3-Tier HR PII Vault (`dek_version` + optional `pii_bidx`).
    #[must_use]
    pub const fn with_pii(mut self, tier: PiiTier, blind_index_col: Option<&'static str>) -> Self {
        self.pii = Some(PiiColumnMeta {
            tier,
            blind_index_col,
        });
        self
    }

    /// Canonical Unicode NFC + case-fold `search_norm TEXT` column for PG/SQLite search parity.
    #[must_use]
    pub const fn search_norm() -> Self {
        let mut col =
            Self::not_null("search_norm", LogicalType::CanonicalText).with_default("''", "''");
        col.semantic = Some(ColumnSemantic::SearchNorm);
        col
    }

    /// Canonical N-2 Expand-Contract `_unknown_fields TEXT` column (text-only JSON object).
    #[must_use]
    pub const fn unknown_fields() -> Self {
        let mut col = Self::not_null("_unknown_fields", LogicalType::SignedJcsText)
            .with_default("'{}'", "'{}'");
        col.semantic = Some(ColumnSemantic::UnknownFieldsJson);
        col
    }

    /// Exact FX rate column (`NUMERIC(20, 10)` on PG, canonical decimal `TEXT` on SQLite STRICT).
    #[must_use]
    pub const fn fx_rate_numeric(name: &'static str) -> Self {
        let mut col = Self::not_null(name, LogicalType::CanonicalText);
        col.semantic = Some(ColumnSemantic::FxRateNumeric);
        col
    }

    /// Canonical soft-delete tombstone column (`is_deleted`) replacing forbidden `ON DELETE CASCADE`.
    #[must_use]
    pub const fn soft_delete_tombstone() -> Self {
        Self::not_null("is_deleted", LogicalType::BoolFlag).with_default("FALSE", "0")
    }

    /// Per-row `dek_version` column required on tables storing `#[pii]` envelope-encrypted payloads.
    #[must_use]
    pub const fn dek_version() -> Self {
        Self::not_null("dek_version", LogicalType::UnixEpochMsI64)
            .with_default("1", "1")
            .with_check("dek_version >= 1")
    }

    /// Blind-index column (`HMAC-SHA256` hex) enabling exact search without decrypting `#[pii]` payloads.
    #[must_use]
    pub const fn pii_bidx(name: &'static str) -> Self {
        Self::nullable(name, LogicalType::CanonicalText)
    }
}

/// Declarative index specification emitted identically across PG and SQLite 3.54 STRICT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexSpec {
    /// Index identifier.
    pub name: &'static str,
    /// Ordered index columns.
    pub columns: Vec<&'static str>,
    /// Whether this index enforces uniqueness.
    pub unique: bool,
    /// Optional partial index `WHERE` predicate (`T10`).
    pub where_clause: Option<&'static str>,
}

/// Single-source table specification compiled into PG (`Pg18Compat`) and SQLite 3.54 STRICT migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSpec {
    /// Target PG schema (typically `"public"`).
    pub schema: &'static str,
    /// Canonical table name.
    pub name: &'static str,
    /// Ordered columns.
    pub columns: Vec<ColumnSpec>,
    /// Primary key column list.
    pub primary_key: Vec<&'static str>,
    /// Mutability / WORM / temporal policy.
    pub mutability: MutabilityPolicy,
    /// Paired `FORCE RLS` configuration.
    pub rls: RlsConfig,
    /// Secondary and partial unique indexes (`T10`).
    pub indexes: Vec<IndexSpec>,
    /// Mandatory replication/sync classification (`A` / `B` / `C` / `D`).
    pub sync_class: SyncClass,
    /// Target dialect scope (`DualDb`, `PostgresOnly`, `SqliteOnly`).
    pub dialect_scope: DialectScope,
    /// Explicit named table-level constraints (`CONSTRAINT <name> ...`).
    pub constraints: Vec<NamedConstraint>,
}

impl TableSpec {
    /// Overrides the [`SyncClass`] on this table specification.
    #[must_use]
    pub const fn with_sync_class(mut self, sync_class: SyncClass) -> Self {
        self.sync_class = sync_class;
        self
    }

    /// Overrides the [`DialectScope`] on this table specification.
    #[must_use]
    pub const fn with_dialect_scope(mut self, dialect_scope: DialectScope) -> Self {
        self.dialect_scope = dialect_scope;
        self
    }

    /// Appends an explicitly named table-level constraint.
    #[must_use]
    pub fn with_constraint(mut self, constraint: NamedConstraint) -> Self {
        self.constraints.push(constraint);
        self
    }

    /// Returns all columns annotated with `#[pii]` metadata on this table.
    pub fn pii_columns(&self) -> impl Iterator<Item = (&'static str, PiiColumnMeta)> + '_ {
        self.columns
            .iter()
            .filter_map(|c| c.pii.map(|meta| (c.name, meta)))
    }
}

pub(crate) const fn req(name: &'static str, ty: LogicalType) -> ColumnSpec {
    ColumnSpec::not_null(name, ty)
}

pub(crate) const fn opt(name: &'static str, ty: LogicalType) -> ColumnSpec {
    ColumnSpec::nullable(name, ty)
}

pub(crate) const fn currency_code_with_default(default_sql: &'static str) -> ColumnSpec {
    req("currency_code", LogicalType::CanonicalText)
        .with_default(default_sql, default_sql)
        .with_check("length(currency_code) = 3")
}

pub(crate) fn index(
    name: &'static str,
    columns: Vec<&'static str>,
    unique: bool,
    where_clause: Option<&'static str>,
) -> IndexSpec {
    IndexSpec {
        name,
        columns,
        unique,
        where_clause,
    }
}

pub(crate) fn uq(name: &'static str, columns: Vec<&'static str>) -> IndexSpec {
    index(name, columns, true, None)
}

pub(crate) fn ix(name: &'static str, columns: Vec<&'static str>) -> IndexSpec {
    index(name, columns, false, None)
}

pub(crate) fn uqw(
    name: &'static str,
    columns: Vec<&'static str>,
    where_clause: &'static str,
) -> IndexSpec {
    index(name, columns, true, Some(where_clause))
}

pub(crate) fn tbl(
    name: &'static str,
    fields: Vec<ColumnSpec>,
    mutability: MutabilityPolicy,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut columns = vec![
        req("id", LogicalType::PrefixedUlid),
        req("org_id", LogicalType::PrefixedUlid),
    ];
    columns.extend(fields);
    let rls = RlsConfig::tenant();
    TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: vec!["org_id", "id"],
        mutability,
        rls,
        indexes,
        sync_class: SyncClass::infer_for_baseline(name, mutability, rls),
        dialect_scope: DialectScope::DualDb,
        constraints: vec![],
    }
}

/// Single-source compiler turning [`TableSpec`] definitions into PG (`Pg18Compat`) and SQLite STRICT SQL.
pub struct DualDbDdlCompiler;
