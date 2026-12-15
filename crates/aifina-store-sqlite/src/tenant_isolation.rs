//! SQLite 3.54+ static `SQLITE_DENY` authorizer (fires on `prepare`), non-`DETERMINISTIC`
//! tenant-context UDFs, and prepared-statement cache flush on context switch.
#![deny(unsafe_code)]
use aifina_core::TenantCtx;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, Error as RusqliteError, functions::FunctionFlags};
use std::sync::{Arc, Mutex, RwLock};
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
    /// Builds a fail-closed SQLite security context directly from a verified [`TenantCtx`].
    #[must_use]
    pub fn from_tenant_ctx(c: &TenantCtx) -> Self {
        Self {
            tenant_id: c.tenant_id.as_str().into(),
            org_id: c.org_id.as_str().into(),
            read_sensitive: c.read_sensitive,
            visible_direction_ids: c.visible_direction_ids.clone(),
        }
    }
    /// Evaluates direction visibility without wildcard expansion on empty scopes.
    #[must_use]
    pub fn direction_allowed(&self, scope: Option<&str>) -> bool {
        let Some(s) = scope.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let v = self.visible_direction_ids.trim();
        let any = || v.split(',').map(str::trim).any(|x| x == "*" || x == s);
        s == "*" || (!v.is_empty() && (v == "*" || any()))
    }
}
/// Connection-bound security context handle with statement-cache invalidation.
#[derive(Clone, Debug)]
pub struct SqliteTenantGuard(Arc<RwLock<SqliteSecurityContext>>);
impl SqliteTenantGuard {
    /// Switches tenant context and flushes the prepared statement cache.
    pub fn switch_context(&self, c: &Connection, n: SqliteSecurityContext) -> rusqlite::Result<()> {
        *self.0.write().map_err(|_| RusqliteError::InvalidQuery)? = n;
        c.flush_prepared_statement_cache();
        Ok(())
    }
}
const ENV_VIEWS: [&str; 2] = ["axioma_ref_tombstone", "ext_quarantine_backlog"];
fn is_raw_tbl(t: &str) -> bool {
    t.len() >= 5 && t[..5].eq_ignore_ascii_case("_raw_")
}
fn is_env_acc(acc: Option<&str>, t: &str) -> bool {
    acc.is_some_and(|a| {
        let b = &t[5..];
        let f = |s| a.eq_ignore_ascii_case(&format!("trg_{b}_{s}"));
        a.eq_ignore_ascii_case(b) || ["ins", "upd", "del"].into_iter().any(f)
    })
}
pub(crate) fn authorize_envelope(
    ctx: &AuthContext<'_>,
    ddl: &Mutex<Option<String>>,
    migrating: bool,
) -> Option<Authorization> {
    use crate::encrypted_vacuum_backup::{is_copying_snapshot, snapshot_destination};
    use AuthAction::*;
    let set = |v: Option<&str>| {
        if let Ok(mut g) = ddl.lock() {
            *g = v.map(str::to_ascii_lowercase);
        }
    };
    let is_env_trg = |t: &str| {
        let l = t.to_ascii_lowercase();
        ENV_VIEWS
            .iter()
            .any(|x| l.starts_with(&format!("trg_{x}_")))
    };
    match ctx.action {
        CreateTable { table_name: t } | CreateIndex { table_name: t, .. } if is_raw_tbl(t) => {
            set(Some(t));
            Some(Authorization::Allow)
        }
        Select => {
            set(None);
            None
        }
        Insert { table_name: t } | Update { table_name: t, .. } | Delete { table_name: t } => {
            if !(t.eq_ignore_ascii_case("sqlite_master") || t.eq_ignore_ascii_case("sqlite_schema"))
            {
                set(None);
            }
            let snap = matches!(ctx.action, Insert { .. })
                && ctx.accessor.is_none()
                && snapshot_destination(ctx.database_name);
            (is_raw_tbl(t) && !snap && !is_env_acc(ctx.accessor, t)).then_some(Authorization::Deny)
        }
        Read { table_name: t, .. } if is_raw_tbl(t) => {
            let cur = ddl
                .lock()
                .ok()
                .is_some_and(|g| g.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(t)));
            let ok = migrating || is_copying_snapshot() || is_env_acc(ctx.accessor, t) || cur;
            (!ok).then_some(Authorization::Deny)
        }
        DropTable { table_name: t } | AlterTable { table_name: t, .. } => {
            (!migrating && is_raw_tbl(t)).then_some(Authorization::Deny)
        }
        CreateTempView { .. } => (!migrating).then_some(Authorization::Deny),
        DropView { view_name: v } => (!migrating
            && ENV_VIEWS.iter().any(|x| v.eq_ignore_ascii_case(x)))
        .then_some(Authorization::Deny),
        CreateTempTrigger {
            trigger_name: t, ..
        }
        | DropTrigger {
            trigger_name: t, ..
        } => (!migrating && is_env_trg(t)).then_some(Authorization::Deny),
        _ => None,
    }
}
fn static_deny_authorizer(ctx: AuthContext<'_>) -> Authorization {
    use AuthAction::*;
    let ok = match ctx.action {
        Select
        | Transaction { .. }
        | Savepoint { .. }
        | Function { .. }
        | Recursive
        | Pragma {
            pragma_value: None, ..
        } => true,
        Read { table_name: t, .. }
        | Insert { table_name: t }
        | Update { table_name: t, .. }
        | Delete { table_name: t } => {
            if is_raw_tbl(t) {
                is_env_acc(ctx.accessor, t)
            } else {
                ctx.accessor.is_some() || !t.to_ascii_lowercase().starts_with("sqlite_")
            }
        }
        _ => false,
    };
    if ok {
        Authorization::Allow
    } else {
        Authorization::Deny
    }
}
/// Registers 4 non-`DETERMINISTIC` tenant/org/sensitivity/direction UDFs (`SQLITE_UTF8 |
/// SQLITE_INNOCUOUS` without `SQLITE_DETERMINISTIC`) and flushes the prepared statement cache.
pub fn register_context_udfs(
    c: &Connection,
    init: SqliteSecurityContext,
) -> rusqlite::Result<SqliteTenantGuard> {
    let st = Arc::new(RwLock::new(init));
    let f = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS;
    type StrFn = fn(&SqliteSecurityContext) -> &str;
    let fns: [(&str, StrFn); 2] = [
        ("axioma_current_tenant_id", |x| &x.tenant_id),
        ("axioma_current_org_id", |x| &x.org_id),
    ];
    for (name, p) in fns {
        let h = st.clone();
        c.create_scalar_function(name, 0, f, move |_| {
            let v = h.read().ok().map(|x| p(&x).to_owned());
            Ok(v.filter(|s| !s.trim().is_empty()))
        })?;
    }
    let (s3, s4) = (st.clone(), st.clone());
    c.create_scalar_function("axioma_can_read_sensitive", 0, f, move |_| {
        Ok(i64::from(s3.read().ok().is_some_and(|g| g.read_sensitive)))
    })?;
    c.create_scalar_function("axioma_direction_allowed", 1, f, move |ctx| {
        let sc: Option<String> = ctx.get(0)?;
        let ok = s4
            .read()
            .ok()
            .is_some_and(|g| g.direction_allowed(sc.as_deref()));
        Ok(i64::from(ok))
    })?;
    c.flush_prepared_statement_cache();
    Ok(SqliteTenantGuard(st))
}
/// Binds a verified [`TenantCtx`] onto `conn`'s non-`DETERMINISTIC` UDFs and flushes cache.
pub fn bind_tenant_context(c: &Connection, ctx: &TenantCtx) -> rusqlite::Result<SqliteTenantGuard> {
    register_context_udfs(c, SqliteSecurityContext::from_tenant_ctx(ctx))
}
/// Resets connection tenant-context UDFs to fail-closed (`NULL`) and flushes statement cache.
pub fn clear_tenant_context(c: &Connection) -> rusqlite::Result<()> {
    register_context_udfs(c, SqliteSecurityContext::default()).map(|_| ())
}
/// Installs the static `SQLITE_DENY` authorizer (fires on `prepare`), registers 4 non-`DETERMINISTIC`
/// UDFs (`SQLITE_UTF8 | SQLITE_INNOCUOUS`), and flushes the prepared statement cache.
pub fn install_tenant_isolation(
    c: &mut Connection,
    init: SqliteSecurityContext,
) -> rusqlite::Result<SqliteTenantGuard> {
    let g = register_context_udfs(c, init)?;
    c.authorizer(Some(static_deny_authorizer))?;
    c.flush_prepared_statement_cache();
    Ok(g)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::metadata::apply_metadata_migration;
    use crate::standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection};
    use aifina_schema_gen::entity_envelope::compile_extension_isolation_ddl;
    use rusqlite::{ErrorCode, params};
    use zeroize::Zeroizing;
    const DENIED: &str = "CREATE TABLE rogue (id TEXT) STRICT\nALTER TABLE _raw_axioma_ref_tombstone ADD COLUMN x TEXT\nDROP TABLE _raw_axioma_ref_tombstone\nDROP VIEW axioma_ref_tombstone\nATTACH DATABASE ':memory:' AS leaked\nSELECT * FROM _raw_axioma_ref_tombstone\nSELECT * FROM _raw_ext_quarantine_backlog\nINSERT INTO _raw_axioma_ref_tombstone (tenant_id,ref_id,entity_type,display_code,display_name,archived_at) VALUES ('t','r','e','c','x',1)\nSELECT name FROM sqlite_schema\nPRAGMA foreign_keys = OFF";
    const IT: &str = "INSERT INTO axioma_ref_tombstone (tenant_id,ref_id,entity_type,display_code,display_name,archived_at,is_sensitive,direction_scope) VALUES (?1,?2,'ent_project','P',?3,1700000000000,?4,?5)";
    const IQ: &str = "INSERT INTO ext_quarantine_backlog (tenant_id,id,org_id,extension_id,document_id,hook_phase,savepoint_name,error_code,error_detail,payload_jcs,created_at_ms,updated_at_ms) VALUES (?1,?2,?3,'ext_01J00000000000000000000001','doc_01J00000000000000000000001','on_post','hook_1','err','d','{}',10,10)";
    const QT: &str = "SELECT display_name FROM axioma_ref_tombstone ORDER BY ref_id";
    const QQ: &str = "SELECT org_id FROM ext_quarantine_backlog ORDER BY id";
    #[test]
    fn sqlite_static_deny_authorizer_and_generated_envelope_isolation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut c = Connection::open_in_memory()?;
        c.execute_batch(&compile_extension_isolation_ddl(false)?)?;
        let (t1, t2) = (
            "ten_01J00000000000000000000001",
            "ten_01J00000000000000000000002",
        );
        let (o1, o2, o3) = (
            "org_01J00000000000000000000001",
            "org_01J00000000000000000000002",
            "org_01J00000000000000000000003",
        );
        let id = |p: &str, k: u8| format!("{p}_01J000000000000000000000{k:02}");
        let mk = |t: &str, o: &str, r, d: &str| SqliteSecurityContext {
            tenant_id: t.into(),
            org_id: o.into(),
            read_sensitive: r,
            visible_direction_ids: d.into(),
        };
        let g = install_tenant_isolation(&mut c, mk(t1, o1, true, "*"))?;
        for (k, t, n, s, d) in [
            (1, t1, "T1-Pub", 0, "*"),
            (2, t1, "T1-Sec", 1, "dir_A"),
            (3, t2, "T2-Pub", 0, "dir_B"),
            (4, t2, "T2-Sec", 1, "dir_B"),
        ] {
            g.switch_context(&c, mk(t, o1, true, "*"))?;
            c.execute(IT, params![t, id("prj", k), n, s, d])?;
        }
        for (k, t, o) in [(1, t1, o1), (2, t1, o2), (3, t2, o3)] {
            g.switch_context(&c, mk(t, o, true, "*"))?;
            c.execute(IQ, params![t, id("qbl", k), o])?;
        }
        g.switch_context(&c, mk(t1, o1, true, "*"))?;
        let deny = |x: &Connection, s: &str| {
            assert_eq!(
                x.prepare(s).expect_err(s).sqlite_error_code(),
                Some(ErrorCode::AuthorizationForStatementDenied)
            )
        };
        DENIED.lines().for_each(|s| deny(&c, s));
        let qv = |x: &Connection, s: &str| -> rusqlite::Result<Vec<String>> {
            x.prepare_cached(s)?.query_map([], |r| r.get(0))?.collect()
        };
        let fail =
            |r: rusqlite::Result<usize>, k: &str| assert!(r.unwrap_err().to_string().contains(k));
        assert_eq!(qv(&c, QT)?, vec!["T1-Pub", "T1-Sec"]);
        assert_eq!(qv(&c, QQ)?, vec![o1]);
        g.switch_context(&c, mk(t1, o2, false, "*"))?;
        assert_eq!(qv(&c, QQ)?, vec![o2]);
        fail(
            c.execute(IQ, params![t1, id("qbl", 99), o1]),
            "RLS_ORG_VIOLATION",
        );
        g.switch_context(&c, mk(t2, o3, false, "dir_B"))?;
        assert_eq!(qv(&c, QT)?, vec!["T2-Pub"]);
        assert_eq!(qv(&c, QQ)?, vec![o3]);
        fail(
            c.execute(IT, params![t1, id("prj", 99), "X", 0, "dir_B"]),
            "RLS_TENANT_VIOLATION",
        );
        fail(
            c.execute(IT, params![t2, id("prj", 98), "S", 1, "dir_B"]),
            "RLS_SENSITIVE_VIOLATION",
        );
        g.switch_context(&c, SqliteSecurityContext::default())?;
        assert!(qv(&c, QT)?.is_empty() && qv(&c, QQ)?.is_empty());
        let dir = tempfile::tempdir()?;
        let (p, dek) = (dir.path().join("i.aifina"), Zeroizing::new([0x33; 32]));
        let (mut prod, _lk) =
            open_hardened_connection(&p, &dek, false, SyncProfile::Normal, DeviceProfile::Desktop)?;
        let tx = prod.transaction()?;
        apply_metadata_migration(&tx)?;
        tx.commit()?;
        const PD: &str = "SELECT * FROM _raw_axioma_ref_tombstone\nSELECT * FROM _raw_ext_quarantine_backlog\nDROP VIEW ext_quarantine_backlog\nCREATE TEMP VIEW axioma_ref_tombstone AS SELECT * FROM _raw_axioma_ref_tombstone\nCREATE TABLE _raw_x AS SELECT * FROM _raw_axioma_ref_tombstone";
        PD.lines().for_each(|s| deny(&prod, s));
        prod.execute_batch("CREATE VIEW rogue_v AS SELECT * FROM _raw_axioma_ref_tombstone")?;
        deny(&prod, "SELECT * FROM rogue_v");
        let pg = register_context_udfs(&prod, mk(t1, o1, false, "*"))?;
        prod.execute(IT, params![t1, id("prj", 11), "P1", 0, "*"])?;
        pg.switch_context(&prod, mk(t2, o3, false, "*"))?;
        prod.execute(IT, params![t2, id("prj", 12), "P2", 0, "*"])?;
        assert_eq!(qv(&prod, QT)?, vec!["P2"]);
        clear_tenant_context(&prod)?;
        assert!(qv(&prod, QT)?.is_empty());
        Ok(())
    }
}
