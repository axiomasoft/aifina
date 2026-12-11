//! Striped report projections and idempotent journal-tail deltas.
use crate::{ColumnSpec, IndexSpec, LogicalType, MutabilityPolicy, RlsConfig, TableSpec};

const ROLLUPS: [(&str, &str); 3] = [
    ("rpt_rollup_account_day", "rpt_account_day_stripe_idx"),
    ("rpt_rollup_analytic_month", "rpt_analytic_month_stripe_idx"),
    ("rpt_rollup_corr_month", "rpt_corr_month_stripe_idx"),
];

fn stripe() -> ColumnSpec {
    ColumnSpec::not_null("stripe", LogicalType::UnixEpochMsI64)
        .with_check("stripe BETWEEN 0 AND 15")
}

/// Extend the existing journal projections in place so their entry keys and security policies
/// remain available to the journal publisher. Earlier publishers implicitly use stripe zero.
pub(crate) fn extend(tables: &mut Vec<TableSpec>) {
    for table in tables.iter_mut() {
        if let Some((_, index)) = ROLLUPS.iter().find(|(name, _)| *name == table.name) {
            table.columns.push(stripe().with_default("0", "0"));
            table.indexes.push(IndexSpec {
                name: index,
                columns: vec![
                    "org_id",
                    "book_code",
                    "period_id",
                    "stripe",
                    "account_version_id",
                    "currency",
                ],
                unique: false,
                where_clause: None,
            });
        }
    }
    tables.push(bucket_delta());
    tables.push(turnover_bucket());
}

/// Incoming signed movements retain source identity and the source's direction/sensitivity scope.
pub fn bucket_delta() -> TableSpec {
    use LogicalType::{BoolFlag, CanonicalText, MoneyMinorI64, PrefixedUlid, UnixEpochMsI64};
    let col = ColumnSpec::not_null;
    TableSpec {
        schema: "public",
        name: "rpt_bucket_delta",
        columns: vec![
            col("org_id", PrefixedUlid),
            col("id", PrefixedUlid),
            col("source_id", PrefixedUlid),
            col("entry_id", PrefixedUlid),
            col("book_code", CanonicalText),
            col("period_id", CanonicalText),
            col("account_version_id", PrefixedUlid),
            col("currency", CanonicalText),
            col("turnover_dr", MoneyMinorI64),
            col("turnover_cr", MoneyMinorI64),
            stripe(),
            col("committed_seq", UnixEpochMsI64).with_check("committed_seq > 0"),
            col("is_sensitive_entry", BoolFlag),
            ColumnSpec::nullable("direction_id", PrefixedUlid),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: MutabilityPolicy::AppendOnlyWorm,
        rls: RlsConfig {
            direction_column: Some("direction_id"),
            sensitive_column: Some("is_sensitive_entry"),
            ..RlsConfig::tenant()
        },
        indexes: vec![
            IndexSpec {
                name: "rpt_bucket_delta_source_uq",
                columns: vec!["org_id", "source_id"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "rpt_bucket_delta_tail_idx",
                columns: vec!["org_id", "stripe", "committed_seq"],
                unique: false,
                where_clause: None,
            },
        ],
        sync_class: crate::SyncClass::ClassDLocalDerived,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

/// Compacted turnover per sealed entry and account. The key also proves coverage of its lines.
pub fn turnover_bucket() -> TableSpec {
    let mut bucket = bucket_delta();
    bucket.name = "rpt_turnover_bucket";
    bucket
        .columns
        .retain(|c| !matches!(c.name, "id" | "source_id"));
    bucket.primary_key = vec!["org_id", "entry_id", "account_version_id"];
    bucket.indexes = vec![IndexSpec {
        name: "rpt_turnover_period_idx",
        columns: vec!["org_id", "book_code", "currency", "period_id", "stripe"],
        unique: false,
        where_clause: None,
    }];
    bucket
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};
    #[test]
    fn analytics_smoke_schema_ddl_parity() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        for name in ROLLUPS
            .iter()
            .map(|(name, _)| *name)
            .chain(["rpt_bucket_delta"])
        {
            let matching: Vec<_> = baseline.iter().filter(|spec| spec.name == name).collect();
            assert_eq!(matching.len(), 1, "{name} must be declared once");
            let spec = matching[0];
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            assert!(sqlite.contains(") STRICT;"));
            assert!(pg.contains(&format!("CALL axioma.install_paired_force_rls('public', '{name}', 'org_id', 'direction_id', 'is_sensitive_entry', true, false, false)")));
            for ddl in [&pg, &sqlite] {
                assert!(ddl.contains("CHECK (stripe BETWEEN 0 AND 15)"));
                assert!(ddl.contains("PRIMARY KEY (org_id, "));
                for index in &spec.indexes {
                    assert_eq!(index.columns.first(), Some(&"org_id"));
                    assert!(ddl.contains(&format!(" ({})", index.columns.join(", "))));
                }
                if name == "rpt_bucket_delta" {
                    assert!(
                        ddl.contains(
                            "CREATE UNIQUE INDEX IF NOT EXISTS rpt_bucket_delta_source_uq"
                        )
                    );
                    assert!(ddl.contains("rpt_bucket_delta (org_id, source_id)"));
                } else {
                    assert!(ddl.contains("DEFAULT 0 CHECK (stripe BETWEEN 0 AND 15)"));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn report_smoke_analytics_ddl_and_rls() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        let rollups: std::collections::BTreeSet<_> = baseline
            .iter()
            .filter(|s| s.name.starts_with("rpt_rollup_"))
            .map(|s| s.name)
            .collect();
        assert_eq!(rollups, ROLLUPS.map(|(name, _)| name).into());
        for name in [
            "rpt_rollup_account_day",
            "rpt_rollup_corr_month",
            "fin_journal_entry",
            "fin_journal_line",
        ] {
            let specs: Vec<_> = baseline.iter().filter(|s| s.name == name).collect();
            assert_eq!(specs.len(), 1);
            let spec = specs[0];
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            assert!(sqlite.contains(") STRICT;"));
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
            )));
            if name.starts_with("rpt_") {
                let key = if name == "rpt_rollup_corr_month" {
                    "credit_account_ver_id"
                } else {
                    "slice_key"
                };
                for ddl in [&pg, &sqlite] {
                    assert!(ddl.contains(&format!(
                        "PRIMARY KEY (org_id, entry_id, account_version_id, {key})"
                    )));
                }
                assert!(
                    spec.indexes
                        .iter()
                        .all(|i| i.columns.first() == Some(&"org_id"))
                );
            }
        }
        let installer = include_str!(
            "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for clause in [
            "ENABLE ROW LEVEL SECURITY",
            "FORCE ROW LEVEL SECURITY",
            "AS RESTRICTIVE FOR ALL TO axioma_app",
            "AS PERMISSIVE FOR SELECT TO axioma_app",
        ] {
            assert!(installer.contains(clause));
        }
        Ok(())
    }
}
