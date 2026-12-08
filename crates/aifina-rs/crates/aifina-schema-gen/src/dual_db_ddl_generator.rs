//! Single-Source Dual-DB DDL compiler (`PostgreSQL 19.0` <-> `SQLite 3.54+ STRICT`).
//!
//! Implements the normative type mapping and `T01..T14` dialect-parity guarantees from
//! `plan/specs/ddl/00-conventions-types-triggers-and-rls-templates.md` and Material #23 §2.1.

use thiserror::Error;

use crate::rls_compiler::compile_pg19_rls_block;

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

    /// Column declaration used for installation and additive upgrades.
    pub fn pg19_column(c: &ColumnSpec) -> String {
        let (ty_sql, auto_chk) = match c.ty {
            LogicalType::PrefixedUlid => (
                r#"TEXT COLLATE "C""#,
                Some(format!(
                    "{} ~ '^[a-z]{{3,4}}_[0-7][0-9A-HJKMNP-TV-Z]{{25}}$'",
                    c.name
                )),
            ),
            LogicalType::MoneyMinorI64 | LogicalType::QtyMicroI64 | LogicalType::UnixEpochMsI64 => {
                ("BIGINT", None)
            }
            LogicalType::QtyScaled11 => ("NUMERIC(28, 0)", None),
            LogicalType::BusinessDate => (
                r#"TEXT COLLATE "C""#,
                Some(format!("axioma.is_valid_iso_date({})", c.name)),
            ),
            LogicalType::BoolFlag => ("BOOLEAN", None),
            LogicalType::SignedJcsText => (
                r#"TEXT COLLATE "C""#,
                Some(format!("({}::jsonb IS NOT NULL)", c.name)),
            ),
            LogicalType::SearchableJson => ("JSONB", None),
            LogicalType::CanonicalText => (r#"TEXT COLLATE "C""#, None),
            LogicalType::DigestBlob => ("BYTEA", None),
            LogicalType::SnapshotXid => ("xid8", None),
        };
        let null_sql = if c.nullable { "" } else { " NOT NULL" };
        let mut checks = Vec::new();
        if let Some(ch) = auto_chk {
            if c.nullable {
                checks.push(format!("({} IS NULL OR ({ch}))", c.name));
            } else {
                checks.push(ch);
            }
        }
        if let Some(ex) = c.extra_check {
            checks.push(ex.to_owned());
        }
        let chk_sql = if checks.is_empty() {
            String::new()
        } else {
            format!(" CHECK ({})", checks.join(" AND "))
        };
        let def_sql = c
            .default_pg
            .map_or(String::new(), |d| format!(" DEFAULT {d}"));
        format!("{} {}{}{}{}", c.name, ty_sql, null_sql, def_sql, chk_sql)
    }

    /// Column declaration used for installation and additive upgrades.
    pub fn sqlite_strict_column(c: &ColumnSpec) -> String {
        let (ty_sql, collate_sql, auto_chk) = match c.ty {
            LogicalType::PrefixedUlid => (
                "TEXT",
                " COLLATE BINARY",
                Some(format!("length({}) BETWEEN 30 AND 31", c.name)),
            ),
            LogicalType::MoneyMinorI64 | LogicalType::QtyMicroI64 | LogicalType::UnixEpochMsI64 => {
                ("INTEGER", "", None)
            }
            LogicalType::QtyScaled11 => (
                "TEXT",
                " COLLATE BINARY",
                Some(format!(
                    "instr(hex({0}), '00') = 0 AND length(CAST({0} AS BLOB)) = length({0}) AND ({0} = '0' OR (length({0}) BETWEEN 1 AND 28 AND substr({0}, 1, 1) BETWEEN '1' AND '9' AND {0} NOT GLOB '*[^0-9]*') OR (length({0}) BETWEEN 2 AND 29 AND substr({0}, 1, 1) = '-' AND substr({0}, 2, 1) BETWEEN '1' AND '9' AND substr({0}, 2) NOT GLOB '*[^0-9]*'))",
                    c.name
                )),
            ),
            LogicalType::BusinessDate => (
                "TEXT",
                " COLLATE BINARY",
                Some(format!(
                    "length({0}) = 10 AND date({0}, '+0 days') IS {0}",
                    c.name
                )),
            ),
            LogicalType::BoolFlag => ("INTEGER", "", Some(format!("{} IN (0, 1)", c.name))),
            LogicalType::SignedJcsText | LogicalType::SearchableJson => (
                "TEXT",
                "",
                // RFC 8259 text check (`json_valid(col) = 1`; NEVER flag 8 which expects binary JSONB!)
                Some(format!("json_valid({}) = 1", c.name)),
            ),
            LogicalType::CanonicalText => ("TEXT", " COLLATE BINARY", None),
            LogicalType::DigestBlob => ("BLOB", "", None),
            LogicalType::SnapshotXid => ("TEXT", "", None),
        };
        let null_sql = if c.nullable { "" } else { " NOT NULL" };
        let mut checks = Vec::new();
        if let Some(ch) = auto_chk {
            if c.nullable {
                checks.push(format!("({} IS NULL OR ({ch}))", c.name));
            } else {
                checks.push(ch);
            }
        }
        if let Some(ex) = c.extra_check {
            checks.push(ex.to_owned());
        }
        let chk_sql = if checks.is_empty() {
            String::new()
        } else {
            format!(" CHECK ({})", checks.join(" AND "))
        };
        let def_sql = c
            .default_sqlite
            .map_or(String::new(), |d| format!(" DEFAULT {d}"));
        format!(
            "{} {}{}{}{}{}",
            c.name, ty_sql, null_sql, collate_sql, def_sql, chk_sql
        )
    }

    /// Compiles a single [`TableSpec`] into deterministic PostgreSQL 19.0 DDL, Paired `FORCE RLS`,
    /// indexes, and WORM / temporal triggers.
    pub fn compile_pg19(t: &TableSpec) -> Result<String, SchemaGenError> {
        Self::validate(t)?;
        let mut out = format!("CREATE TABLE IF NOT EXISTS {}.{} (\n", t.schema, t.name);

        for c in &t.columns {
            out.push_str(&format!("    {},\n", Self::pg19_column(c)));
        }

        out.push_str(&format!("    PRIMARY KEY ({})", t.primary_key.join(", ")));
        out.push_str(crate::metadata_tables::foreign_keys(t.name));
        out.push_str(crate::universal_journal_tables::references(t.name));
        out.push_str(crate::period_tables::constraints(t.name));
        out.push_str(crate::coa_dimensions_tables::foreign_keys(t.name));
        out.push_str(crate::coa_dimensions_tables::pg_table_checks(t.name));
        out.push_str(crate::settlement_tables::foreign_keys(t.name));
        out.push_str(crate::settlement_tables::table_checks(t.name));
        out.push_str(crate::fx_revaluation_tables::foreign_keys(t.name));
        out.push_str(crate::fx_revaluation_tables::table_checks(t.name));
        out.push_str(crate::month_close_tables::foreign_keys(t.name));
        out.push_str(crate::month_close_tables::pg_table_checks(t.name));
        out.push_str(crate::payroll_tables::foreign_keys(t.name));
        out.push_str(crate::payroll_tables::table_checks(t.name));
        out.push_str(crate::tax_tables::constraints(t));
        out.push_str(crate::ru_vat_tables::foreign_keys(t.name));
        out.push_str(crate::ru_vat_tables::pg_table_checks(t.name));

        if let MutabilityPolicy::LedgerSealedHeader = t.mutability {
            out.push_str(&format!(
                ",\n    CONSTRAINT chk_{n}_seal_self CHECK (seal_entry_id = id),\
                 \n    CONSTRAINT fk_fin_entry_seal FOREIGN KEY (org_id, seal_entry_id) \
                 REFERENCES public.fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
                n = t.name
            ));
        }

        if let MutabilityPolicy::TemporalSupersedeOnly {
            scope_key_col,
            valid_from_col,
            valid_to_col,
        } = t.mutability
        {
            let is_business_date = t
                .columns
                .iter()
                .find(|c| c.name == valid_from_col)
                .is_some_and(|c| c.ty == LogicalType::BusinessDate);
            let range_expr = if is_business_date {
                format!(
                    "daterange(axioma.parse_iso_date({valid_from_col}), axioma.parse_iso_date({valid_to_col}), '[)')"
                )
            } else {
                format!("int8range({valid_from_col}, {valid_to_col}, '[)')")
            };
            let scope_gist_terms = scope_key_col
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|c| format!("{c} WITH ="))
                .collect::<Vec<_>>()
                .join(", ");

            if t.rls.tenant_scoped {
                out.push_str(&format!(
                    ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                     \n    CHECK ({vt} IS NULL OR {vt} > {vf}),\
                     \n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES {s}.{n} (org_id, id) DEFERRABLE INITIALLY DEFERRED,\
                     \n    CONSTRAINT excl_{n}_active_slice EXCLUDE USING gist (\
                     org_id WITH =, {scope_gist_terms}, {range_expr} WITH &&) \
                     WHERE (superseded_by_id IS NULL)",
                    s = t.schema,
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                ));
            } else if t.rls.shared_nullable_org {
                out.push_str(&format!(
                    ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                     \n    CHECK ({vt} IS NULL OR {vt} > {vf}),\
                     \n    FOREIGN KEY (superseded_by_id) REFERENCES {s}.{n} (id) DEFERRABLE INITIALLY DEFERRED,\
                     \n    CONSTRAINT excl_{n}_active_slice EXCLUDE USING gist (\
                     COALESCE(org_id, '') WITH =, {scope_gist_terms}, {range_expr} WITH &&) \
                     WHERE (superseded_by_id IS NULL)",
                    s = t.schema,
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                ));
            } else {
                out.push_str(&format!(
                    ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                     \n    CHECK ({vt} IS NULL OR {vt} > {vf}),\
                     \n    FOREIGN KEY (superseded_by_id) REFERENCES {s}.{n} (id) DEFERRABLE INITIALLY DEFERRED,\
                     \n    CONSTRAINT excl_{n}_active_slice EXCLUDE USING gist (\
                     {scope_gist_terms}, {range_expr} WITH &&) \
                     WHERE (superseded_by_id IS NULL)",
                    s = t.schema,
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                ));
            }
        }

        out.push_str("\n);\n");

        if let MutabilityPolicy::LedgerSealedHeader = t.mutability {
            out.push_str(&format!(
                "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid = '{s}.{n}'::regclass AND conname = 'chk_{n}_seal_self') THEN ALTER TABLE {s}.{n} ADD CONSTRAINT chk_{n}_seal_self CHECK (seal_entry_id = id); END IF; END $$;\n",
                s = t.schema,
                n = t.name
            ));
        }

        // Secondary & partial unique indexes (`T10`)
        for idx in &t.indexes {
            let uniq = if idx.unique { "UNIQUE " } else { "" };
            let where_sql = idx
                .where_clause
                .map_or(String::new(), |w| format!(" WHERE ({w})"));
            out.push_str(&format!(
                "CREATE {uniq}INDEX IF NOT EXISTS {idx_name} ON {s}.{n} ({cols}){where_sql};\n",
                idx_name = idx.name,
                s = t.schema,
                n = t.name,
                cols = idx.columns.join(", "),
            ));
        }

        // Ownership + Paired ENABLE + FORCE RLS strictly compiled via rls_compiler (0 hand-written policies)
        out.push_str(&compile_pg19_rls_block(t));

        // WORM / Supersede / TRUNCATE triggers (idempotent DROP IF EXISTS + CREATE)
        match t.mutability {
            MutabilityPolicy::AppendOnlyWorm | MutabilityPolicy::LedgerSealedHeader => {
                out.push_str(&format!(
                    "DROP TRIGGER IF EXISTS trg_worm_{n} ON {s}.{n};\n\
                     CREATE TRIGGER trg_worm_{n} BEFORE UPDATE OR DELETE ON {s}.{n} \
                     FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n\
                     DROP TRIGGER IF EXISTS trg_worm_{n}_stmt ON {s}.{n};\n\
                     CREATE TRIGGER trg_worm_{n}_stmt BEFORE UPDATE OR DELETE ON {s}.{n} \
                     FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n\
                     DROP TRIGGER IF EXISTS trg_worm_{n}_trunc ON {s}.{n};\n\
                     CREATE TRIGGER trg_worm_{n}_trunc BEFORE TRUNCATE ON {s}.{n} \
                     FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
                    s = t.schema,
                    n = t.name
                ));
            }
            MutabilityPolicy::TemporalSupersedeOnly { .. } => {
                out.push_str(&format!(
                    "DROP TRIGGER IF EXISTS trg_{n}_supersede_only ON {s}.{n};\n\
                     CREATE TRIGGER trg_{n}_supersede_only BEFORE UPDATE ON {s}.{n} \
                     FOR EACH ROW EXECUTE FUNCTION axioma.fn_enforce_temporal_supersede_only();\n\
                     DROP TRIGGER IF EXISTS trg_worm_{n}_del ON {s}.{n};\n\
                     CREATE TRIGGER trg_worm_{n}_del BEFORE DELETE ON {s}.{n} \
                     FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n\
                     DROP TRIGGER IF EXISTS trg_worm_{n}_trunc ON {s}.{n};\n\
                     CREATE TRIGGER trg_worm_{n}_trunc BEFORE TRUNCATE ON {s}.{n} \
                     FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
                    s = t.schema,
                    n = t.name
                ));
            }
            MutabilityPolicy::MutableTenant { .. } => {
                out.push_str(&format!(
                    "DROP TRIGGER IF EXISTS trg_worm_{n}_trunc ON {s}.{n};\n\
                     CREATE TRIGGER trg_worm_{n}_trunc BEFORE TRUNCATE ON {s}.{n} \
                     FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
                    s = t.schema,
                    n = t.name
                ));
            }
        }

        // T12 Deferred-Seal Dual-Balance & Post-Seal Append Guards (`DDL 00 §5.1`)
        if t.name == "fin_entry_seal" {
            out.push_str(&format!(
                "DROP TRIGGER IF EXISTS trg_fin_journal_entry_balance_i1 ON {s}.{n};\n\
                 CREATE TRIGGER trg_fin_journal_entry_balance_i1 BEFORE INSERT ON {s}.{n} \
                 FOR EACH ROW EXECUTE FUNCTION axioma.fn_enforce_journal_entry_dual_balance();\n",
                s = t.schema,
                n = t.name
            ));
        } else if t.name == "fin_journal_line" {
            out.push_str(&format!(
                "DROP TRIGGER IF EXISTS trg_fin_line_01_no_post_after_seal ON {s}.{n};\n\
                 CREATE TRIGGER trg_fin_line_01_no_post_after_seal BEFORE INSERT ON {s}.{n} \
                 FOR EACH ROW EXECUTE FUNCTION axioma.fn_forbid_line_append_after_seal();\n",
                s = t.schema,
                n = t.name
            ));
        }

        Ok(out)
    }

    /// Compiles a single [`TableSpec`] into deterministic SQLite 3.54+ `STRICT` DDL, indexes,
    /// `DEFERRABLE INITIALLY DEFERRED` FK parity (`T12`), and WORM / full-column supersede triggers.
    pub fn compile_sqlite_strict(t: &TableSpec) -> Result<String, SchemaGenError> {
        Self::validate(t)?;
        let mut out = format!("CREATE TABLE IF NOT EXISTS {} (\n", t.name);

        for c in &t.columns {
            out.push_str(&format!("    {},\n", Self::sqlite_strict_column(c)));
        }

        out.push_str(&format!("    PRIMARY KEY ({})", t.primary_key.join(", ")));
        out.push_str(crate::metadata_tables::foreign_keys(t.name));
        out.push_str(crate::universal_journal_tables::references(t.name));
        out.push_str(crate::period_tables::constraints(t.name));
        out.push_str(crate::coa_dimensions_tables::foreign_keys(t.name));
        out.push_str(crate::coa_dimensions_tables::sqlite_table_checks(t.name));
        out.push_str(crate::settlement_tables::foreign_keys(t.name));
        out.push_str(crate::settlement_tables::sqlite_extra_foreign_keys(t.name));
        out.push_str(crate::settlement_tables::table_checks(t.name));
        out.push_str(crate::fx_revaluation_tables::foreign_keys(t.name));
        out.push_str(crate::fx_revaluation_tables::table_checks(t.name));
        out.push_str(crate::month_close_tables::foreign_keys(t.name));
        out.push_str(crate::month_close_tables::sqlite_table_checks(t.name));
        out.push_str(crate::payroll_tables::foreign_keys(t.name));
        out.push_str(crate::payroll_tables::table_checks(t.name));
        out.push_str(crate::tax_tables::constraints(t));
        out.push_str(crate::ru_vat_tables::foreign_keys(t.name));
        out.push_str(crate::ru_vat_tables::sqlite_table_checks(t.name));

        if let MutabilityPolicy::LedgerSealedHeader = t.mutability {
            out.push_str(
                ",\n    CHECK (seal_entry_id = id),\
                 \n    FOREIGN KEY (org_id, seal_entry_id) \
                 REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
            );
        }

        if let MutabilityPolicy::TemporalSupersedeOnly {
            valid_from_col,
            valid_to_col,
            ..
        } = t.mutability
        {
            if t.rls.tenant_scoped {
                out.push_str(&format!(
                    ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                     \n    CHECK ({vt} IS NULL OR {vt} > {vf}),\
                     \n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES {n} (org_id, id) DEFERRABLE INITIALLY DEFERRED",
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                ));
            } else {
                out.push_str(&format!(
                    ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                     \n    CHECK ({vt} IS NULL OR {vt} > {vf}),\
                     \n    FOREIGN KEY (superseded_by_id) REFERENCES {n} (id) DEFERRABLE INITIALLY DEFERRED",
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                ));
            }
        }

        out.push_str("\n) STRICT;\n");

        // Secondary & partial unique indexes (`T10`)
        for idx in &t.indexes {
            let uniq = if idx.unique { "UNIQUE " } else { "" };
            let where_sql = idx
                .where_clause
                .map_or(String::new(), |w| format!(" WHERE ({w})"));
            out.push_str(&format!(
                "CREATE {uniq}INDEX IF NOT EXISTS {idx_name} ON {n} ({cols}){where_sql};\n",
                idx_name = idx.name,
                n = t.name,
                cols = idx.columns.join(", "),
            ));
        }

        // Parity WORM / full-column temporal supersede triggers (`DDL 00 §5.3-5.4`)
        match t.mutability {
            MutabilityPolicy::AppendOnlyWorm | MutabilityPolicy::LedgerSealedHeader => {
                out.push_str(&format!(
                    "CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_{n}_upd BEFORE UPDATE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n\
                     CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_{n}_del BEFORE DELETE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
                    n = t.name
                ));
            }
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col,
                valid_from_col,
                valid_to_col,
            } => {
                let col_guards: Vec<String> = t
                    .columns
                    .iter()
                    .filter(|c| c.name != "superseded_by_id" && c.name != "superseded_at")
                    .map(|c| format!("NEW.{0} IS NOT OLD.{0}", c.name))
                    .collect();
                let org_match = if t.rls.tenant_scoped {
                    "e.org_id = NEW.org_id AND "
                } else if t.rls.shared_nullable_org {
                    "e.org_id IS NEW.org_id AND "
                } else {
                    ""
                };
                let scope_match = scope_key_col
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|c| format!("e.{c} = NEW.{c}"))
                    .collect::<Vec<_>>()
                    .join(" AND ");
                out.push_str(&format!(
                    "CREATE TRIGGER IF NOT EXISTS trg_sqlite_{n}_no_overlap BEFORE INSERT ON {n} FOR EACH ROW \
                     WHEN NEW.superseded_by_id IS NULL BEGIN \
                       SELECT CASE WHEN EXISTS (\
                         SELECT 1 FROM {n} e \
                         WHERE {org_match}{scope_match} AND e.superseded_by_id IS NULL \
                           AND (e.{vt} IS NULL OR NEW.{vf} < e.{vt}) \
                           AND (NEW.{vt} IS NULL OR e.{vf} < NEW.{vt})\
                       ) THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01') END; END;\n\
                     CREATE TRIGGER IF NOT EXISTS trg_sqlite_{n}_supersede_only BEFORE UPDATE ON {n} FOR EACH ROW \
                     WHEN OLD.superseded_by_id IS NOT NULL OR NEW.superseded_by_id IS NULL \
                       OR NEW.superseded_at IS NULL OR {guards} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN'); END;\n\
                     CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_{n}_del BEFORE DELETE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                    guards = col_guards.join(" OR "),
                ));
            }
            MutabilityPolicy::MutableTenant { .. } => {}
        }

        if t.rls.shared_nullable_org {
            out.push_str(&format!(
                "CREATE TRIGGER IF NOT EXISTS trg_sqlite_shared_global_{n}_upd BEFORE UPDATE ON {n} FOR EACH ROW \
                 WHEN OLD.org_id IS NULL BEGIN SELECT RAISE(ABORT, 'ERR_SHARED_GLOBAL_ROW_IMMUTABLE'); END;\n\
                 CREATE TRIGGER IF NOT EXISTS trg_sqlite_shared_global_{n}_del BEFORE DELETE ON {n} FOR EACH ROW \
                 WHEN OLD.org_id IS NULL BEGIN SELECT RAISE(ABORT, 'ERR_SHARED_GLOBAL_ROW_IMMUTABLE'); END;\n",
                n = t.name
            ));
        }

        // T12 Parity End-of-Batch Dual-Balance & Post-Seal Append Guards (`DDL 00 §5.1`, `0004.sql`)
        if t.name == "fin_entry_seal" {
            out.push_str(
                "CREATE TRIGGER IF NOT EXISTS trg_sqlite_fin_entry_seal_i1 BEFORE INSERT ON fin_entry_seal FOR EACH ROW \
                 BEGIN \
                   SELECT CASE WHEN NOT EXISTS (\
                     SELECT 1 FROM fin_journal_entry e WHERE e.org_id = NEW.org_id AND e.id = NEW.entry_id\
                   ) THEN RAISE(ABORT, 'ERR_LEDGER_ENTRY_MISSING') END; \
                   SELECT CASE WHEN (\
                     SELECT COUNT(*) FROM fin_journal_line WHERE org_id = NEW.org_id AND entry_id = NEW.entry_id\
                   ) < 2 THEN RAISE(ABORT, 'ERR_LEDGER_MIN_LINES') END; \
                   SELECT CASE WHEN EXISTS (\
                     SELECT 1 FROM fin_journal_line l \
                     LEFT JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id \
                     WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.id IS NULL\
                   ) THEN RAISE(ABORT, 'ERR_ACCOUNT_VERSION_MISSING') END; \
                   SELECT CASE WHEN EXISTS (\
                     SELECT 1 FROM fin_journal_line l \
                     JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id \
                     WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND l.book_code <> e.book_code\
                   ) THEN RAISE(ABORT, 'ERR_LEDGER_BOOK_MISMATCH') END; \
                   SELECT CASE WHEN EXISTS (\
                     SELECT 1 FROM fin_journal_line l \
                     JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id \
                     WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.is_postable = 0\
                   ) THEN RAISE(ABORT, 'SYNTHETIC_ACCOUNT_POSTING') END; \
                   SELECT CASE WHEN EXISTS (\
                     SELECT 1 FROM fin_journal_line WHERE org_id = NEW.org_id AND entry_id = NEW.entry_id AND is_sensitive_entry = 1\
                   ) AND EXISTS (\
                     SELECT 1 FROM fin_journal_line WHERE org_id = NEW.org_id AND entry_id = NEW.entry_id AND is_sensitive_entry = 0\
                   ) THEN RAISE(ABORT, 'ERR_SENSITIVE_ASYMMETRY') END; \
                   SELECT CASE WHEN COALESCE((\
                     SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END) \
                     FROM fin_journal_line l \
                     JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id \
                     WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.account_class = 'balance'\
                   ), 0) <> 0 THEN RAISE(ABORT, 'ERR_I1A_BALANCE_MISMATCH') END; \
                   SELECT CASE WHEN COALESCE((\
                     SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END) \
                     FROM fin_journal_line l \
                     JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id \
                     WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.account_class = 'off_balance'\
                   ), 0) <> 0 THEN RAISE(ABORT, 'ERR_I1B_OFFBALANCE_MISMATCH') END; \
                 END;\n",
            );
        } else if t.name == "fin_journal_line" {
            out.push_str(
                "CREATE TRIGGER IF NOT EXISTS trg_sqlite_fin_line_no_post_after_seal BEFORE INSERT ON fin_journal_line FOR EACH ROW \
                 WHEN EXISTS (SELECT 1 FROM fin_entry_seal s WHERE s.org_id = NEW.org_id AND s.entry_id = NEW.entry_id) \
                 BEGIN SELECT RAISE(ABORT, 'ERR_ENTRY_ALREADY_SEALED'); END;\n",
            );
        }

        Ok(out)
    }
}
