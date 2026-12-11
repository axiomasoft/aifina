//! Paired `ENABLE + FORCE RLS` SQL compiler (`axg_*` policies, `axioma.install_paired_force_rls`,
//! shared nullable-org policies, and deterministic migration emitters).

use std::path::Path;

use crate::dual_db_ddl_generator::{
    DialectScope, DualDbDdlCompiler, MutabilityPolicy, SchemaGenError, TableSpec,
};
use crate::rls_manifest::baseline_table_specs;

/// Deterministic compiled output of [`emit_all_migrations`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RlsCompiledArtifact {
    /// Complete PostgreSQL 19.0 baseline tables + Paired `FORCE RLS` migration SQL.
    pub pg19_sql: String,
    /// Complete SQLite 3.54+ `STRICT` parity migration SQL (`T01..T14`, `fin_entry_seal`).
    pub sqlite_sql: String,
    /// Total number of tables compiled from the single-source manifest.
    pub table_count: usize,
}

/// Compiles the PostgreSQL 19.0 ownership, privilege, and Paired `FORCE RLS` block for a single
/// [`TableSpec`].
///
/// - `shared_nullable_org = true`: generates `OWNER TO aifina_owner`, `ENABLE + FORCE RLS`, and
///   the exact `axg_*` pair permitting `org_id IS NULL OR org_id = current_org_id()` reads while
///   restricting all writes to non-null own `org_id`.
/// - `tenant_scoped = true`: emits `CALL axioma.install_paired_force_rls(...)` with all 8 canonical
///   parameters (including `p_allow_in_sandbox`).
/// - Global catalogs (`tenant_scoped = false && !shared_nullable_org`): grants `SELECT` only to
///   `axioma_app` and `axioma_ledger_guard`.
#[must_use]
pub fn compile_pg19_rls_block(t: &TableSpec) -> String {
    if t.rls.shared_nullable_org {
        let s = t.schema;
        let n = t.name;
        let own = "(SELECT axioma.current_org_id())";
        let actor = "(SELECT axioma.current_actor_id()) IS NOT NULL";
        let writer = "COALESCE((SELECT axioma.current_active_persona()), '') NOT IN ('external_auditor', 'builtin.auditor') \
                      AND NOT (SELECT axioma.is_sandbox())";
        format!(
            "ALTER TABLE {s}.{n} OWNER TO aifina_owner;\n\
             REVOKE ALL ON TABLE {s}.{n} FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;\n\
             GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE {s}.{n} TO axioma_app;\n\
             GRANT SELECT ON TABLE {s}.{n} TO axioma_ledger_guard;\n\
             ALTER TABLE {s}.{n} ENABLE ROW LEVEL SECURITY;\n\
             ALTER TABLE {s}.{n} FORCE ROW LEVEL SECURITY;\n\
             DROP POLICY IF EXISTS axg_tenant ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_select ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_insert ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_update ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_delete ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_guard_tenant ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_guard_scope ON {s}.{n};\n\
             CREATE POLICY axg_tenant ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_app \
             USING (org_id IS NULL OR org_id = {own}) WITH CHECK (org_id IS NOT NULL AND org_id = {own});\n\
             CREATE POLICY axg_scope_select ON {s}.{n} AS PERMISSIVE FOR SELECT TO axioma_app USING ({actor});\n\
             CREATE POLICY axg_scope_insert ON {s}.{n} AS PERMISSIVE FOR INSERT TO axioma_app \
             WITH CHECK ({actor} AND {writer});\n\
             CREATE POLICY axg_scope_update ON {s}.{n} AS PERMISSIVE FOR UPDATE TO axioma_app \
             USING ({actor} AND {writer} AND org_id IS NOT NULL) WITH CHECK ({actor} AND {writer} AND org_id IS NOT NULL);\n\
             CREATE POLICY axg_scope_delete ON {s}.{n} AS PERMISSIVE FOR DELETE TO axioma_app \
             USING ({actor} AND {writer} AND org_id IS NOT NULL);\n\
             CREATE POLICY axg_guard_tenant ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_ledger_guard \
             USING (org_id IS NULL OR org_id = {own}) WITH CHECK (org_id IS NOT NULL AND org_id = {own});\n\
             CREATE POLICY axg_guard_scope ON {s}.{n} AS PERMISSIVE FOR ALL TO axioma_ledger_guard \
             USING ({own} IS NOT NULL) WITH CHECK (org_id IS NOT NULL AND org_id = {own});\n\
             DROP TRIGGER IF EXISTS trg_shared_global_immutable_{n} ON {s}.{n};\n\
             CREATE TRIGGER trg_shared_global_immutable_{n} BEFORE UPDATE OR DELETE ON {s}.{n} \
             FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_shared_global_row_immutable();\n"
        )
    } else if t.rls.tenant_scoped && t.rls.tenant_account_scoped {
        let s = t.schema;
        let n = t.name;
        let col = t.rls.org_column;
        let worm = t.mutability.is_append_only();
        let allow_del = matches!(
            t.mutability,
            MutabilityPolicy::MutableTenant { allow_delete: true }
        );
        let own = "(SELECT axioma.current_tenant_id())";
        let actor = "(SELECT axioma.current_actor_id()) IS NOT NULL";
        let writer = "COALESCE((SELECT axioma.current_active_persona()), '') NOT IN ('external_auditor', 'builtin.auditor') \
                      AND NOT (SELECT axioma.is_sandbox())";
        let grants = if worm {
            format!(
                "GRANT SELECT, INSERT ON TABLE {s}.{n} TO axioma_app;\n\
                 GRANT SELECT ON TABLE {s}.{n} TO axioma_ledger_guard;\n"
            )
        } else {
            format!(
                "GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE {s}.{n} TO axioma_app;\n\
                 GRANT SELECT, INSERT, UPDATE ON TABLE {s}.{n} TO axioma_ledger_guard;\n"
            )
        };
        let (upd_using, upd_check, del_using) = if worm {
            ("FALSE".to_owned(), "FALSE".to_owned(), "FALSE".to_owned())
        } else {
            let u = format!("{actor} AND {writer}");
            let uc = format!("{col} = {own} AND {writer}");
            let d = if allow_del {
                u.clone()
            } else {
                "FALSE".to_owned()
            };
            (u, uc, d)
        };
        format!(
            "ALTER TABLE {s}.{n} OWNER TO aifina_owner;\n\
             REVOKE ALL ON TABLE {s}.{n} FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;\n\
             {grants}\
             ALTER TABLE {s}.{n} ENABLE ROW LEVEL SECURITY;\n\
             ALTER TABLE {s}.{n} FORCE ROW LEVEL SECURITY;\n\
             DROP POLICY IF EXISTS axg_tenant ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_select ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_insert ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_update ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_scope_delete ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_guard_tenant ON {s}.{n};\n\
             DROP POLICY IF EXISTS axg_guard_scope ON {s}.{n};\n\
             CREATE POLICY axg_tenant ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_app \
             USING ({col} = {own}) WITH CHECK ({col} = {own});\n\
             CREATE POLICY axg_scope_select ON {s}.{n} AS PERMISSIVE FOR SELECT TO axioma_app USING ({actor});\n\
             CREATE POLICY axg_scope_insert ON {s}.{n} AS PERMISSIVE FOR INSERT TO axioma_app WITH CHECK ({actor} AND {writer});\n\
             CREATE POLICY axg_scope_update ON {s}.{n} AS PERMISSIVE FOR UPDATE TO axioma_app USING ({upd_using}) WITH CHECK ({upd_check});\n\
             CREATE POLICY axg_scope_delete ON {s}.{n} AS PERMISSIVE FOR DELETE TO axioma_app USING ({del_using});\n\
             CREATE POLICY axg_guard_tenant ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_ledger_guard \
             USING ({col} = {own}) WITH CHECK ({col} = {own});\n\
             CREATE POLICY axg_guard_scope ON {s}.{n} AS PERMISSIVE FOR ALL TO axioma_ledger_guard \
             USING ({own} IS NOT NULL) WITH CHECK ({col} = {own});\n"
        )
    } else if t.rls.tenant_scoped {
        let worm = t.mutability.is_append_only();
        let allow_del = matches!(
            t.mutability,
            MutabilityPolicy::MutableTenant { allow_delete: true }
        );
        let dir_arg = t
            .rls
            .direction_column
            .map_or_else(|| "NULL".to_owned(), |c| format!("'{c}'"));
        let sens_arg = t
            .rls
            .sensitive_column
            .map_or_else(|| "NULL".to_owned(), |c| format!("'{c}'"));
        let mut policy = format!(
            "CALL axioma.install_paired_force_rls('{}', '{}', '{}', {}, {}, {}, {}, {});\n",
            t.schema,
            t.name,
            t.rls.org_column,
            dir_arg,
            sens_arg,
            worm,
            allow_del,
            t.rls.allow_in_sandbox
        );
        crate::migration_tables::append_tenant_policy(t, &mut policy);
        if t.rls.allow_in_sandbox
            && t.columns.iter().any(|c| c.name == "is_sandbox")
            && (t.name.starts_with("cst_")
                || t.name.starts_with("studio_")
                || t.name == "ext_physical_name_map"
                || t.name.starts_with("plg_"))
        {
            policy.push_str(&compile_studio_branch_policy(t.schema, t.name));
        }
        policy
    } else {
        format!(
            "ALTER TABLE {s}.{n} OWNER TO aifina_owner;\n\
             REVOKE ALL ON TABLE {s}.{n} FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;\n\
             GRANT SELECT ON TABLE {s}.{n} TO axioma_app, axioma_ledger_guard;\n",
            s = t.schema,
            n = t.name
        )
    }
}

/// Emits the restrictive `studio_branch` sandbox isolation policy for Studio and promoted tables.
#[must_use]
pub fn compile_studio_branch_policy(schema: &str, table: &str) -> String {
    format!(
        "DROP POLICY IF EXISTS studio_branch ON {schema}.{table};\n\
         CREATE POLICY studio_branch ON {schema}.{table} AS RESTRICTIVE FOR ALL TO axioma_app \
         USING (is_sandbox = (SELECT axioma.is_sandbox())) \
         WITH CHECK (is_sandbox = (SELECT axioma.is_sandbox()));\n"
    )
}

/// Compiles the full deterministic PostgreSQL 19.0 migration from the single-source [`TableSpec`] list.
pub fn compile_all_pg19_migration(specs: &[TableSpec]) -> Result<String, SchemaGenError> {
    let mut out = String::from(
        "-- =============================================================================\n\
         -- AUTO-GENERATED BY `aifina-schema-gen` — DO NOT HAND-EDIT!\n\
         -- AiFina 2.0 — SDK Baseline Tables & Paired ENABLE + FORCE RLS (`DDL 01 §2.2-2.3`)\n\
         -- Single-Source Parity: `PG 19.0` === `SQLite 3.54+ STRICT` (`T01..T14`)\n\
         -- =============================================================================\n\n\
         BEGIN;\n\n",
    );

    for spec in specs
        .iter()
        .filter(|s| s.dialect_scope != DialectScope::SqliteOnly)
    {
        out.push_str(&format!("-- Table: {}.{}\n", spec.schema, spec.name));
        out.push_str(&DualDbDdlCompiler::compile_pg19(spec)?);
        crate::archive_tables::append_guards(&mut out, spec, true);
        out.push('\n');
    }

    if specs.iter().any(|s| s.name == "doc_header") {
        out.push_str(crate::METADATA_PG_GUARDS);
        out.push_str(crate::universal_journal_tables::PG_GUARDS);
        out.push_str(crate::settlement_tables::PG_GUARDS);
        out.push_str(crate::fx_revaluation_tables::PG_GUARDS);
        out.push_str(crate::month_close_tables::PG_GUARDS);
        out.push_str(crate::payroll_tables::PG_GUARDS);
        out.push_str(crate::tax_tables::PG_GUARDS);
        out.push_str(crate::ru_vat_tables::PG_GUARDS);
        out.push_str(crate::reghub_tables::PG_MODULE_EPOCH_GUARD_SQL);
    }
    out.push_str("COMMIT;\n");
    Ok(out)
}

/// Compiles the full deterministic SQLite 3.54+ `STRICT` migration from the single-source [`TableSpec`] list.
pub fn compile_all_sqlite_migration(specs: &[TableSpec]) -> Result<String, SchemaGenError> {
    let mut out = String::from(
        "-- =============================================================================\n\
         -- AUTO-GENERATED BY `aifina-schema-gen` — DO NOT HAND-EDIT!\n\
         -- AiFina 2.0 — SDK Baseline Tables SQLite 3.54+ STRICT (`T01..T14`, `fin_entry_seal`)\n\
         -- =============================================================================\n\n\
         PRAGMA foreign_keys = ON;\n\n",
    );

    for spec in specs
        .iter()
        .filter(|s| s.dialect_scope != DialectScope::PostgresOnly)
    {
        out.push_str(&format!("-- Table: {}\n", spec.name));
        out.push_str(&DualDbDdlCompiler::compile_sqlite_strict(spec)?);
        crate::archive_tables::append_guards(&mut out, spec, false);
        out.push('\n');
    }

    if specs.iter().any(|s| s.name == "doc_header") {
        out.push_str(crate::METADATA_SQLITE_GUARDS);
        out.push_str(crate::universal_journal_tables::SQLITE_GUARDS);
        out.push_str(crate::settlement_tables::SQLITE_GUARDS);
        out.push_str(crate::fx_revaluation_tables::SQLITE_GUARDS);
        out.push_str(crate::month_close_tables::SQLITE_GUARDS);
        out.push_str(crate::payroll_tables::SQLITE_GUARDS);
        out.push_str(crate::tax_tables::SQLITE_GUARDS);
        out.push_str(crate::ru_vat_tables::SQLITE_GUARDS);
    }
    Ok(out)
}

/// Compiles and writes deterministic PG 19 and SQLite STRICT migrations into the repository:
/// - `infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql`
/// - `migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql`
/// - `migrations/sqlite/0003_sdk_baseline_tables_strict.sql`
pub fn emit_all_migrations(repo_root: &Path) -> Result<RlsCompiledArtifact, String> {
    let specs = baseline_table_specs();
    let pg19_sql = compile_all_pg19_migration(&specs).map_err(|e| e.to_string())?;
    let sqlite_sql = compile_all_sqlite_migration(&specs).map_err(|e| e.to_string())?;

    let targets = [
        (
            repo_root.join("infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql"),
            &pg19_sql,
        ),
        (
            repo_root.join("migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
            &pg19_sql,
        ),
        (
            repo_root.join("migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
            &sqlite_sql,
        ),
    ];

    for (path, content) in targets {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
        }
        std::fs::write(&path, content)
            .map_err(|e| format!("failed to write `{}`: {e}", path.display()))?;
    }

    Ok(RlsCompiledArtifact {
        pg19_sql,
        sqlite_sql,
        table_count: specs.len(),
    })
}
