//! Dual-DB parity, legacy non-fabrication, and predecessor-isolation tests for
//! [`aifina_schema_gen::month_close_history_tables`] (`J06a`).

#![forbid(unsafe_code)]

use aifina_schema_gen::month_close_history_tables::{
    ATTEMPT_RECEIPT, LATE_DATE_DECISION, LATE_POSTING_LINK, SOURCE_SNAP,
    is_month_close_history_table, tables, upgrade_sql,
};
use aifina_schema_gen::{DualDbDdlCompiler, MutabilityPolicy, SchemaGenError};

#[test]
fn month_close_history_dual_db_parity_and_rls_test() -> Result<(), SchemaGenError> {
    let specs = tables();
    assert_eq!(
        specs.iter().map(|s| s.name).collect::<Vec<_>>(),
        [
            ATTEMPT_RECEIPT,
            SOURCE_SNAP,
            LATE_DATE_DECISION,
            LATE_POSTING_LINK
        ]
    );
    let pg_sql = upgrade_sql(true)?;
    let sq_sql = upgrade_sql(false)?;
    assert_eq!(pg_sql, upgrade_sql(true)?);
    assert_eq!(sq_sql, upgrade_sql(false)?);

    // Zero floating SQL types in both dialects.
    for ddl in [&pg_sql, &sq_sql] {
        let low = ddl.to_ascii_lowercase();
        assert!(!low.contains("double precision"));
        assert!(!low.contains("float8"));
        assert!(!low.contains("float4"));
        assert!(!low.contains(" real "));
    }

    for spec in &specs {
        assert!(is_month_close_history_table(spec.name));
        assert!(matches!(spec.mutability, MutabilityPolicy::AppendOnlyWorm));
        let pg = DualDbDdlCompiler::compile_pg19(spec)?;
        let sq = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{}', 'org_id', NULL, NULL, true, false, false)",
            spec.name
        )));
        assert!(pg.contains(&format!("trg_worm_{}", spec.name)));
        assert!(pg.contains(&format!("trg_worm_{}_trunc", spec.name)));
        assert!(sq.contains(") STRICT;"));
        assert!(sq.contains(&format!("trg_sqlite_worm_{}_upd", spec.name)));
        assert!(sq.contains(&format!("trg_sqlite_worm_{}_del", spec.name)));
        for ddl in [&pg, &sq] {
            assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
            assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
        }
    }

    for token in [
        "fin_month_close_attempt_run_uq",
        "fin_month_close_attempt_key_uq",
        "fin_month_close_source_run_kind_uq",
        "fin_late_doc_decision_intent_uq",
        "fin_late_doc_decision_scope_id_uq",
        "fin_late_doc_posting_intent_uq",
        "fin_late_doc_posting_part_uq",
        "fin_late_doc_posting_entry_uq",
        "fin_month_close_history_view",
        "LEGACY_V1_UNKNOWN",
        "CONFIRMED_V2",
        "ERR_CLOSE_PREDECESSOR_SELF",
        "ERR_CLOSE_RECEIPT_RUN_MISMATCH",
        "ERR_CLOSE_PREDECESSOR_MISMATCH",
        "ERR_CLOSE_PREDECESSOR_INVALID_STATUS",
        "ERR_LATE_DECISION_SCOPE_MISMATCH",
        "ERR_LATE_POSTING_REUSES_D1_KEY",
        "ERR_LATE_DECISION_DIGEST_MISMATCH",
        "ERR_LATE_DECISION_NOT_POSTABLE",
        "ERR_LATE_PERIOD_MISMATCH",
        "ERR_LATE_AMOUNT_MISMATCH",
        "ERR_CLOSE_RUN_SCOPE_MISMATCH",
        "budget_variance_minor = budget_actual_minor - budget_plan_minor",
        "NOT is_complete OR verified_count IS NOT NULL",
        "REFERENCES fin_late_doc_date_decision (org_id, book_code, document_id, external_part_key, id)",
        "REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT",
        "REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
    ] {
        assert!(pg_sql.contains(token), "PG DDL missing `{token}`");
        assert!(sq_sql.contains(token), "SQLite DDL missing `{token}`");
    }

    assert!(pg_sql.contains("trg_pg_month_close_attempt_guard"));
    assert!(pg_sql.contains("trg_pg_late_doc_posting_link_guard"));
    assert!(pg_sql.contains("WITH (security_invoker = true)"));
    assert!(sq_sql.contains("trg_sqlite_month_close_attempt_guard"));
    assert!(sq_sql.contains("trg_sqlite_late_doc_posting_link_guard"));
    Ok(())
}

#[test]
fn legacy_rows_never_fabricate_editions_or_conflate_unknown_with_zero() -> Result<(), SchemaGenError>
{
    let specs = tables();
    let receipt = specs
        .iter()
        .find(|s| s.name == ATTEMPT_RECEIPT)
        .ok_or_else(|| SchemaGenError::InvalidTableSpec {
            table: ATTEMPT_RECEIPT.into(),
            detail: "missing".into(),
        })?;
    for col_name in [
        "intent_key",
        "body_digest",
        "composite_input_digest",
        "actor_id",
        "permission_epoch",
        "policy_version",
        "period_lock_epoch",
        "superseded_run_id",
        "budget_version",
        "currency_code",
        "budget_plan_minor",
        "budget_actual_minor",
        "budget_variance_minor",
        "readiness_snapshot_digest",
        "warning_acks_jcs",
        "source_versions_jcs",
        "emitted_entry_ids_jcs",
        "reversed_entry_ids_jcs",
        "osv_snapshot_jcs",
        "receipt_jcs",
    ] {
        let col = receipt
            .columns
            .iter()
            .find(|c| c.name == col_name)
            .ok_or_else(|| SchemaGenError::InvalidTableSpec {
                table: ATTEMPT_RECEIPT.into(),
                detail: format!("missing column {col_name}"),
            })?;
        assert!(
            col.nullable,
            "{col_name} must be nullable so legacy rows stay explicitly unknown"
        );
    }

    let source = specs
        .iter()
        .find(|s| s.name == SOURCE_SNAP)
        .ok_or_else(|| SchemaGenError::InvalidTableSpec {
            table: SOURCE_SNAP.into(),
            detail: "missing".into(),
        })?;
    for col_name in [
        "source_version",
        "read_boundary_jcs",
        "verified_count",
        "source_digest",
        "evidence_ref",
    ] {
        let col = source
            .columns
            .iter()
            .find(|c| c.name == col_name)
            .ok_or_else(|| SchemaGenError::InvalidTableSpec {
                table: SOURCE_SNAP.into(),
                detail: format!("missing column {col_name}"),
            })?;
        assert!(
            col.nullable,
            "{col_name} must distinguish unknown from zero"
        );
    }

    // D1 decision table must not carry a posting_group_id column (never confirms posting).
    let decision = specs
        .iter()
        .find(|s| s.name == LATE_DATE_DECISION)
        .ok_or_else(|| SchemaGenError::InvalidTableSpec {
            table: LATE_DATE_DECISION.into(),
            detail: "missing".into(),
        })?;
    assert!(
        decision
            .columns
            .iter()
            .all(|c| c.name != "posting_group_id" && c.name != "entry_id"),
        "D1 decision table must stay decoupled from posting group confirmation"
    );

    // Backfill SQL must insert explicit NULLs and LEGACY_V1_UNKNOWN without inventing values.
    for pg in [true, false] {
        let sql = upgrade_sql(pg)?;
        assert!(sql.contains("1, 'LEGACY_V1_UNKNOWN',"));
        assert!(sql.contains("'LEGACY_UNKNOWN', NULL, r.started_at"));
        assert!(sql.contains("WHERE NOT EXISTS ("));
        // Note: SQLite view uses COALESCE(..., 'LEGACY_V1_UNKNOWN'), never 'p7' or 'v1'.
        assert!(!sql.contains("'p7'"));
        assert!(!sql.contains("'v1'"));
        assert!(!sql.contains("'CONFIRMED_V2',\n    '"));
    }
    Ok(())
}

#[test]
fn emits_deterministic_sql_matching_both_dialects_without_baseline_drift()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let pg = upgrade_sql(true)?;
    let sq = upgrade_sql(false)?;
    std::fs::write(dir.path().join("pg.sql"), &pg)?;
    std::fs::write(dir.path().join("sq.sql"), &sq)?;
    assert!(pg.len() > 2_000 && sq.len() > 2_000);
    // Verify published 0003 migrations remain byte-for-byte intact.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    aifina_schema_gen::check_migrations(&root).map_err(|e| format!("baseline drift: {e}"))?;
    Ok(())
}
