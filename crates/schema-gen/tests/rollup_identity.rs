//! Adding a physical stripe cannot change the logical key of a journal movement.
#![forbid(unsafe_code)]
use aifina_schema_gen::{
    DualDbDdlCompiler, MutabilityPolicy, baseline_table_specs, universal_journal_tables,
};

#[test]
fn stripe_upgrade_preserves_keys_and_source_uniqueness() -> Result<(), Box<dyn std::error::Error>> {
    let old = universal_journal_tables::new_tables();
    let specs = baseline_table_specs();
    for (name, key, index) in [
        (
            "rpt_rollup_account_day",
            "slice_key",
            "rpt_account_day_stripe_idx",
        ),
        (
            "rpt_rollup_analytic_month",
            "analytic_slice_blake3",
            "rpt_analytic_month_stripe_idx",
        ),
        (
            "rpt_rollup_corr_month",
            "credit_account_ver_id",
            "rpt_corr_month_stripe_idx",
        ),
        ("rpt_bucket_delta", "id", "rpt_bucket_delta_tail_idx"),
        (
            "rpt_turnover_bucket",
            "account_version_id",
            "rpt_turnover_period_idx",
        ),
    ] {
        let mut matches = specs.iter().filter(|s| s.name == name);
        let spec = matches.next().ok_or(name)?;
        assert!(matches.next().is_none());
        assert_eq!(spec.mutability, MutabilityPolicy::AppendOnlyWorm);
        let stripe = spec
            .columns
            .iter()
            .find(|c| c.name == "stripe")
            .ok_or(name)?;
        assert!(!stripe.nullable);
        assert_eq!(stripe.extra_check, Some("stripe BETWEEN 0 AND 15"));
        let legacy = name.starts_with("rpt_rollup_");
        let default = legacy.then_some("0");
        assert_eq!(
            (stripe.default_pg, stripe.default_sqlite),
            (default, default)
        );
        let path = spec.indexes.iter().find(|i| i.name == index).ok_or(index)?;
        assert!(!path.unique);
        let columns: &[&str] = match name {
            "rpt_bucket_delta" => {
                assert_eq!(spec.primary_key, ["org_id", "id"]);
                assert!(spec.indexes.iter().any(|i| i.unique
                    && i.where_clause.is_none()
                    && i.columns == ["org_id", "source_id"]));
                &["org_id", "stripe", "committed_seq"]
            }
            "rpt_turnover_bucket" => {
                assert_eq!(
                    spec.primary_key,
                    ["org_id", "entry_id", "account_version_id"]
                );
                &["org_id", "book_code", "currency", "period_id", "stripe"]
            }
            _ => {
                let before = old.iter().find(|s| s.name == name).ok_or(name)?;
                assert_eq!(
                    spec.primary_key,
                    ["org_id", "entry_id", "account_version_id", key]
                );
                assert_eq!(spec.primary_key, before.primary_key);
                assert_eq!(
                    spec.columns.strip_suffix(std::slice::from_ref(stripe)),
                    Some(before.columns.as_slice())
                );
                &[
                    "org_id",
                    "book_code",
                    "period_id",
                    "stripe",
                    "account_version_id",
                    "currency",
                ]
            }
        };
        assert_eq!(path.columns, columns);
        let pg = DualDbDdlCompiler::compile_pg19(spec)?;
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
        assert!(sqlite.contains(") STRICT;"));
        for ddl in [pg, sqlite] {
            assert_eq!(ddl.matches("CHECK (stripe BETWEEN 0 AND 15)").count(), 1);
            assert_eq!(ddl.contains("CHECK (committed_seq > 0)"), !legacy);
            assert!(ddl.contains(&format!(" ({})", columns.join(", "))));
        }
    }
    Ok(())
}
