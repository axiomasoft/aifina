//! `SyncClass`, `DialectScope`, 3-Tier HR PII Vault hooks, named constraints,
//! text-only JSON wire, and `Pg18Compat` SQL parity guards.

use super::namespace::is_valid_sql_ident;
use super::{LogicalType, MutabilityPolicy, RlsConfig, SchemaGenError, TableSpec};

/// Replication durability and conflict-resolution class required on every [`TableSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncClass {
    /// Class A: Append-only sealed ledger and WORM audit records (never mutated in place).
    ClassALedgerWorm,
    /// Class B: Primary business documents and transactional drafts (soft-tombstone sync).
    ClassBDocuments,
    /// Class C: Shared reference catalogs and master data (soft-tombstone sync).
    ClassCMasterData,
    /// Class D: Locally derived projections, caches, or single-engine sync control tables.
    ClassDLocalDerived,
}

impl SyncClass {
    /// Single-letter canonical sync class code (`"A"`, `"B"`, `"C"`, or `"D"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::ClassALedgerWorm => "A",
            Self::ClassBDocuments => "B",
            Self::ClassCMasterData => "C",
            Self::ClassDLocalDerived => "D",
        }
    }

    /// Returns `true` for replicated classes (`A`, `B`, `C`) where `ON DELETE CASCADE` is banned.
    #[must_use]
    pub const fn is_synced(self) -> bool {
        matches!(
            self,
            Self::ClassALedgerWorm | Self::ClassBDocuments | Self::ClassCMasterData
        )
    }

    /// Deterministic default classification for legacy helper constructors.
    #[must_use]
    pub fn infer_for_baseline(name: &str, mutability: MutabilityPolicy, rls: RlsConfig) -> Self {
        if name.starts_with("rpt_")
            || name.starts_with("sync_")
            || name.starts_with("accum_")
            || name.starts_with("mode_")
            || name.starts_with("local_")
            || name.starts_with("cmd_")
            || name == "auth_jti_seen"
        {
            return Self::ClassDLocalDerived;
        }
        if mutability.is_append_only() {
            return Self::ClassALedgerWorm;
        }
        if !rls.tenant_scoped
            || name.starts_with("ref_")
            || name.starts_with("core_")
            || name.starts_with("party_")
            || name.starts_with("cat_")
            || name.starts_with("authz_")
            || name.starts_with("tax_")
            || name.starts_with("regc_")
            || name.starts_with("reg_")
            || name.starts_with("ext_")
            || name.starts_with("studio_")
            || name.starts_with("reghub_")
            || name.starts_with("grp_perimeter")
            || name.starts_with("grp_ownership")
            || name.starts_with("grp_sku")
            || name.starts_with("hr_")
            || name.starts_with("fa_")
            || name.starts_with("fin_account")
            || name.starts_with("fin_coa")
            || name.starts_with("fin_dimension")
            || name.starts_with("fin_fiscal")
            || name.starts_with("fin_accounting_period")
            || name.starts_with("fin_contract_fx")
            || name.starts_with("fin_settlement_account_role")
            || name.starts_with("fin_period_lock")
            || name.starts_with("fin_tax_period_lock")
        {
            return Self::ClassCMasterData;
        }
        Self::ClassBDocuments
    }
}

/// Target engine compilation scope for a [`TableSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DialectScope {
    /// Emitted identically on both PostgreSQL (`Pg18Compat`) and SQLite3MC `STRICT`.
    #[default]
    DualDb,
    /// Server-side PostgreSQL only (e.g. `sync_tenant_seq`, `sync_devices`, `sync_changelog`).
    PostgresOnly,
    /// Desktop/Mobile client-side SQLite3MC `STRICT` only (e.g. `sync_state`, `sync_license_hwm`).
    SqliteOnly,
}

/// Column-level semantic tag overriding or annotating DDL parity without expanding `LogicalType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnSemantic {
    /// Rust-computed Unicode NFC + case-fold `search_norm TEXT` column.
    SearchNorm,
    /// N-2 Expand-Contract `_unknown_fields TEXT` sparse-delta JSON column (text-only wire).
    UnknownFieldsJson,
    /// Fixed `10^-10` FX rate (`NUMERIC(20, 10)` on PG, canonical decimal `TEXT` on SQLite STRICT).
    FxRateNumeric,
}

/// 3-Tier HR PII Vault encryption classification attached to `#[pii]` columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PiiTier {
    /// Tier 2: Envelope-encrypted in Rust memory (`HR_DEK` + `dek_version`) with optional `pii_bidx`.
    Tier2EnvelopeEncrypted,
    /// Tier 3: Strict E2EE where `HR_KEK` never leaves client devices; DB relays opaque `BYTEA`/`BLOB`.
    Tier3StrictE2ee,
}

/// Column-level `#[pii]` metadata enforcing 3-Tier HR PII Vault schema hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PiiColumnMeta {
    /// Vault encryption tier.
    pub tier: PiiTier,
    /// Optional blind-index column on the same table (e.g. `Some("pii_bidx")`).
    pub blind_index_col: Option<&'static str>,
}

/// Explicitly named table-level constraint (`CONSTRAINT <name> <clause>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedConstraint {
    /// Valid lowercase SQL constraint identifier (`^[a-z][a-z0-9_]{1,62}$`).
    pub name: &'static str,
    /// PostgreSQL (`Pg18Compat`) constraint clause (e.g. `FOREIGN KEY (...) REFERENCES ...`).
    pub clause_pg: &'static str,
    /// Optional SQLite clause; `None` reuses `clause_pg`, `Some("")` omits PG-only GiST on SQLite.
    pub clause_sqlite: Option<&'static str>,
}

impl NamedConstraint {
    /// Constructs a named constraint shared verbatim across PostgreSQL and SQLite3MC `STRICT`.
    #[must_use]
    pub const fn dual(name: &'static str, clause: &'static str) -> Self {
        Self {
            name,
            clause_pg: clause,
            clause_sqlite: None,
        }
    }

    /// Constructs a PostgreSQL-only named constraint (e.g. `EXCLUDE USING gist`).
    #[must_use]
    pub const fn pg_only(name: &'static str, clause_pg: &'static str) -> Self {
        Self {
            name,
            clause_pg,
            clause_sqlite: Some(""),
        }
    }

    /// Constructs a named constraint with dialect-specific SQLite clause.
    #[must_use]
    pub const fn dialect(
        name: &'static str,
        clause_pg: &'static str,
        clause_sqlite: &'static str,
    ) -> Self {
        Self {
            name,
            clause_pg,
            clause_sqlite: Some(clause_sqlite),
        }
    }
}

/// Enforces `Pg18Compat` SQL baseline (forbids `FOR PORTION OF` which did not ship in PG 19.0
/// and fails on Postgres Pro 18 / Tantor 18).
pub fn validate_pg18_compat(sql: &str, table: &str) -> Result<(), SchemaGenError> {
    if sql.to_ascii_lowercase().contains("for portion of") {
        return Err(SchemaGenError::InvalidTableSpec {
            table: table.to_owned(),
            detail: "Pg18Compat forbids `FOR PORTION OF`; use btree_gist EXCLUDE USING gist / WITHOUT OVERLAPS + explicit slice splitting".to_owned(),
        });
    }
    Ok(())
}

/// Enforces text-only JSON wire on SQLite3MC `STRICT` (forbids raw binary SQLite `JSONB`).
pub fn validate_sqlite_text_json_only(sql: &str, table: &str) -> Result<(), SchemaGenError> {
    let lower = sql.to_ascii_lowercase();
    if lower.contains("jsonb(")
        || lower.contains(" jsonb")
        || lower.contains("json_valid(") && lower.contains(", 8)")
    {
        return Err(SchemaGenError::InvalidTableSpec {
            table: table.to_owned(),
            detail: "SQLite binary JSONB is forbidden on wire; use RFC 8259 text JSON (`json_valid(col) = 1`)".to_owned(),
        });
    }
    Ok(())
}

/// Enforces `ON DELETE CASCADE` ban on synced tables (`ClassA`, `ClassB`, `ClassC`).
pub fn validate_no_cascade_on_synced(t: &TableSpec, ddl: &str) -> Result<(), SchemaGenError> {
    if t.sync_class.is_synced() && ddl.to_ascii_lowercase().contains("on delete cascade") {
        return Err(SchemaGenError::InvalidTableSpec {
            table: t.name.to_owned(),
            detail: format!(
                "synced table (SyncClass::{}) forbids ON DELETE CASCADE; use soft tombstone `is_deleted`",
                t.sync_class.code()
            ),
        });
    }
    Ok(())
}

/// Validates `SyncClass`, named constraints, and `#[pii]` 3-Tier HR PII Vault hooks on a [`TableSpec`].
pub fn validate_parity_rules(t: &TableSpec) -> Result<(), SchemaGenError> {
    if t.sync_class == SyncClass::ClassALedgerWorm
        && matches!(
            t.mutability,
            MutabilityPolicy::MutableTenant { allow_delete: true }
        )
    {
        return Err(SchemaGenError::InvalidTableSpec {
            table: t.name.to_owned(),
            detail: "SyncClass::ClassALedgerWorm cannot permit physical DELETE".to_owned(),
        });
    }
    for c in &t.constraints {
        if !is_valid_sql_ident(c.name) || c.clause_pg.trim().is_empty() {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: format!("invalid NamedConstraint `{}`", c.name),
            });
        }
        if t.sync_class.is_synced() {
            validate_no_cascade_on_synced(t, c.clause_pg)?;
            if let Some(sq) = c.clause_sqlite {
                validate_no_cascade_on_synced(t, sq)?;
            }
        }
        validate_pg18_compat(c.clause_pg, t.name)?;
        if let Some(sq) = c.clause_sqlite {
            validate_sqlite_text_json_only(sq, t.name)?;
        }
    }
    let has_pii = t.columns.iter().any(|c| c.pii.is_some());
    if has_pii {
        let dek = t.columns.iter().find(|c| c.name == "dek_version");
        if !matches!(
            dek,
            Some(c) if !c.nullable && c.ty == LogicalType::UnixEpochMsI64
        ) {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: "tables with #[pii] columns require NOT NULL integer `dek_version` column"
                    .to_owned(),
            });
        }
        for col in t.columns.iter().filter(|c| c.pii.is_some()) {
            if let Some(meta) = col.pii
                && let Some(bidx) = meta.blind_index_col
                && !t.columns.iter().any(|c| c.name == bidx)
            {
                return Err(SchemaGenError::InvalidTableSpec {
                    table: t.name.to_owned(),
                    detail: format!(
                        "#[pii] column `{}` declares blind index `{bidx}` missing from table",
                        col.name
                    ),
                });
            }
        }
    }
    Ok(())
}
