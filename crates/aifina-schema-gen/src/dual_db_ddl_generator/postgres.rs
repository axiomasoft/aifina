use super::{
    ColumnSpec, DualDbDdlCompiler, LogicalType, MutabilityPolicy, SchemaGenError, TableSpec, parity,
};
use crate::rls_compiler::compile_pg19_rls_block;

impl DualDbDdlCompiler {
    /// Column declaration used for installation and additive upgrades.
    pub fn pg19_column(c: &ColumnSpec) -> String {
        let (ty_sql, auto_chk) = if c.semantic == Some(parity::ColumnSemantic::FxRateNumeric) {
            ("NUMERIC(20, 10)", None)
        } else {
            match c.ty {
                LogicalType::PrefixedUlid => (
                    r#"TEXT COLLATE "C""#,
                    Some(format!(
                        "{} ~ '^[a-z]{{3,4}}_[0-7][0-9A-HJKMNP-TV-Z]{{25}}$'",
                        c.name
                    )),
                ),
                LogicalType::MoneyMinorI64
                | LogicalType::QtyMicroI64
                | LogicalType::UnixEpochMsI64 => ("BIGINT", None),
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
            }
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

    /// Compiles a single [`TableSpec`] into deterministic PostgreSQL 19.0 DDL, Paired `FORCE RLS`,
    /// indexes, and WORM / temporal triggers.
    pub fn compile_pg19(t: &TableSpec) -> Result<String, SchemaGenError> {
        Self::validate(t)?;
        let mut out = format!("CREATE TABLE IF NOT EXISTS {}.{} (\n", t.schema, t.name);

        for c in &t.columns {
            out.push_str(&format!("    {},\n", Self::pg19_column(c)));
        }

        out.push_str(&format!("    PRIMARY KEY ({})", t.primary_key.join(", ")));
        crate::asset_tables::append_constraints(t.name, &mut out, true);
        out.push_str(crate::agent_tables::foreign_keys(t.name));
        out.push_str(crate::legal_tables::foreign_keys(t.name));
        crate::finbridge_tables::append_constraints(t, &mut out);
        crate::catering_tables::constraints(t.name, &mut out);
        crate::construction_tables::constraints(t.name, &mut out);
        crate::seller_report_tables::append_constraints(t.name, &mut out);
        crate::holding_tables::append_constraints(t.name, &mut out);
        crate::reghub_tables::append_constraints(t.name, &mut out);
        crate::migration_tables::append_foreign_keys(t.name, &mut out);
        crate::stock_tables::append_constraints(t.name, &mut out);
        out.push_str(crate::metadata_tables::foreign_keys(t.name));
        crate::primary_doc_tables::append_constraints(t.name, &mut out);
        crate::edo_tables::append_foreign_keys(t.name, &mut out);
        out.push_str(crate::universal_journal_tables::references(t.name));
        out.push_str(crate::period_tables::constraints(t.name));
        out.push_str(crate::coa_dimensions_tables::foreign_keys(t.name));
        out.push_str(crate::coa_dimensions_tables::pg_table_checks(t.name));
        out.push_str(crate::settlement_tables::foreign_keys(t.name));
        out.push_str(crate::settlement_tables::table_checks(t.name));
        out.push_str(crate::fx_revaluation_tables::foreign_keys(t.name));
        out.push_str(crate::fx_revaluation_tables::table_checks(t.name));
        out.push_str(crate::month_close_tables::foreign_keys(t.name));
        crate::month_close_tables::append_table_checks(t.name, &mut out);
        out.push_str(crate::payroll_tables::foreign_keys(t.name));
        out.push_str(crate::payroll_tables::table_checks(t.name));
        out.push_str(crate::tax_tables::constraints(t));
        crate::regcloud_tables::append_foreign_keys(t.name, &mut out);
        crate::ru_tks_tables::append_foreign_keys(t.name, &mut out);
        crate::bank_tables::append_constraints(t.name, &mut out, true);
        out.push_str(crate::ru_vat_tables::foreign_keys(t.name));
        out.push_str(&crate::ru_usn_tables::constraints(t.name));
        out.push_str(&crate::ru_regimes_tables::constraints(t.name));
        out.push_str(crate::ru_vat_tables::pg_table_checks(t.name));

        for constraint in &t.constraints {
            out.push_str(&format!(
                ",\n    CONSTRAINT {} {}",
                constraint.name, constraint.clause_pg
            ));
        }

        match t.mutability {
            MutabilityPolicy::DeferredSealHeader {
                seal_table,
                key_columns,
            } if seal_table == "fin_entry_seal" && key_columns == ["org_id", "seal_entry_id"] => {
                out.push_str(&format!(
                    ",\n    CONSTRAINT chk_{n}_seal_self CHECK (seal_entry_id = id),\
                     \n    CONSTRAINT fk_fin_entry_seal FOREIGN KEY (org_id, seal_entry_id) \
                     REFERENCES public.fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
                    n = t.name
                ));
            }
            MutabilityPolicy::DeferredSealHeader {
                seal_table,
                key_columns,
            } => {
                let cols = key_columns.join(", ");
                out.push_str(&format!(
                    ",\n    CONSTRAINT fk_{n}_{seal_table}_seal FOREIGN KEY ({cols}) \
                     REFERENCES {s}.{seal_table} ({cols}) DEFERRABLE INITIALLY DEFERRED",
                    s = t.schema,
                    n = t.name,
                ));
            }
            MutabilityPolicy::LedgerSealedHeader => {
                out.push_str(&format!(
                    ",\n    CONSTRAINT chk_{n}_seal_self CHECK (seal_entry_id = id),\
                     \n    CONSTRAINT fk_fin_entry_seal FOREIGN KEY (org_id, seal_entry_id) \
                     REFERENCES public.fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
                    n = t.name
                ));
            }
            _ => {}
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

        let is_fin_entry_seal = matches!(
            t.mutability,
            MutabilityPolicy::LedgerSealedHeader
                | MutabilityPolicy::DeferredSealHeader {
                    seal_table: "fin_entry_seal",
                    key_columns: &["org_id", "seal_entry_id"],
                }
        );
        if is_fin_entry_seal {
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

        // The admission registry belongs to the cluster control plane, which has its own roles.
        if (t.schema, t.name) == ("aifina_cp", "auth_jti_seen") {
            out.push_str("ALTER TABLE aifina_cp.auth_jti_seen OWNER TO aifina_cp_owner;
                REVOKE ALL ON aifina_cp.auth_jti_seen FROM PUBLIC;
                GRANT SELECT, INSERT, UPDATE, DELETE ON aifina_cp.auth_jti_seen TO aifina_cp_runtime;
");
            return Ok(out);
        }

        // Ownership + Paired ENABLE + FORCE RLS strictly compiled via rls_compiler (0 hand-written policies)
        out.push_str(&compile_pg19_rls_block(t));

        // WORM / Supersede / TRUNCATE triggers (idempotent DROP IF EXISTS + CREATE)
        match t.mutability {
            MutabilityPolicy::AppendOnlyWorm
            | MutabilityPolicy::DeferredSealHeader { .. }
            | MutabilityPolicy::LedgerSealedHeader => {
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

        crate::finbridge_tables::append_history_guards(t, &mut out, true);
        crate::stock_tables::guard_origin(t, &mut out, true);
        out.push_str(crate::agent_tables::guards(t.name, true));
        if t.name == "kk_legal_cross_ref_edges" {
            out.push_str(&crate::legal_tables::pg_installer());
        }
        parity::validate_pg18_compat(&out, t.name)?;
        parity::validate_no_cascade_on_synced(t, &out)?;
        Ok(out)
    }
}
