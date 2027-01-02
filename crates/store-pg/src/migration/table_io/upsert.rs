use super::catalog::{ColBindType, MigrationTableMeta};
use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub(crate) struct Statements {
    pg: OnceLock<String>,
    sqlite: OnceLock<String>,
}

impl MigrationTableMeta {
    pub(crate) fn key_cast(&self, key: &str) -> &'static str {
        if self
            .columns
            .iter()
            .any(|c| c.name == key && c.ty == ColBindType::BigInt)
        {
            "::text::bigint"
        } else {
            ""
        }
    }

    pub(crate) fn pg_upsert(&self) -> &str {
        self.upserts.pg.get_or_init(|| self.upsert_sql(true))
    }

    pub(crate) fn sqlite_upsert(&self) -> &str {
        self.upserts.sqlite.get_or_init(|| self.upsert_sql(false))
    }

    fn upsert_sql(&self, postgres: bool) -> String {
        let mut columns: Vec<_> = self.columns.iter().map(|c| c.name.as_str()).collect();
        let mut values: Vec<_> = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, column)| {
                let n = i + 1;
                if !postgres {
                    return format!("?{n}");
                }
                let cast = match column.ty {
                    ColBindType::Numeric => "::TEXT::NUMERIC",
                    ColBindType::Json => "::TEXT::JSONB",
                    ColBindType::Bytea | ColBindType::ByteaAsSqliteText => "::BYTEA",
                    ColBindType::Timestamptz => "::TIMESTAMPTZ",
                    ColBindType::Xid8 => "::TEXT::xid8",
                    ColBindType::Text | ColBindType::BigInt | ColBindType::Bool => "",
                };
                format!("${n}{cast}")
            })
            .collect();

        // New organizations start fenced. Upserts preserve the destination's local fence.
        if self.name == "core_organization" {
            columns.extend(["placement_epoch", "write_fence_state"]);
            values.extend(["1".into(), "'DRAINING_FREEZE'".into()]);
        }
        let updates: Vec<_> = self
            .columns
            .iter()
            .filter(|col| {
                !self.append_only_do_nothing
                    && !self.conflict_cols.contains(&col.name)
                    && col.name != "org_id"
                    && col.name != "id"
            })
            .map(|col| format!("{n} = EXCLUDED.{n}", n = col.name))
            .collect();
        let action = if updates.is_empty() {
            "NOTHING".into()
        } else {
            let mut action = format!("UPDATE SET {}", updates.join(", "));
            if !self.conflict_cols.contains(&self.org_col) {
                action.push_str(&format!(
                    " WHERE {}.{} = EXCLUDED.{}",
                    self.name, self.org_col, self.org_col
                ));
            }
            action
        };
        if !postgres && self.conflict_cols == ["org_id", "seq"] && self.pk_cols == ["seq"] {
            // Reserve a rowid at least as large as the incoming value. Local SDK
            // inserts can still rely on last_insert_rowid() for known_at.
            let index = columns
                .iter()
                .position(|&c| c == "seq")
                .expect("SDK serial column");
            let parameter = index + 1;
            columns[index] = "imported_seq";
            columns.push("local_seq");
            values.push(format!(
                "CASE WHEN ?{parameter} > (SELECT coalesce(max(local_seq),0) FROM {}) THEN ?{parameter} END",
                self.name
            ));
        }
        let conflict = self.conflict_cols.join(", ");
        let schema = if postgres { "public." } else { "" };
        format!(
            "INSERT INTO {schema}{} ({}) VALUES ({}) ON CONFLICT ({}) DO {action}",
            self.name,
            columns.join(", "),
            values.join(", "),
            conflict
        )
    }
}
