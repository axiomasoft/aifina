//! Dual-DB payroll statutory reporting ledger (`pay_eio_imputed_mrot_ledger`).

use super::*;

#[cfg(test)]
mod smoke;

pub(super) const NAMES: [&str; 1] = ["pay_eio_imputed_mrot_ledger"];

pub(super) fn tables() -> [TableSpec; 1] {
    [TableSpec {
        schema: "public",
        name: NAMES[0],
        columns: vec![
            col("org_id", Id),
            col("id", Id),
            col("person_id", Id),
            col("direction_id", Id),
            col("is_sensitive", Bool)
                .with_default("TRUE", "1")
                .with_check("is_sensitive"),
            col("for_period_month", Text).with_check("length(for_period_month) = 7"),
            col("currency", Text).with_check("length(currency) = 3"),
            col("active_days", Int).with_check("active_days > 0"),
            col("month_days", Int).with_check("month_days > 0"),
            col("imputed_base_minor", Minor).with_check("imputed_base_minor >= 0"),
            col("contrib_minor", Minor).with_check("contrib_minor >= 0"),
            col("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::AppendOnlyWorm,
        rls: RlsConfig {
            direction_column: Some("direction_id"),
            sensitive_column: Some("is_sensitive"),
            ..RlsConfig::tenant()
        },
        indexes: vec![IndexSpec {
            name: "pay_eio_imputed_mrot_person_month_uq",
            columns: vec!["org_id", "person_id", "for_period_month"],
            unique: true,
            where_clause: None,
        }],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }]
}

pub(super) fn foreign_keys(name: &str) -> &'static str {
    if name == NAMES[0] {
        concat!(
            ",\n    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT"
        )
    } else {
        ""
    }
}

pub(super) fn table_checks(name: &str) -> &'static str {
    if name == NAMES[0] {
        ",\n    CHECK (active_days <= month_days)"
    } else {
        ""
    }
}
