use super::{
    ColumnSpec, DualDbDdlCompiler, LogicalType, MutabilityPolicy, SchemaGenError, TableSpec, parity,
};

impl DualDbDdlCompiler {
    /// Column declaration used for installation and additive upgrades.
    pub fn sqlite_strict_column(c: &ColumnSpec) -> String {
        let (ty_sql, collate_sql, auto_chk) = match c.ty {
            LogicalType::PrefixedUlid => (
                "TEXT",
                " COLLATE BINARY",
                Some(format!("length({}) BETWEEN 30 AND 31", c.name)),
            ),
            LogicalType::MoneyMinorI64 | LogicalType::QtyMicroI64 | LogicalType::UnixEpochMsI64 => {
                ("INTEGER", "", None)
            }
            LogicalType::QtyScaled11 => (
                "TEXT",
                " COLLATE BINARY",
                Some(format!(
                    "instr(hex({0}), '00') = 0 AND length(CAST({0} AS BLOB)) = length({0}) AND ({0} = '0' OR (length({0}) BETWEEN 1 AND 28 AND substr({0}, 1, 1) BETWEEN '1' AND '9' AND {0} NOT GLOB '*[^0-9]*') OR (length({0}) BETWEEN 2 AND 29 AND substr({0}, 1, 1) = '-' AND substr({0}, 2, 1) BETWEEN '1' AND '9' AND substr({0}, 2) NOT GLOB '*[^0-9]*'))",
                    c.name
                )),
            ),
            LogicalType::BusinessDate => (
                "TEXT",
                " COLLATE BINARY",
                Some(format!(
                    "length({0}) = 10 AND date({0}, '+0 days') IS {0}",
                    c.name
                )),
            ),
            LogicalType::BoolFlag => ("INTEGER", "", Some(format!("{} IN (0, 1)", c.name))),
            LogicalType::SignedJcsText | LogicalType::SearchableJson => (
                "TEXT",
                "",
                // RFC 8259 text check (`json_valid(col) = 1`; NEVER flag 8 which expects binary JSONB!)
                Some(format!("json_valid({}) = 1", c.name)),
            ),
            LogicalType::CanonicalText => ("TEXT", " COLLATE BINARY", None),
            LogicalType::DigestBlob => ("BLOB", "", None),
            LogicalType::SnapshotXid => ("TEXT", "", None),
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
            .default_sqlite
            .map_or(String::new(), |d| format!(" DEFAULT {d}"));
        format!(
            "{} {}{}{}{}{}",
            c.name, ty_sql, null_sql, collate_sql, def_sql, chk_sql
        )
    }

    pub(crate) fn sqlite_table(t: &TableSpec) -> Result<String, SchemaGenError> {
        Self::validate(t)?;
        let mut out = format!("CREATE TABLE IF NOT EXISTS {} (\n", t.name);

        for c in &t.columns {
            out.push_str(&format!("    {},\n", Self::sqlite_strict_column(c)));
        }

        out.push_str(&format!("    PRIMARY KEY ({})", t.primary_key.join(", ")));
        crate::asset_tables::append_constraints(t.name, &mut out, false);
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
        crate::edo_tables::append_sqlite_id_checks(t, &mut out);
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
        crate::month_close_tables::append_table_checks(t.name, &mut out);
        out.push_str(crate::payroll_tables::foreign_keys(t.name));
        out.push_str(crate::payroll_tables::table_checks(t.name));
        out.push_str(crate::tax_tables::constraints(t));
        crate::regcloud_tables::append_foreign_keys(t.name, &mut out);
        crate::ru_tks_tables::append_foreign_keys(t.name, &mut out);
        crate::bank_tables::append_constraints(t.name, &mut out, false);
        out.push_str(crate::ru_vat_tables::foreign_keys(t.name));
        out.push_str(&crate::ru_usn_tables::constraints(t.name));
        out.push_str(&crate::ru_regimes_tables::constraints(t.name));
        out.push_str(crate::ru_vat_tables::sqlite_table_checks(t.name));

        for constraint in &t.constraints {
            let clause = constraint.clause_sqlite.unwrap_or(constraint.clause_pg);
            if !clause.trim().is_empty() {
                out.push_str(&format!(",\n    CONSTRAINT {} {}", constraint.name, clause));
            }
        }

        match t.mutability {
            MutabilityPolicy::DeferredSealHeader {
                seal_table,
                key_columns,
            } if seal_table == "fin_entry_seal" && key_columns == ["org_id", "seal_entry_id"] => {
                out.push_str(
                    ",\n    CHECK (seal_entry_id = id),\
                     \n    FOREIGN KEY (org_id, seal_entry_id) \
                     REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
                );
            }
            MutabilityPolicy::DeferredSealHeader {
                seal_table,
                key_columns,
            } => {
                let cols = key_columns.join(", ");
                out.push_str(&format!(
                    ",\n    CONSTRAINT fk_{n}_{seal_table}_seal FOREIGN KEY ({cols}) \
                     REFERENCES {seal_table} ({cols}) DEFERRABLE INITIALLY DEFERRED",
                    n = t.name,
                ));
            }
            MutabilityPolicy::LedgerSealedHeader => {
                out.push_str(
                    ",\n    CHECK (seal_entry_id = id),\
                     \n    FOREIGN KEY (org_id, seal_entry_id) \
                     REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED",
                );
            }
            _ => {}
        }

        if let MutabilityPolicy::TemporalSupersedeOnly {
            valid_from_col,
            valid_to_col,
            ..
        } = t.mutability
        {
            if t.rls.tenant_scoped {
                out.push_str(&format!(
                    ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                     \n    CHECK ({vt} IS NULL OR {vt} > {vf}),\
                     \n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES {n} (org_id, id) DEFERRABLE INITIALLY DEFERRED",
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                ));
            } else {
                out.push_str(&format!(
                    ",\n    CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL)),\
                     \n    CHECK ({vt} IS NULL OR {vt} > {vf}),\
                     \n    FOREIGN KEY (superseded_by_id) REFERENCES {n} (id) DEFERRABLE INITIALLY DEFERRED",
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                ));
            }
        }

        out.push_str("\n) STRICT;\n");
        out.push_str(&crate::legal_tables::sqlite_guard(t));
        Ok(out)
    }

    /// Compiles a single [`TableSpec`] into deterministic SQLite 3.54+ `STRICT` DDL, indexes,
    /// `DEFERRABLE INITIALLY DEFERRED` FK parity (`T12`), and WORM / full-column supersede triggers.
    pub fn compile_sqlite_strict(t: &TableSpec) -> Result<String, SchemaGenError> {
        let mut out = Self::sqlite_table(t)?;

        // Secondary & partial unique indexes (`T10`)
        for idx in &t.indexes {
            let uniq = if idx.unique { "UNIQUE " } else { "" };
            let where_sql = idx
                .where_clause
                .map_or(String::new(), |w| format!(" WHERE ({w})"));
            out.push_str(&format!(
                "CREATE {uniq}INDEX IF NOT EXISTS {idx_name} ON {n} ({cols}){where_sql};\n",
                idx_name = idx.name,
                n = t.name,
                cols = idx.columns.join(", "),
            ));
        }

        // Parity WORM / full-column temporal supersede triggers (`DDL 00 §5.3-5.4`)
        match t.mutability {
            MutabilityPolicy::AppendOnlyWorm
            | MutabilityPolicy::DeferredSealHeader { .. }
            | MutabilityPolicy::LedgerSealedHeader => {
                out.push_str(&format!(
                    "CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_{n}_upd BEFORE UPDATE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n\
                     CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_{n}_del BEFORE DELETE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
                    n = t.name
                ));
            }
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col,
                valid_from_col,
                valid_to_col,
            } => {
                let col_guards: Vec<String> = t
                    .columns
                    .iter()
                    .filter(|c| c.name != "superseded_by_id" && c.name != "superseded_at")
                    .map(|c| format!("NEW.{0} IS NOT OLD.{0}", c.name))
                    .collect();
                let org_match = if t.rls.tenant_scoped {
                    "e.org_id = NEW.org_id AND "
                } else if t.rls.shared_nullable_org {
                    "e.org_id IS NEW.org_id AND "
                } else {
                    ""
                };
                let scope_match = scope_key_col
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|c| format!("e.{c} = NEW.{c}"))
                    .collect::<Vec<_>>()
                    .join(" AND ");
                out.push_str(&format!(
                    "CREATE TRIGGER IF NOT EXISTS trg_sqlite_{n}_no_overlap BEFORE INSERT ON {n} FOR EACH ROW \
                     WHEN NEW.superseded_by_id IS NULL BEGIN \
                       SELECT CASE WHEN EXISTS (\
                         SELECT 1 FROM {n} e \
                         WHERE {org_match}{scope_match} AND e.superseded_by_id IS NULL \
                           AND (e.{vt} IS NULL OR NEW.{vf} < e.{vt}) \
                           AND (NEW.{vt} IS NULL OR e.{vf} < NEW.{vt})\
                       ) THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01') END; END;\n\
                     CREATE TRIGGER IF NOT EXISTS trg_sqlite_{n}_no_overlap_upd BEFORE UPDATE ON {n} FOR EACH ROW \
                     WHEN NEW.superseded_by_id IS NULL BEGIN \
                       SELECT CASE WHEN EXISTS (\
                         SELECT 1 FROM {n} e \
                         WHERE e.id <> OLD.id AND {org_match}{scope_match} AND e.superseded_by_id IS NULL \
                           AND (e.{vt} IS NULL OR NEW.{vf} < e.{vt}) \
                           AND (NEW.{vt} IS NULL OR e.{vf} < NEW.{vt})\
                       ) THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01') END; END;\n\
                     CREATE TRIGGER IF NOT EXISTS trg_sqlite_{n}_supersede_only BEFORE UPDATE ON {n} FOR EACH ROW \
                     WHEN OLD.superseded_by_id IS NOT NULL OR NEW.superseded_by_id IS NULL \
                       OR NEW.superseded_at IS NULL OR {guards} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN'); END;\n\
                     CREATE TRIGGER IF NOT EXISTS trg_sqlite_worm_{n}_del BEFORE DELETE ON {n} \
                     BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
                    n = t.name,
                    vf = valid_from_col,
                    vt = valid_to_col,
                    guards = col_guards.join(" OR "),
                ));
            }
            MutabilityPolicy::MutableTenant { .. } => {}
        }

        if t.rls.shared_nullable_org {
            out.push_str(&format!(
                "CREATE TRIGGER IF NOT EXISTS trg_sqlite_shared_global_{n}_upd BEFORE UPDATE ON {n} FOR EACH ROW \
                 WHEN OLD.org_id IS NULL BEGIN SELECT RAISE(ABORT, 'ERR_SHARED_GLOBAL_ROW_IMMUTABLE'); END;\n\
                 CREATE TRIGGER IF NOT EXISTS trg_sqlite_shared_global_{n}_del BEFORE DELETE ON {n} FOR EACH ROW \
                 WHEN OLD.org_id IS NULL BEGIN SELECT RAISE(ABORT, 'ERR_SHARED_GLOBAL_ROW_IMMUTABLE'); END;\n",
                n = t.name
            ));
        }

        // T12 Parity End-of-Batch Dual-Balance & Post-Seal Append Guards (`DDL 00 §5.1`, `0004.sql`)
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

        crate::finbridge_tables::append_history_guards(t, &mut out, false);
        crate::stock_tables::guard_origin(t, &mut out, false);
        out.push_str(crate::agent_tables::guards(t.name, false));
        parity::validate_sqlite_text_json_only(&out, t.name)?;
        parity::validate_no_cascade_on_synced(t, &out)?;
        Ok(out)
    }
}
