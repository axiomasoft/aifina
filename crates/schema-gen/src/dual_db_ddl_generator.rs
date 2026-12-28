//! Single-Source Dual-DB DDL facade delegating compilation to [`erp_sdk_schema_gen`] with
//! AiFina-specific [`AifinaDdlHooks`].

pub use erp_sdk_schema_gen::dual_db_ddl_generator::{
    ColumnSemantic, ColumnSpec, DdlCompilerHooks, DialectScope, IndexSpec, LogicalType,
    MutabilityPolicy, NamedConstraint, NoopDdlCompilerHooks, PgRoleNames, PiiColumnMeta, PiiTier,
    RlsConfig, SchemaGenError, SchemaNamespace, SyncClass, TableSpec, classify_table_namespace,
    currency_code_with_default, hooks, index, is_valid_sql_ident, ix, namespace, opt, parity, req,
    tbl, uq, uqw, validate_pg18_compat, validate_plugin_ddl, validate_sqlite_text_json_only,
    validate_strict_namespace,
};

/// AiFina-specific [`DdlCompilerHooks`] wiring accounting/tax/pack constraints, PG roles,
/// and sealed ledger triggers onto the universal [`erp_sdk_schema_gen::DualDbDdlCompiler`].
#[derive(Debug, Default, Clone, Copy)]
pub struct AifinaDdlHooks;

impl DdlCompilerHooks for AifinaDdlHooks {
    fn pg_role_names(&self) -> PgRoleNames {
        PgRoleNames {
            owner: "aifina_owner",
            app: "axioma_app",
            guard: "axioma_ledger_guard",
            revoke_extra: &["aifina_runtime", "aifina_worker"],
        }
    }

    fn append_pg_table_constraints(&self, t: &TableSpec, out: &mut String) {
        crate::asset_tables::append_constraints(t.name, out, true);
        out.push_str(crate::agent_tables::foreign_keys(t.name));
        out.push_str(crate::legal_tables::foreign_keys(t.name));
        crate::finbridge_tables::append_constraints(t, out);
        crate::catering_tables::constraints(t.name, out);
        crate::construction_tables::constraints(t.name, out);
        crate::seller_report_tables::append_constraints(t.name, out);
        crate::holding_tables::append_constraints(t.name, out);
        crate::reghub_tables::append_constraints(t.name, out);
        crate::migration_tables::append_foreign_keys(t.name, out);
        crate::stock_tables::append_constraints(t.name, out);
        out.push_str(crate::metadata_tables::foreign_keys(t.name));
        crate::primary_doc_tables::append_constraints(t.name, out);
        crate::edo_tables::append_foreign_keys(t.name, out);
        out.push_str(crate::universal_journal_tables::references(t.name));
        out.push_str(crate::period_tables::constraints(t.name));
        out.push_str(crate::coa_dimensions_tables::foreign_keys(t.name));
        out.push_str(crate::coa_dimensions_tables::pg_table_checks(t.name));
        out.push_str(crate::settlement_tables::foreign_keys(t.name));
        out.push_str(crate::settlement_tables::table_checks(t.name));
        out.push_str(crate::fx_revaluation_tables::foreign_keys(t.name));
        out.push_str(crate::fx_revaluation_tables::table_checks(t.name));
        out.push_str(crate::month_close_tables::foreign_keys(t.name));
        crate::month_close_tables::append_table_checks(t.name, out);
        crate::month_close_history_tables::append_constraints(t.name, out);
        out.push_str(crate::payroll_tables::foreign_keys(t.name));
        out.push_str(crate::payroll_tables::table_checks(t.name));
        out.push_str(crate::tax_tables::constraints(t));
        crate::regcloud_tables::append_foreign_keys(t.name, out);
        crate::ru_tks_tables::append_foreign_keys(t.name, out);
        crate::ru_tks_receipt_history_tables::append_constraints(t.name, out);
        crate::bank_tables::append_constraints(t.name, out, true);
        crate::budget_version_tables::append_constraints(t.name, out);
        out.push_str(crate::ru_vat_tables::foreign_keys(t.name));
        out.push_str(&crate::ru_usn_tables::constraints(t.name));
        out.push_str(&crate::ru_regimes_tables::constraints(t.name));
        out.push_str(crate::ru_vat_tables::pg_table_checks(t.name));
    }

    fn append_sqlite_table_constraints(&self, t: &TableSpec, out: &mut String) {
        crate::asset_tables::append_constraints(t.name, out, false);
        out.push_str(crate::agent_tables::foreign_keys(t.name));
        out.push_str(crate::legal_tables::foreign_keys(t.name));
        crate::finbridge_tables::append_constraints(t, out);
        crate::catering_tables::constraints(t.name, out);
        crate::construction_tables::constraints(t.name, out);
        crate::seller_report_tables::append_constraints(t.name, out);
        crate::holding_tables::append_constraints(t.name, out);
        crate::reghub_tables::append_constraints(t.name, out);
        crate::migration_tables::append_foreign_keys(t.name, out);
        crate::stock_tables::append_constraints(t.name, out);
        out.push_str(crate::metadata_tables::foreign_keys(t.name));
        crate::primary_doc_tables::append_constraints(t.name, out);
        crate::edo_tables::append_foreign_keys(t.name, out);
        crate::edo_tables::append_sqlite_id_checks(t, out);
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
        crate::month_close_tables::append_table_checks(t.name, out);
        crate::month_close_history_tables::append_constraints(t.name, out);
        out.push_str(crate::payroll_tables::foreign_keys(t.name));
        out.push_str(crate::payroll_tables::table_checks(t.name));
        out.push_str(crate::tax_tables::constraints(t));
        crate::regcloud_tables::append_foreign_keys(t.name, out);
        crate::ru_tks_tables::append_foreign_keys(t.name, out);
        crate::ru_tks_receipt_history_tables::append_constraints(t.name, out);
        crate::bank_tables::append_constraints(t.name, out, false);
        crate::budget_version_tables::append_constraints(t.name, out);
        out.push_str(crate::ru_vat_tables::foreign_keys(t.name));
        out.push_str(&crate::ru_usn_tables::constraints(t.name));
        out.push_str(&crate::ru_regimes_tables::constraints(t.name));
        out.push_str(crate::ru_vat_tables::sqlite_table_checks(t.name));
    }

    fn append_sqlite_after_table(&self, t: &TableSpec, out: &mut String) {
        out.push_str(&crate::legal_tables::sqlite_guard(t));
    }

    fn override_pg_rls(&self, t: &TableSpec, out: &mut String) -> bool {
        if (t.schema, t.name) == ("aifina_cp", "auth_jti_seen") {
            out.push_str(
                "ALTER TABLE aifina_cp.auth_jti_seen OWNER TO aifina_cp_owner;
                REVOKE ALL ON aifina_cp.auth_jti_seen FROM PUBLIC;
                GRANT SELECT, INSERT, UPDATE, DELETE ON aifina_cp.auth_jti_seen TO aifina_cp_runtime;
",
            );
            return true;
        }
        false
    }

    fn append_pg_tenant_policy(&self, t: &TableSpec, out: &mut String) {
        crate::migration_tables::append_tenant_policy(t, out);
    }

    fn append_pg_after_triggers(&self, t: &TableSpec, out: &mut String) {
        crate::reghub_tables::delivery_triggers(t.name, out, true);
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

        crate::finbridge_tables::append_history_guards(t, out, true);
        crate::stock_tables::guard_origin(t, out, true);
        out.push_str(crate::agent_tables::guards(t.name, true));
        if t.name == "trs_payment_instruction" {
            out.push_str(include_str!("treasury_visibility.sql"));
        }
        if t.name == "kk_legal_cross_ref_edges" {
            out.push_str(&crate::legal_tables::pg_installer());
        }
        crate::entity_envelope::AxiomaEntityEnvelope::append_pg_initplan_rls(t, out);
    }

    fn append_sqlite_after_triggers(&self, t: &TableSpec, out: &mut String) {
        crate::reghub_tables::delivery_triggers(t.name, out, false);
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

        crate::finbridge_tables::append_history_guards(t, out, false);
        crate::stock_tables::guard_origin(t, out, false);
        out.push_str(crate::agent_tables::guards(t.name, false));
    }
}

/// Thin AiFina facade around [`erp_sdk_schema_gen::DualDbDdlCompiler`] with [`AifinaDdlHooks`].
pub struct DualDbDdlCompiler;

const ENV_SENTINEL: &str = "ext_axioma_envelope_sentinel_tbl";
fn bridge_sql(
    t: &TableSpec,
    dst: &str,
    run: impl FnOnce(&TableSpec) -> Result<String, SchemaGenError>,
) -> Result<String, SchemaGenError> {
    let keep = dst == t.name
        && !(t.name.starts_with("axioma_")
            || t.name.starts_with("ent_")
            || matches!(
                t.name,
                "ai_chat_thread" | "ai_chat_message" | "ai_chat_tool_call" | "ai_chat_ui_directive"
            ));
    if !is_valid_sql_ident(t.name) || keep {
        return run(t);
    }
    let mut b = t.clone();
    b.name = ENV_SENTINEL;
    run(&b).map(|s| s.replace(ENV_SENTINEL, dst)).map_err(|e| {
        let SchemaGenError::InvalidTableSpec { detail, .. } = e;
        SchemaGenError::InvalidTableSpec {
            table: t.name.to_owned(),
            detail,
        }
    })
}

impl DualDbDdlCompiler {
    /// Validates structural, namespace, `SyncClass`, PII Vault, and parity invariants.
    pub fn validate(t: &TableSpec) -> Result<(), SchemaGenError> {
        use erp_sdk_schema_gen::DualDbDdlCompiler as B;
        bridge_sql(t, t.name, |s| B::validate(s).map(|()| String::new())).map(|_| ())
    }

    /// Column declaration used for PostgreSQL installation and additive upgrades.
    #[must_use]
    pub fn pg19_column(c: &ColumnSpec) -> String {
        erp_sdk_schema_gen::DualDbDdlCompiler::pg19_column(c)
    }

    /// Column declaration used for SQLite `STRICT` installation and additive upgrades.
    #[must_use]
    pub fn sqlite_strict_column(c: &ColumnSpec) -> String {
        erp_sdk_schema_gen::DualDbDdlCompiler::sqlite_strict_column(c)
    }

    /// Compiles a single [`TableSpec`] into PostgreSQL 19.0 DDL with AiFina hooks.
    pub fn compile_pg19(t: &TableSpec) -> Result<String, SchemaGenError> {
        use erp_sdk_schema_gen::DualDbDdlCompiler as B;
        bridge_sql(t, t.name, |s| {
            B::compile_pg19_with_hooks(s, &AifinaDdlHooks)
        })
    }

    /// Compiles a single [`TableSpec`] into SQLite 3.54+ `STRICT` DDL with AiFina hooks.
    pub fn compile_sqlite_strict(t: &TableSpec) -> Result<String, SchemaGenError> {
        use crate::entity_envelope::AxiomaEntityEnvelope as E;
        use erp_sdk_schema_gen::DualDbDdlCompiler as B;
        let env = E::validate_table(t).is_ok();
        let dst = if env {
            format!("_raw_{}", t.name)
        } else {
            t.name.into()
        };
        let f = |s: &TableSpec| B::compile_sqlite_strict_with_hooks(s, &AifinaDdlHooks);
        let mut sql = bridge_sql(t, &dst, f)?;
        if env {
            E::append_sqlite_isolated_view(t, &mut sql);
        }
        Ok(sql)
    }

    pub(crate) fn sqlite_table(t: &TableSpec) -> Result<String, SchemaGenError> {
        use erp_sdk_schema_gen::DualDbDdlCompiler as B;
        bridge_sql(t, t.name, |s| {
            B::sqlite_table_with_hooks(s, &AifinaDdlHooks)
        })
    }
}
