//! Dual-DB parity, legacy non-fabrication, and refusal/replay contract tests for
//! [`aifina_schema_gen::ru_tks_receipt_history_tables`] (`J25a`).

#![forbid(unsafe_code)]

use aifina_schema_gen::ru_tks_receipt_history_tables::{
    EFFECTIVE_VIEW, RECEIPT_DISCREPANCY, RECEIPT_EVENT, is_ru_tks_receipt_history_table, tables,
    upgrade_sql,
};
use aifina_schema_gen::{DualDbDdlCompiler, MutabilityPolicy, SchemaGenError};

#[test]
fn tks_receipt_history_dual_db_parity_and_rls_test() -> Result<(), SchemaGenError> {
    let specs = tables();
    assert_eq!(
        specs.iter().map(|s| s.name).collect::<Vec<_>>(),
        [RECEIPT_EVENT, RECEIPT_DISCREPANCY]
    );
    let pg_sql = upgrade_sql(true)?;
    let sq_sql = upgrade_sql(false)?;
    // Deterministic repeat compilation.
    assert_eq!(pg_sql, upgrade_sql(true)?);
    assert_eq!(sq_sql, upgrade_sql(false)?);

    // Zero floating-point SQL types in both dialects.
    for ddl in [&pg_sql, &sq_sql] {
        let low = ddl.to_ascii_lowercase();
        assert!(!low.contains("double precision"));
        assert!(!low.contains("float8"));
        assert!(!low.contains("float4"));
        assert!(!low.contains(" real "));
    }

    for spec in &specs {
        assert!(is_ru_tks_receipt_history_table(spec.name));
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
        "ru_tks_receipt_event_msg_uq",
        "ru_tks_receipt_discrepancy_uq",
        "ru_tks_receipt_event_docflow_idx",
        "ru_tks_receipt_event_submission_idx",
        "ru_tks_receipt_discrepancy_docflow_idx",
        EFFECTIVE_VIEW,
        "UNVERIFIED_LEGACY",
        "CONFIRMED_EVIDENCE",
        "CONFLICT_HOLD",
        "LEGACY_BACKFILL",
        "OPERATOR_CALLBACK",
        "OPERATOR_POLL",
        "ERR_TKS_DOCFLOW_NOT_FOUND",
        "ERR_TKS_DOCFLOW_SCOPE_MISMATCH",
        "ERR_TKS_DOCFLOW_SUBMISSION_MISMATCH",
        "ERR_TKS_SUBMISSION_NOT_FOUND",
        "ERR_TKS_SUBMISSION_SNAPSHOT_MISMATCH",
        "ERR_TKS_SUBMISSION_RECIPIENT_MISMATCH",
        "ERR_TKS_TERMINAL_CONFLICT",
        "confirmed_terminal_stage",
        "original_attempt_key",
        "CONFLICTING_TERMINAL",
        "STALE_STAGE_AFTER_TERMINAL",
        "RECIPIENT_MISMATCH",
        "SNAPSHOT_MISMATCH",
        "TENANT_MISMATCH",
        "MISSING_EVIDENCE",
        "DUPLICATE_PAYLOAD_DIFF",
        "REFERENCES ru_tks_docflow (org_id, id) ON DELETE RESTRICT",
        "REFERENCES ru_tax_submission_outbox (org_id, id) ON DELETE RESTRICT",
        "REFERENCES tax_return_snapshot (org_id, id) ON DELETE RESTRICT",
    ] {
        assert!(pg_sql.contains(token), "PG DDL missing `{token}`");
        assert!(sq_sql.contains(token), "SQLite DDL missing `{token}`");
    }

    assert!(pg_sql.contains("trg_pg_tks_receipt_event_guard"));
    assert!(pg_sql.contains("trg_pg_tks_receipt_discrepancy_guard"));
    assert!(pg_sql.contains("WITH (security_invoker = true)"));
    assert!(pg_sql.contains(
        "GRANT SELECT ON public.ru_tks_docflow_effective_view TO axioma_app, axioma_ledger_guard;"
    ));
    assert!(sq_sql.contains("trg_sqlite_tks_receipt_event_guard"));
    assert!(sq_sql.contains("trg_sqlite_tks_receipt_discrepancy_guard"));
    Ok(())
}

#[test]
fn legacy_stage_without_proof_cannot_become_confirmed_acceptance() -> Result<(), SchemaGenError> {
    let specs = tables();
    let event = specs
        .iter()
        .find(|s| s.name == RECEIPT_EVENT)
        .ok_or_else(|| SchemaGenError::InvalidTableSpec {
            table: RECEIPT_EVENT.into(),
            detail: "missing".into(),
        })?;
    for col_name in [
        "submission_id",
        "snapshot_id",
        "fns_authority_code",
        "evidence_sha256",
        "evidence_ref",
        "source_kind",
        "reason_code",
    ] {
        let col = event
            .columns
            .iter()
            .find(|c| c.name == col_name)
            .ok_or_else(|| SchemaGenError::InvalidTableSpec {
                table: RECEIPT_EVENT.into(),
                detail: format!("missing column {col_name}"),
            })?;
        assert!(
            col.nullable,
            "{col_name} must be nullable so legacy rows stay explicitly unverified"
        );
    }

    for pg in [true, false] {
        let sql = upgrade_sql(pg)?;
        // Backfill inserts UNVERIFIED_LEGACY with schema_version = 1 and NULL evidence fields.
        assert!(sql.contains("'legacy:' || d.id"));
        assert!(
            sql.contains(
                "'UNVERIFIED_LEGACY',\n    1,\n    NULL,\n    NULL,\n    'LEGACY_BACKFILL'"
            )
        );
        assert!(sql.contains("WHERE NOT EXISTS ("));
        // Confirmed evidence contract excludes local reservations and requires sha256 + ref.
        assert!(sql.contains("source_kind IN ('OPERATOR_CALLBACK','OPERATOR_POLL')"));
        assert!(sql.contains("stage IN ('DELIVERED_OPERATOR','RECEIVED_FNS','CLARIFICATION_REQUESTED','ACCEPTED','REJECTED')"));
        assert!(sql.contains("stage <> 'REJECTED' OR reason_code IS NOT NULL"));
        assert!(sql.contains("e.evidence_status = 'CONFIRMED_EVIDENCE'"));
        assert!(sql.contains("e.evidence_sha256 IS NOT NULL"));
        assert!(sql.contains("e.evidence_ref IS NOT NULL"));
        // Discrepancy must preserve raw legacy status without overwriting ru_tks_docflow.
        assert!(!sql.contains("UPDATE ru_tks_docflow"));
        assert!(!sql.contains("DELETE FROM ru_tks_docflow"));
    }
    Ok(())
}

#[test]
fn published_migrations_remain_intact_and_artifacts_match() -> Result<(), Box<dyn std::error::Error>>
{
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    aifina_schema_gen::check_migrations(&root).map_err(|e| format!("baseline drift: {e}"))?;
    let pg = upgrade_sql(true)?;
    let sq = upgrade_sql(false)?;
    assert!(pg.len() > 4_000 && sq.len() > 4_000);
    // Repeat read of effective view exists in both dialects.
    assert!(pg.contains("CREATE OR REPLACE VIEW public.ru_tks_docflow_effective_view"));
    assert!(sq.contains("CREATE VIEW IF NOT EXISTS ru_tks_docflow_effective_view"));
    Ok(())
}
