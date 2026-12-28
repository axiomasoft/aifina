//! Exact changes between the published 0003 and the current schema.
//! Reconstruct the released files without changing the current SDK compiler.
use crate::{DualDbDdlCompiler, SchemaGenError, TableSpec, schemas::core::sync};

const SHARED: [&str; 6] = [
    "authz_role",
    "authz_policy",
    "authz_sod_rule",
    "ext_field_def",
    "tax_regime",
    "tax_rule",
];

fn invalid(detail: String) -> SchemaGenError {
    SchemaGenError::InvalidTableSpec {
        table: "0003".into(),
        detail,
    }
}

#[derive(Clone, Copy)]
enum Target {
    Published,
    #[cfg(test)]
    Current,
}

impl Target {
    fn replace(
        self,
        sql: &mut String,
        old: &str,
        new: &str,
        expected: usize,
    ) -> Result<(), SchemaGenError> {
        let (from, to) = match self {
            Self::Published => (new, old),
            #[cfg(test)]
            Self::Current => (old, new),
        };
        let count = sql.matches(from).count();
        if count != expected {
            let label = from.lines().next().unwrap_or_default();
            return Err(invalid(format!(
                "expected {expected} occurrences of {label}, found {count}"
            )));
        }
        *sql = sql.replace(from, to);
        Ok(())
    }

    fn sqlite(self, sql: &str) -> Result<String, SchemaGenError> {
        let mut sql = match self {
            Self::Published => crate::release_identifiers::published(sql, 1391)?,
            #[cfg(test)]
            Self::Current => crate::release_identifiers::strict(sql, 1391),
        };
        self.replace(
            &mut sql,
            "_supersede_only BEFORE UPDATE",
            "_supersede_only_v2 BEFORE UPDATE",
            24,
        )?;
        self.replace(&mut sql, "OR NEW.superseded_by_id IS NULL OR NEW.superseded_at IS NULL",
            "OR NEW.superseded_by_id IS NULL OR NEW.superseded_by_id = OLD.id OR NEW.superseded_at IS NULL", 24)?;
        for table in SHARED {
            let prefix = format!("CREATE TRIGGER IF NOT EXISTS trg_sqlite_shared_global_{table}");
            let abort = "BEGIN SELECT RAISE(ABORT, 'ERR_SHARED_GLOBAL_ROW_IMMUTABLE'); END;";
            let old = format!(
                "{prefix}_upd BEFORE UPDATE ON {table} FOR EACH ROW WHEN OLD.org_id IS NULL {abort}\n\
                {prefix}_del BEFORE DELETE ON {table} FOR EACH ROW WHEN OLD.org_id IS NULL {abort}"
            );
            let new = format!(
                "{prefix}_upd_v2 BEFORE UPDATE ON {table} FOR EACH ROW WHEN OLD.org_id IS NULL OR NEW.org_id IS NOT OLD.org_id {abort}\n\
                {prefix}_del_v2 BEFORE DELETE ON {table} FOR EACH ROW WHEN 1 {abort}\n\
                {prefix}_ins BEFORE INSERT ON {table} FOR EACH ROW WHEN EXISTS (SELECT 1 FROM {table} e WHERE e.id IS NEW.id AND (e.org_id IS NULL OR e.org_id IS NOT NEW.org_id)) {abort}"
            );
            self.replace(&mut sql, &old, &new, 1)?;
        }
        Ok(sql)
    }

    fn guards(self, sql: &mut String, pg: bool) -> Result<(), SchemaGenError> {
        if pg {
            for table in SHARED.into_iter().chain([
                "sync_tenant_seq",
                "sync_devices",
                "sync_command_inbox",
                "sync_conflicts",
                "sync_snapshots",
                "cas_objects",
            ]) {
                let grant = format!(
                    "GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE public.{table} TO axioma_app;"
                );
                self.replace(sql, &grant, &grant.replace(", DELETE", ""), 1)?;
            }
        } else {
            *sql = self.sqlite(sql)?;
        }
        self.replace(
            sql,
            "status IN ('RECONCILED','SUBSET_SUM_PROVISIONAL','DISCREPANCY_HOLD')",
            "status IN ('RECONCILED','PROVISIONAL','SUBSET_SUM_PROVISIONAL','DISCREPANCY_HOLD')",
            1,
        )
    }

    // Match each forward installer in full, including its position and all policies.
    // The SQLite RegHub and sync sections are adjacent and share an anchor.
    fn tables(self, sql: &mut String, pg: bool) -> Result<usize, SchemaGenError> {
        let schema = if pg { "public." } else { "" };
        let header = |name: &str| format!("-- Table: {schema}{name}\n");
        let compile = if pg {
            DualDbDdlCompiler::compile_pg19
        } else {
            DualDbDdlCompiler::compile_sqlite_strict
        };
        let mut groups = [
            (
                header("doc_supplier_item_map"),
                select(crate::primary_doc_tables::tables(), &["doc_primary_cash"])?,
            ),
            (
                header("agt_session"),
                select(
                    crate::ai_chat_tables(),
                    &[
                        "ai_chat_thread",
                        "ai_chat_message",
                        "ai_chat_tool_call",
                        "ai_chat_ui_directive",
                    ],
                )?,
            ),
            (
                header(if pg { "sync_tenant_seq" } else { "sync_state" }),
                select(
                    crate::reghub_tables::tables(),
                    &["reghub_capability_tokens", "reghub_delivery"],
                )?,
            ),
            (
                header(if pg {
                    "reg_period_pack_pins"
                } else {
                    "sync_state"
                }),
                select(
                    sync::pg_server_tables(),
                    &[sync::SYNC_SEQUENCE_TABLE, sync::SYNC_ENTITY_CHANGELOG_TABLE],
                )?,
            ),
            (
                if pg {
                    crate::METADATA_PG_GUARDS
                } else {
                    crate::METADATA_SQLITE_GUARDS
                }
                .to_owned(),
                select(
                    crate::entity_envelope::extension_isolation_tables(),
                    &["axioma_ref_tombstone", "ext_quarantine_backlog"],
                )?,
            ),
        ];
        if matches!(self, Self::Published) {
            groups.reverse();
        }
        let mut added = 0;
        for (anchor, specs) in groups {
            let mut block = String::new();
            for spec in specs {
                block.push_str(&header(spec.name));
                block.push_str(&compile(&spec)?);
                block.push('\n');
                added += 1;
            }
            block.push_str(&anchor);
            self.replace(sql, &anchor, &block, 1)?;
        }
        Ok(added)
    }
}

fn select(mut tables: Vec<TableSpec>, names: &[&str]) -> Result<Vec<TableSpec>, SchemaGenError> {
    names
        .iter()
        .map(|name| {
            let i = tables
                .iter()
                .position(|s| s.name == *name)
                .ok_or_else(|| invalid(format!("missing forward table {name}")))?;
            Ok(tables.remove(i))
        })
        .collect()
}

/// Reproduce the released SQL from the current compiler without reading any SQL file.
pub(crate) fn published(mut sql: String, pg: bool) -> Result<(String, usize), SchemaGenError> {
    let added = Target::Published.tables(&mut sql, pg)?;
    Target::Published.guards(&mut sql, pg)?;
    Ok((sql, added))
}

#[cfg(test)]
pub(crate) static SQLITE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    Target::Current
        .sqlite(include_str!(
            "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))
        .expect("published SQLite guards")
});

#[cfg(test)]
pub(crate) fn baseline(mut sql: String, pg: bool) -> Result<String, SchemaGenError> {
    Target::Current.guards(&mut sql, pg)?;
    Target::Current.tables(&mut sql, pg)?;
    Ok(sql)
}
