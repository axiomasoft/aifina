//! Shared Data Plane Chart of Accounts & `BLAKE3` dimension set manifest for PG 19 and SQLite STRICT.

use crate::{ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy, RlsConfig, TableSpec};
use MutabilityPolicy::{AppendOnlyWorm as Worm, MutableTenant};
use T::{
    BoolFlag as Bool, CanonicalText as Text, PrefixedUlid as Id, SignedJcsText as Jcs,
    UnixEpochMsI64 as Int,
};

fn col(name: &'static str, ty: T) -> C {
    C::not_null(name, ty)
}

fn opt(name: &'static str, ty: T) -> C {
    C::nullable(name, ty)
}

/// Extends baseline SDK table specs with P3.2 CoA `book_scope`, version policy columns,
/// `fin_coa_profile`, `fin_dimension_set`, `fin_dimension_set_entry`, and `fin_journal_line`
/// hot-slot/open-item/dimension-set columns.
pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    if let Some(acc) = specs.iter_mut().find(|t| t.name == "fin_account") {
        acc.columns.push(
            col("book_scope", Text)
                .with_default("'RSBU'", "'RSBU'")
                .with_check("book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED')"),
        );
        acc.indexes = vec![
            IndexSpec {
                name: "fin_account_org_book_code_uq",
                columns: vec!["org_id", "book_scope", "code"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "fin_account_org_id_code_uq",
                columns: vec!["org_id", "id", "code"],
                unique: true,
                where_clause: None,
            },
        ];
    }

    if let Some(av) = specs.iter_mut().find(|t| t.name == "fin_account_version") {
        if let Some(kind_col) = av.columns.iter_mut().find(|c| c.name == "account_kind") {
            kind_col.extra_check = Some(
                "account_kind IN ('active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge')",
            );
        }
        av.columns.extend([
            col("disallow_negative_balance", Bool).with_default("FALSE", "0"),
            col("is_tax_tracked_nu", Bool).with_default("FALSE", "0"),
            col("fx_reval_mode", Text)
                .with_default("'none'", "'none'")
                .with_check(
                    "fx_reval_mode IN ('none', 'monetary_spot', 'monetary_deferred_nu', 'contract_driven', 'net_foreign_investment', 'non_monetary_historical')",
                ),
            col("pbu18_category", Text).with_default("'excluded'", "'excluded'"),
            col("subkonto_schema", Jcs).with_default("'{}'", "'{}'"),
            col("reporting_role", Text)
                .with_default("'none'", "'none'")
                .with_check(
                    "reporting_role IN ('none', 'receivable_asset', 'receivable_vat_contra', 'payable_liability', 'payable_vat_contra')",
                ),
        ]);
    }

    let coa_profile = TableSpec {
        schema: "public",
        name: "fin_coa_profile",
        columns: vec![
            col("org_id", Id),
            col("profile_id", Text),
            col("book_scope", Text)
                .with_check("book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED')"),
            col("profile_version", Int).with_check("profile_version >= 1"),
            col("profile_sha256", Text),
            col("installed_at", Int),
            col("updated_at", Int),
        ],
        primary_key: vec!["org_id", "profile_id"],
        mutability: MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let dim_set = TableSpec {
        schema: "public",
        name: "fin_dimension_set",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("created_at", Int),
            col("canonical_blake3_hex", Text),
            col("dims_jcs", Jcs),
            col("dim_count", Int).with_check("dim_count BETWEEN 1 AND 16"),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Worm,
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "fin_dimension_set_org_blake3_uq",
            columns: vec!["org_id", "canonical_blake3_hex"],
            unique: true,
            where_clause: None,
        }],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let dim_entry = TableSpec {
        schema: "public",
        name: "fin_dimension_set_entry",
        columns: vec![
            col("org_id", Id),
            col("dimension_set_id", Id),
            col("dim_type_code", Text).with_check(
                "dim_type_code IN ('ITEM', 'WAREHOUSE', 'COST_LOT', 'FA_ASSET', 'LEASE_CONTRACT', 'MP_CABINET', 'CST_OBJECT', 'TAX_OBLIGATION', 'IGK_REF')",
            ),
            col("target_ulid", Id),
        ],
        primary_key: vec!["org_id", "dimension_set_id", "dim_type_code"],
        mutability: Worm,
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "fin_dim_entry_reverse_lookup_idx",
            columns: vec!["org_id", "dim_type_code", "target_ulid", "dimension_set_id"],
            unique: false,
            where_clause: None,
        }],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    if let Some(line) = specs.iter_mut().find(|t| t.name == "fin_journal_line") {
        line.columns.extend([
            opt("contract_id", Id),
            opt("dimension_set_id", Id),
            opt("open_item_id", Id),
        ]);
    }

    // Insert new CoA/dimension tables immediately before `fin_journal_line` so FKs resolve cleanly.
    let insert_pos = specs
        .iter()
        .position(|t| t.name == "fin_journal_line")
        .unwrap_or(specs.len());
    specs.splice(insert_pos..insert_pos, [coa_profile, dim_set, dim_entry]);
}

/// Composite tenant-scoped foreign keys for CoA & dimension tables (`ON DELETE RESTRICT`).
pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "fin_dimension_set_entry" => {
            ",\n    FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT"
        }
        "fin_journal_line" => concat!(
            ",\n    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, article_id) REFERENCES ref_article (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT"
        ),
        _ => "",
    }
}

/// PostgreSQL-specific table CHECK constraints for CoA & dimension tables.
pub(crate) fn pg_table_checks(table: &str) -> &'static str {
    match table {
        "fin_account_version" => {
            ",\n    CONSTRAINT chk_fin_account_version_bridge_000ob CHECK ((account_kind = 'off_balance_bridge' AND code = '000.OB' AND account_class = 'off_balance' AND is_postable = TRUE) OR (account_kind <> 'off_balance_bridge' AND code <> '000.OB'))"
        }
        "fin_dimension_set" => {
            ",\n    CONSTRAINT chk_fin_dimension_set_blake3_hex CHECK (canonical_blake3_hex ~ '^[0-9a-f]{64}$')"
        }
        "fin_coa_profile" => {
            ",\n    CONSTRAINT chk_fin_coa_profile_sha256_hex CHECK (profile_sha256 ~ '^[0-9a-f]{64}$')"
        }
        _ => "",
    }
}

/// SQLite-specific table CHECK constraints for CoA & dimension tables.
pub(crate) fn sqlite_table_checks(table: &str) -> &'static str {
    match table {
        "fin_account_version" => {
            ",\n    CHECK ((account_kind = 'off_balance_bridge' AND code = '000.OB' AND account_class = 'off_balance' AND is_postable = 1) OR (account_kind <> 'off_balance_bridge' AND code <> '000.OB'))"
        }
        "fin_dimension_set" => {
            ",\n    CHECK (length(canonical_blake3_hex) = 64 AND canonical_blake3_hex NOT GLOB '*[^0-9a-f]*')"
        }
        "fin_coa_profile" => {
            ",\n    CHECK (length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*')"
        }
        _ => "",
    }
}

/// Tables materialized by the CoA & dimensions Data Plane upgrade.
#[must_use]
pub fn is_coa_dimensions_table(name: &str) -> bool {
    matches!(
        name,
        "fin_coa_profile" | "fin_dimension_set" | "fin_dimension_set_entry"
    )
}
