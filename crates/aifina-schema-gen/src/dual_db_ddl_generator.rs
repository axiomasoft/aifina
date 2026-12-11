//! Single-Source Dual-DB DDL compiler (`PostgreSQL 19.0` <-> `SQLite 3.54+ STRICT`).
//!
//! Implements the normative type mapping and `T01..T14` dialect-parity guarantees from
//! `plan/specs/ddl/00-conventions-types-triggers-and-rls-templates.md` and Material #23 §2.1.

use thiserror::Error;

mod postgres;
mod sqlite;

/// Errors emitted when validating or compiling a [`TableSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SchemaGenError {
    /// Table definition violates a structural invariant (e.g. missing composite PK for temporal/sealed FK).
    #[error("invalid TableSpec `{table}`: {detail}")]
    InvalidTableSpec {
        /// Canonical table name.
        table: String,
        /// Human-readable invariant failure detail.
        detail: String,
    },
}

/// Canonical domain-safe logical column types mapped 1:1 across PG 19 and SQLite 3.54 STRICT (`T01..T14`).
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

/// Mutability and trigger enforcement policy compiled symmetrically to PG 19 and SQLite STRICT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutabilityPolicy {
    /// Absolute append-only WORM (`BEFORE UPDATE OR DELETE` + `BEFORE TRUNCATE` in PG 19; `BEFORE UPDATE/DELETE` in SQLite).
    AppendOnlyWorm,
    /// Accounting entry header with deferred FK to `fin_entry_seal (org_id, entry_id)` (`T12`) + WORM.
    LedgerSealedHeader,
    /// Sentinel-free bitemporal slice `[valid_from, valid_to)` allowing only `NULL -> (superseded_by_id, superseded_at)`.
    TemporalSupersedeOnly {
        /// Scope grouping key column (e.g. `"account_id"`, `"party_id"`, `"scope_key"`).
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

/// Row-Level Security configuration compiled strictly into `axg_*` policies (0 hand-written policies).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RlsConfig {
    /// True for strictly tenant-scoped tables (paired `ENABLE + FORCE RLS` via `axioma.install_paired_force_rls`).
    pub tenant_scoped: bool,
    /// Tenant key column (`"org_id"` for standard tables, `"id"` for `core_organization`).
    pub org_column: &'static str,
    /// Optional direction scope column for InitPlan array predicate (`direction_id` or `id`).
    pub direction_column: Option<&'static str>,
    /// Optional vertical sensitivity column (`is_sensitive` or `is_sensitive_entry`).
    pub sensitive_column: Option<&'static str>,
    /// Whether sandbox sessions (`axioma.sandbox = 'true'`) may write (TRUE only for `cst_record`).
    pub allow_in_sandbox: bool,
    /// Shared nullable-org catalogs (`authz_role`, `authz_policy`, `authz_sod_rule`, `ext_field_def`):
    /// reads permit `org_id IS NULL OR org_id = current_org_id()`, writes strictly require non-null own `org_id`.
    pub shared_nullable_org: bool,
}

impl RlsConfig {
    /// Standard tenant-scoped table keyed on `org_id`.
    #[must_use]
    pub const fn tenant() -> Self {
        Self {
            tenant_scoped: true,
            org_column: "org_id",
            direction_column: None,
            sensitive_column: None,
            allow_in_sandbox: false,
            shared_nullable_org: false,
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
}

/// Declarative index specification emitted identically across PG 19 and SQLite 3.54 STRICT.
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

/// Single-source table specification compiled into PG 19 and SQLite 3.54 STRICT migrations.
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
    TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: vec!["org_id", "id"],
        mutability,
        rls: RlsConfig::tenant(),
        indexes,
    }
}

/// Single-source compiler turning [`TableSpec`] definitions into PG 19 and SQLite STRICT SQL.
pub struct DualDbDdlCompiler;

impl DualDbDdlCompiler {
    /// Validates structural invariants before compiling a [`TableSpec`].
    pub fn validate(t: &TableSpec) -> Result<(), SchemaGenError> {
        if t.columns.is_empty() || t.primary_key.is_empty() {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: "table must declare at least one column and primary key".to_owned(),
            });
        }
        let has_col = |name: &str| t.columns.iter().any(|c| c.name == name);
        for pk_col in &t.primary_key {
            if !has_col(pk_col) {
                return Err(SchemaGenError::InvalidTableSpec {
                    table: t.name.to_owned(),
                    detail: format!("primary key column `{pk_col}` missing from columns"),
                });
            }
        }
        if t.rls.tenant_scoped && !has_col(t.rls.org_column) {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: format!("RLS org column `{}` missing from table", t.rls.org_column),
            });
        }
        if t.rls.shared_nullable_org {
            match t.columns.iter().find(|c| c.name == "org_id") {
                Some(col) if col.nullable => {}
                _ => {
                    return Err(SchemaGenError::InvalidTableSpec {
                        table: t.name.to_owned(),
                        detail: "shared_nullable_org requires nullable `org_id` column".to_owned(),
                    });
                }
            }
        }
        if let Some(dir_col) = t.rls.direction_column
            && !has_col(dir_col)
        {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: format!("RLS direction column `{dir_col}` missing from table"),
            });
        }
        if let Some(sens_col) = t.rls.sensitive_column
            && !has_col(sens_col)
        {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: format!("RLS sensitive column `{sens_col}` missing from table"),
            });
        }
        if let MutabilityPolicy::LedgerSealedHeader = t.mutability {
            let seal_col = t.columns.iter().find(|c| c.name == "seal_entry_id");
            if t.primary_key.as_slice() != ["org_id", "id"]
                || !matches!(seal_col, Some(c) if !c.nullable)
            {
                return Err(SchemaGenError::InvalidTableSpec {
                    table: t.name.to_owned(),
                    detail: "LedgerSealedHeader requires PRIMARY KEY (org_id, id) and NOT NULL `seal_entry_id`"
                        .to_owned(),
                });
            }
        }
        if let MutabilityPolicy::TemporalSupersedeOnly {
            scope_key_col,
            valid_from_col,
            valid_to_col,
        } = t.mutability
        {
            let scope_cols: Vec<&str> = scope_key_col
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !has_col("superseded_by_id")
                || !has_col("superseded_at")
                || scope_cols.is_empty()
                || scope_cols.iter().any(|c| !has_col(c))
                || !has_col(valid_from_col)
                || !has_col(valid_to_col)
            {
                return Err(SchemaGenError::InvalidTableSpec {
                    table: t.name.to_owned(),
                    detail: "TemporalSupersedeOnly requires superseded_by_id, superseded_at, scope_key, valid_from, and valid_to columns".to_owned(),
                });
            }
            if t.rls.tenant_scoped && t.primary_key.as_slice() != ["org_id", "id"] {
                return Err(SchemaGenError::InvalidTableSpec {
                    table: t.name.to_owned(),
                    detail: "tenant TemporalSupersedeOnly requires composite PRIMARY KEY (org_id, id) to satisfy DEFERRABLE self-FK without 42830 / foreign key mismatch".to_owned(),
                });
            }
        }
        Ok(())
    }
}
