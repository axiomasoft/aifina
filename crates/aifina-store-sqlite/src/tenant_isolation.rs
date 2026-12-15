//! SQLite 3.54+ static `SQLITE_DENY` authorizer (fires on `prepare`), non-`DETERMINISTIC`
//! tenant-context UDFs, and prepared-statement cache flush on context switch.
#![deny(unsafe_code)]

use std::sync::{Arc, RwLock};

use rusqlite::{
    Connection, Error as RusqliteError,
    functions::FunctionFlags,
    hooks::{AuthAction, AuthContext, Authorization},
};

/// Active tenant/org/sensitivity/direction security context for a SQLite connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SqliteSecurityContext {
    /// Active tenant ULID (`ten_...`); empty fails closed (`NULL`).
    pub tenant_id: String,
    /// Active organization ULID (`org_...`); empty fails closed (`NULL`).
    pub org_id: String,
    /// Whether sensitive rows (`is_sensitive = 1`) are visible.
    pub read_sensitive: bool,
    /// Comma-separated visible direction IDs or `"*"` for all; empty fails closed.
    pub visible_direction_ids: String,
}

impl SqliteSecurityContext {
    /// Evaluates direction visibility without wildcard expansion on empty scopes.
    #[must_use]
    pub fn direction_allowed(&self, scope: Option<&str>) -> bool {
        let Some(s) = scope.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if s == "*" {
            return true;
        }
        let v = self.visible_direction_ids.trim();
        !v.is_empty() && (v == "*" || v.split(',').map(str::trim).any(|t| t == "*" || t == s))
    }
}

/// Connection-bound security context handle with statement-cache invalidation.
#[derive(Clone, Debug)]
pub struct SqliteTenantGuard(Arc<RwLock<SqliteSecurityContext>>);

impl SqliteTenantGuard {
    /// Switches tenant context and flushes the prepared statement cache.
    pub fn switch_context(
        &self,
        conn: &Connection,
        next: SqliteSecurityContext,
    ) -> rusqlite::Result<()> {
        *self.0.write().map_err(|_| RusqliteError::InvalidQuery)? = next;
        conn.flush_prepared_statement_cache();
        Ok(())
    }
}

fn static_deny_authorizer(ctx: AuthContext<'_>) -> Authorization {
    use AuthAction::{
        Delete, Function, Insert, Pragma, Read, Recursive, Savepoint, Select, Transaction, Update,
    };
    let ok = match ctx.action {
        Select
        | Transaction { .. }
        | Savepoint { .. }
        | Function { .. }
        | Recursive
        | Pragma {
            pragma_value: None, ..
        } => true,
        Read { table_name, .. }
        | Insert { table_name }
        | Update { table_name, .. }
        | Delete { table_name } => {
            let l = table_name.to_ascii_lowercase();
            ctx.accessor.is_some() || !(l.starts_with("_raw_") || l.starts_with("sqlite_"))
        }
        _ => false,
    };
    if ok {
        Authorization::Allow
    } else {
        Authorization::Deny
    }
}

/// Installs the static `SQLITE_DENY` authorizer (fires on `prepare`), registers 4 non-`DETERMINISTIC`
/// UDFs (`SQLITE_UTF8` without `SQLITE_DETERMINISTIC`), and flushes the prepared statement cache.
pub fn install_tenant_isolation(
    conn: &mut Connection,
    initial: SqliteSecurityContext,
) -> rusqlite::Result<SqliteTenantGuard> {
    let st = Arc::new(RwLock::new(initial));
    let f = FunctionFlags::SQLITE_UTF8;
    let get = |h: &Arc<RwLock<SqliteSecurityContext>>, pick: fn(&SqliteSecurityContext) -> &str| {
        h.read()
            .ok()
            .map(|c| pick(&c).to_owned())
            .filter(|s| !s.trim().is_empty())
    };
    let (s1, s2, s3, s4) = (st.clone(), st.clone(), st.clone(), st.clone());
    conn.create_scalar_function("axioma_current_tenant_id", 0, f, move |_| {
        Ok(get(&s1, |c| &c.tenant_id))
    })?;
    conn.create_scalar_function("axioma_current_org_id", 0, f, move |_| {
        Ok(get(&s2, |c| &c.org_id))
    })?;
    conn.create_scalar_function("axioma_can_read_sensitive", 0, f, move |_| {
        Ok(i64::from(s3.read().ok().is_some_and(|g| g.read_sensitive)))
    })?;
    conn.create_scalar_function("axioma_direction_allowed", 1, f, move |ctx| {
        let sc: Option<String> = ctx.get(0)?;
        Ok(i64::from(
            s4.read()
                .ok()
                .is_some_and(|g| g.direction_allowed(sc.as_deref())),
        ))
    })?;
    conn.authorizer(Some(static_deny_authorizer))?;
    conn.flush_prepared_statement_cache();
    Ok(SqliteTenantGuard(st))
}

/// Builds a tenant-isolated SQLite `VIEW` + `INSTEAD OF INSERT` trigger over a `_raw_*` table.
#[must_use]
pub fn compile_sqlite_envelope_view_sql(raw: &str, view: &str, cols: &[&str]) -> String {
    let list = cols.join(", ");
    let vals = cols
        .iter()
        .map(|c| format!("NEW.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "CREATE VIEW IF NOT EXISTS {view} AS SELECT {list} FROM {raw} WHERE tenant_id=axioma_current_tenant_id() AND (is_sensitive=0 OR axioma_can_read_sensitive()=1) AND axioma_direction_allowed(direction_scope)=1;\n\
         CREATE TRIGGER IF NOT EXISTS trg_{view}_ins INSTEAD OF INSERT ON {view} FOR EACH ROW BEGIN \
         SELECT CASE WHEN axioma_current_tenant_id() IS NULL OR NEW.tenant_id<>axioma_current_tenant_id() THEN RAISE(ABORT,'ERR_SQLITE_RLS_TENANT_VIOLATION') END; \
         SELECT CASE WHEN NEW.is_sensitive=1 AND axioma_can_read_sensitive()<>1 THEN RAISE(ABORT,'ERR_SQLITE_RLS_SENSITIVE_VIOLATION') END; \
         SELECT CASE WHEN axioma_direction_allowed(NEW.direction_scope)<>1 THEN RAISE(ABORT,'ERR_SQLITE_RLS_DIRECTION_VIOLATION') END; \
         INSERT INTO {raw} ({list}) VALUES ({vals}); END;\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{ErrorCode, params};

    #[test]
    fn sqlite_static_deny_authorizer_and_non_deterministic_tenant_isolation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut conn = Connection::open_in_memory()?;
        let cols = &[
            "tenant_id",
            "ref_id",
            "display_name",
            "is_sensitive",
            "direction_scope",
            "row_version",
            "sync_class",
        ];
        conn.execute_batch("CREATE TABLE _raw_ent_tombstone (tenant_id TEXT NOT NULL, ref_id TEXT NOT NULL, display_name TEXT NOT NULL, is_sensitive INTEGER NOT NULL DEFAULT 0 CHECK (is_sensitive IN (0,1)), direction_scope TEXT NOT NULL DEFAULT '*', row_version INTEGER NOT NULL DEFAULT 1, sync_class TEXT NOT NULL DEFAULT 'REF_DOWNSTREAM', PRIMARY KEY (tenant_id, ref_id)) STRICT;")?;
        conn.execute_batch(&compile_sqlite_envelope_view_sql(
            "_raw_ent_tombstone",
            "ent_tombstone",
            cols,
        ))?;
        let (t1, t2) = (
            "ten_01J00000000000000000000001",
            "ten_01J00000000000000000000002",
        );
        let (o1, o2) = (
            "org_01J00000000000000000000001",
            "org_01J00000000000000000000002",
        );
        for (k, n, s, d) in [
            (1, "T1-Pub", 0, "*"),
            (2, "T1-Sec", 1, "dir_A"),
            (3, "T2-Pub", 0, "dir_B"),
            (4, "T2-Sec", 1, "dir_B"),
        ] {
            let t = if k < 3 { t1 } else { t2 };
            conn.execute("INSERT INTO _raw_ent_tombstone (tenant_id,ref_id,display_name,is_sensitive,direction_scope) VALUES (?1,?2,?3,?4,?5)", params![t, format!("prj_01J0000000000000000000000{k}"), n, s, d])?;
        }
        let ctx = |t: &str, o: &str, read_sensitive, d: &str| SqliteSecurityContext {
            tenant_id: t.into(),
            org_id: o.into(),
            read_sensitive,
            visible_direction_ids: d.into(),
        };
        let guard = install_tenant_isolation(&mut conn, ctx(t1, o1, true, "*"))?;
        for sql in [
            "CREATE TABLE rogue (id TEXT) STRICT",
            "ALTER TABLE _raw_ent_tombstone ADD COLUMN x TEXT",
            "DROP TABLE _raw_ent_tombstone",
            "DROP VIEW ent_tombstone",
            "ATTACH DATABASE ':memory:' AS leaked",
            "SELECT * FROM _raw_ent_tombstone",
            "INSERT INTO _raw_ent_tombstone (tenant_id,ref_id,display_name) VALUES ('t','r','x')",
            "SELECT name FROM sqlite_schema",
            "PRAGMA foreign_keys = OFF",
        ] {
            assert_eq!(
                conn.prepare(sql).err().ok_or(sql)?.sqlite_error_code(),
                Some(ErrorCode::AuthorizationForStatementDenied)
            );
        }
        let read = |c: &Connection| -> rusqlite::Result<Vec<String>> {
            let mut st =
                c.prepare_cached("SELECT display_name FROM ent_tombstone ORDER BY ref_id")?;
            st.query_map([], |r| r.get::<_, String>(0))?.collect()
        };
        assert_eq!(read(&conn)?, vec!["T1-Pub", "T1-Sec"]);
        guard.switch_context(&conn, ctx(t2, o2, false, "dir_B"))?;
        assert_eq!(read(&conn)?, vec!["T2-Pub"]);
        let fail_closed: (i64, i64) = conn.query_row(
            "SELECT axioma_direction_allowed(NULL), axioma_direction_allowed('')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(fail_closed, (0, 0));
        assert!(conn.execute("INSERT INTO ent_tombstone VALUES (?1,'prj_01J00000000000000000000099','X',0,'dir_B',1,'REF_DOWNSTREAM')", params![t1]).err().ok_or("x")?.to_string().contains("ERR_SQLITE_RLS_TENANT_VIOLATION"));
        assert!(conn.execute("INSERT INTO ent_tombstone VALUES (?1,'prj_01J00000000000000000000098','S',1,'dir_B',1,'REF_DOWNSTREAM')", params![t2]).err().ok_or("s")?.to_string().contains("ERR_SQLITE_RLS_SENSITIVE_VIOLATION"));
        guard.switch_context(&conn, SqliteSecurityContext::default())?;
        assert!(read(&conn)?.is_empty());
        Ok(())
    }
}
