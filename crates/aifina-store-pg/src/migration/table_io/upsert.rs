use super::catalog::{ColBindType, MigrationTableMeta};
use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub(crate) struct Statements {
    pg: OnceLock<String>,
    sqlite: OnceLock<String>,
}

impl MigrationTableMeta {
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
            format!("UPDATE SET {}", updates.join(", "))
        };
        let schema = if postgres { "public." } else { "" };
        format!(
            "INSERT INTO {schema}{} ({}) VALUES ({}) ON CONFLICT ({}) DO {action}",
            self.name,
            columns.join(", "),
            values.join(", "),
            self.conflict_cols.join(", ")
        )
    }
}
