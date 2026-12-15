//! Unconditional [`AxiomaEntityEnvelope`] compiler + `axioma_ref_tombstone` &
//! `ext_quarantine_backlog` Dual-DB schema (`PG 19 InitPlan FORCE RLS` <-> `SQLite STRICT`).
#![forbid(unsafe_code)]
use crate::dual_db_ddl_generator::*;
use crate::schemas::SchemaModule;
use LogicalType as T;
type Res<T> = Result<T, SchemaGenError>;
fn err(t: &str, d: &str) -> SchemaGenError {
    SchemaGenError::InvalidTableSpec {
        table: t.into(),
        detail: d.into(),
    }
}
fn tx(n: &'static str, c: &'static str) -> ColumnSpec {
    req(n, T::CanonicalText).with_check(c)
}
fn ts(n: &'static str, c: &'static str) -> ColumnSpec {
    req(n, T::UnixEpochMsI64).with_check(c)
}
/// Allowed `sync_class` SQL CHECK constraint shared across PG 19 and SQLite `STRICT`.
pub const ENVELOPE_SYNC_CLASS_CHECK: &str =
    "sync_class IN ('MASTER_BIDI','DOC_OWNER_WINS','REF_DOWNSTREAM','LEDGER_APPEND','LOCAL_ONLY')";
const PG_ORG: &str = "DROP POLICY IF EXISTS axg_envelope_org ON {s}.{n};\nCREATE POLICY axg_envelope_org ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_app USING (org_id = (SELECT axioma.current_org_id())) WITH CHECK (org_id = (SELECT axioma.current_org_id()));\n";
const PG_SD: &str = "DROP POLICY IF EXISTS axg_envelope_sensitivity ON {s}.{n};\nCREATE POLICY axg_envelope_sensitivity ON {s}.{n} AS RESTRICTIVE FOR SELECT TO axioma_app USING (NOT is_sensitive OR (SELECT axioma.can_read_sensitive()));\nDROP POLICY IF EXISTS axg_envelope_direction ON {s}.{n};\nCREATE POLICY axg_envelope_direction ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_app USING (direction_scope = '*' OR (SELECT axioma.scope_all_directions()) OR direction_scope = ANY((SELECT axioma.visible_direction_ids())::text[])) WITH CHECK (direction_scope = '*' OR (SELECT axioma.scope_all_directions()) OR direction_scope = ANY((SELECT axioma.visible_direction_ids())::text[]));\n";
const SQ_OW: &str = " AND org_id = axioma_current_org_id()";
const SQ_OI: &str = "SELECT CASE WHEN axioma_current_org_id() IS NULL OR NEW.org_id<>axioma_current_org_id() THEN RAISE(ABORT,'ERR_SQLITE_RLS_ORG_VIOLATION') END; ";
const SQ_OU: &str = "SELECT CASE WHEN axioma_current_org_id() IS NULL OR OLD.org_id<>axioma_current_org_id() OR NEW.org_id<>axioma_current_org_id() THEN RAISE(ABORT,'ERR_SQLITE_RLS_ORG_VIOLATION') END; ";
/// Unconditional system-envelope generator injected into enterprise and extension entities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxiomaEntityEnvelope {
    /// Primary key identifier column name (defaults to `"id"`).
    pub id_column: &'static str,
    /// Optional 3-4 char lowercase ULID prefix constraint.
    pub id_prefix: Option<&'static str>,
    /// Default SQL `sync_class` literal (`MASTER_BIDI`..`LOCAL_ONLY`).
    pub default_sync_class: &'static str,
}
impl AxiomaEntityEnvelope {
    /// Standard mutable entity envelope keyed by `(tenant_id, id)`.
    #[must_use]
    pub const fn standard(id_prefix: &'static str, default_sync_class: &'static str) -> Self {
        Self {
            id_column: "id",
            id_prefix: Some(id_prefix),
            default_sync_class,
        }
    }
    fn make(&self, name: &'static str, dom: Vec<ColumnSpec>, indexes: Vec<IndexSpec>) -> TableSpec {
        let mut id = req(self.id_column, T::PrefixedUlid);
        if self.id_prefix == Some("qbl") {
            id = id.with_check("id LIKE 'qbl_%'");
        }
        let (def, sync_class) = match self.default_sync_class {
            "MASTER_BIDI" => ("'MASTER_BIDI'", SyncClass::ClassCMasterData),
            "DOC_OWNER_WINS" => ("'DOC_OWNER_WINS'", SyncClass::ClassBDocuments),
            "REF_DOWNSTREAM" => ("'REF_DOWNSTREAM'", SyncClass::ClassCMasterData),
            "LEDGER_APPEND" => ("'LEDGER_APPEND'", SyncClass::ClassALedgerWorm),
            _ => ("'LOCAL_ONLY'", SyncClass::ClassDLocalDerived),
        };
        let mut columns = vec![req("tenant_id", T::PrefixedUlid), id];
        columns.extend(dom);
        let dc = "length(trim(direction_scope)) > 0";
        let sc = ENVELOPE_SYNC_CLASS_CHECK;
        columns.extend([
            req("is_sensitive", T::BoolFlag).with_default("FALSE", "0"),
            tx("direction_scope", dc).with_default("'*'", "'*'"),
            ts("row_version", "row_version >= 1").with_default("1", "1"),
            tx("sync_class", sc).with_default(def, def),
        ]);
        let mutability = MutabilityPolicy::MutableTenant {
            allow_delete: false,
        };
        TableSpec {
            schema: "public",
            name,
            columns,
            primary_key: vec!["tenant_id", self.id_column],
            mutability,
            rls: RlsConfig::tenant_account(),
            indexes,
            sync_class,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![],
        }
    }
    /// Builds and validates a Dual-DB [`TableSpec`] with the unconditional 6-column envelope.
    pub fn build_table(
        &self,
        name: &'static str,
        dom: Vec<ColumnSpec>,
        idx: Vec<IndexSpec>,
    ) -> Res<TableSpec> {
        if let Some(p) = self.id_prefix {
            if !(3..=4).contains(&p.len()) || !p.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err(err(name, "invalid ULID prefix"));
            }
            if name == "ent_contract_stage" && p == "cst" {
                return Err(err(name, "ent_contract_stage must use `csg`, never `cst`"));
            }
        }
        let env = [
            "tenant_id",
            self.id_column,
            "is_sensitive",
            "direction_scope",
            "row_version",
            "sync_class",
        ];
        if dom.iter().any(|c| env.contains(&c.name)) {
            return Err(err(name, "duplicates envelope"));
        }
        let spec = self.make(name, dom, idx);
        Self::validate_table(&spec)?;
        DualDbDdlCompiler::validate(&spec)?;
        Ok(spec)
    }
    /// Physically enforces that `spec` carries the full [`AxiomaEntityEnvelope`] contract.
    pub fn validate_table(s: &TableSpec) -> Res<()> {
        if s.primary_key.first() != Some(&"tenant_id")
            || !s.rls.tenant_scoped
            || !s.rls.tenant_account_scoped
        {
            return Err(err(s.name, "requires tenant_id PK[0] and FORCE RLS"));
        }
        let id = *s.primary_key.get(1).ok_or_else(|| err(s.name, "PK[1]"))?;
        let must = [
            ("tenant_id", T::PrefixedUlid),
            (id, T::PrefixedUlid),
            ("is_sensitive", T::BoolFlag),
            ("direction_scope", T::CanonicalText),
            ("row_version", T::UnixEpochMsI64),
            ("sync_class", T::CanonicalText),
        ];
        let has = |(n, ty)| {
            s.columns
                .iter()
                .any(|c| c.name == n && c.ty == ty && !c.nullable)
        };
        if !must.into_iter().all(has) {
            return Err(err(s.name, "missing envelope col"));
        }
        Ok(())
    }
    /// Appends PG 19 InitPlan restrictive `FORCE RLS` policies (`org_id`, `is_sensitive`, `direction_scope`).
    pub fn append_pg_initplan_rls(spec: &TableSpec, out: &mut String) {
        if !spec.rls.tenant_account_scoped || Self::validate_table(spec).is_err() {
            return;
        }
        let rep = |t: &str| t.replace("{s}", spec.schema).replace("{n}", spec.name);
        if spec.columns.iter().any(|c| c.name == "org_id") {
            out.push_str(&rep(PG_ORG));
        }
        out.push_str(&rep(PG_SD));
    }
    /// Appends SQLite context-filtered `VIEW` + `INSTEAD OF INSERT/UPDATE/DELETE` triggers over `_raw_<name>`.
    pub fn append_sqlite_isolated_view(s: &TableSpec, out: &mut String) {
        if Self::validate_table(s).is_err() {
            return;
        }
        let (n, pk1) = (s.name, s.primary_key[1]);
        let org = s.columns.iter().any(|c| c.name == "org_id");
        let (mut cs, mut iv, mut uv) = (vec![], vec![], vec![]);
        for c in &s.columns {
            cs.push(c.name);
            let col = match c.default_sqlite {
                Some(d) => format!("COALESCE(NEW.{},{d})", c.name),
                None => format!("NEW.{}", c.name),
            };
            iv.push(col);
            if c.name != "tenant_id" && c.name != pk1 {
                uv.push(format!("{0}=NEW.{0}", c.name));
            }
        }
        let (list, ivs, uvs) = (cs.join(", "), iv.join(", "), uv.join(", "));
        let (ow, oi, ou) = if org {
            (SQ_OW, SQ_OI, SQ_OU)
        } else {
            ("", "", "")
        };
        out.push_str(&format!(
            "CREATE VIEW IF NOT EXISTS {n} AS SELECT {list} FROM _raw_{n} WHERE tenant_id = axioma_current_tenant_id(){ow} AND (is_sensitive = 0 OR axioma_can_read_sensitive() = 1) AND axioma_direction_allowed(direction_scope) = 1;\n\
             CREATE TRIGGER IF NOT EXISTS trg_{n}_ins INSTEAD OF INSERT ON {n} FOR EACH ROW BEGIN SELECT CASE WHEN axioma_current_tenant_id() IS NULL OR NEW.tenant_id<>axioma_current_tenant_id() THEN RAISE(ABORT,'ERR_SQLITE_RLS_TENANT_VIOLATION') END; {oi}SELECT CASE WHEN COALESCE(NEW.is_sensitive,0)=1 AND axioma_can_read_sensitive()<>1 THEN RAISE(ABORT,'ERR_SQLITE_RLS_SENSITIVE_VIOLATION') END; SELECT CASE WHEN axioma_direction_allowed(COALESCE(NEW.direction_scope,'*'))<>1 THEN RAISE(ABORT,'ERR_SQLITE_RLS_DIRECTION_VIOLATION') END; INSERT INTO _raw_{n} ({list}) VALUES ({ivs}); END;\n\
             CREATE TRIGGER IF NOT EXISTS trg_{n}_upd INSTEAD OF UPDATE ON {n} FOR EACH ROW BEGIN SELECT CASE WHEN axioma_current_tenant_id() IS NULL OR OLD.tenant_id<>axioma_current_tenant_id() OR NEW.tenant_id<>axioma_current_tenant_id() THEN RAISE(ABORT,'ERR_SQLITE_RLS_TENANT_VIOLATION') END; {ou}SELECT CASE WHEN NEW.is_sensitive=1 AND axioma_can_read_sensitive()<>1 THEN RAISE(ABORT,'ERR_SQLITE_RLS_SENSITIVE_VIOLATION') END; SELECT CASE WHEN axioma_direction_allowed(NEW.direction_scope)<>1 THEN RAISE(ABORT,'ERR_SQLITE_RLS_DIRECTION_VIOLATION') END; UPDATE _raw_{n} SET {uvs} WHERE tenant_id=OLD.tenant_id AND {pk1}=OLD.{pk1}; END;\n\
             CREATE TRIGGER IF NOT EXISTS trg_{n}_del INSTEAD OF DELETE ON {n} FOR EACH ROW BEGIN SELECT RAISE(ABORT,'ERR_DELETE_FORBIDDEN'); END;\n"
        ));
    }
}
/// Canonical `axioma_ref_tombstone` table preventing HTTP 500 on plugin/config deactivation.
#[must_use]
pub fn axioma_ref_tombstone_spec() -> TableSpec {
    let e = AxiomaEntityEnvelope {
        id_column: "ref_id",
        id_prefix: None,
        default_sync_class: "REF_DOWNSTREAM",
    };
    let cols = vec![
        tx("entity_type", "length(trim(entity_type)) > 0"),
        req("display_code", T::CanonicalText),
        req("display_name", T::CanonicalText),
        ts("archived_at", "archived_at > 0"),
    ];
    let ic = vec!["tenant_id", "entity_type", "archived_at"];
    let idx = vec![ix("axioma_ref_tombstone_tenant_type_idx", ic)];
    e.make("axioma_ref_tombstone", cols, idx)
}
/// Canonical `ext_quarantine_backlog` table recording non-critical hook failures for replay.
#[must_use]
pub fn ext_quarantine_backlog_spec() -> TableSpec {
    let hp = "hook_phase IN ('before_post','on_post','delta_validate')";
    let st = "status IN ('PENDING','REPLAYED','QUARANTINED','RESOLVED')";
    let cols = vec![
        req("org_id", T::PrefixedUlid),
        req("extension_id", T::PrefixedUlid),
        req("document_id", T::PrefixedUlid),
        tx("hook_phase", hp),
        tx("savepoint_name", "length(trim(savepoint_name)) > 0"),
        tx("error_code", "length(trim(error_code)) > 0"),
        req("error_detail", T::CanonicalText),
        req("payload_jcs", T::SearchableJson),
        ts("failure_count", "failure_count >= 1").with_default("1", "1"),
        tx("status", st).with_default("'PENDING'", "'PENDING'"),
        ts("created_at_ms", "created_at_ms > 0"),
        ts("updated_at_ms", "updated_at_ms > 0"),
    ];
    let c1 = vec!["tenant_id", "extension_id", "status"];
    let c2 = vec!["tenant_id", "document_id"];
    let idx = vec![
        ix("ext_quarantine_backlog_tenant_ext_status_idx", c1),
        ix("ext_quarantine_backlog_tenant_doc_idx", c2),
    ];
    let env = AxiomaEntityEnvelope::standard("qbl", "LOCAL_ONLY");
    env.make("ext_quarantine_backlog", cols, idx)
}
/// Ordered list of Wave-1 extension isolation tables.
#[must_use]
pub fn extension_isolation_tables() -> Vec<TableSpec> {
    vec![axioma_ref_tombstone_spec(), ext_quarantine_backlog_spec()]
}
/// Compiles PG 19 or SQLite 3.54+ `STRICT` DDL for `axioma_ref_tombstone` and `ext_quarantine_backlog`.
pub fn compile_extension_isolation_ddl(pg: bool) -> Res<String> {
    let mut out = String::new();
    for s in extension_isolation_tables() {
        let ddl = if pg {
            DualDbDdlCompiler::compile_pg19(&s)?
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&s)?
        };
        out.push_str(&ddl);
        out.push('\n');
    }
    Ok(out)
}
/// Composable [`SchemaModule`] registering `axioma_ref_tombstone` and `ext_quarantine_backlog`.
pub struct ExtensionIsolationSchema;
impl SchemaModule for ExtensionIsolationSchema {
    fn module_id(&self) -> &'static str {
        "core.extension_isolation"
    }
    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Extension
    }
    fn tables(&self) -> Vec<TableSpec> {
        extension_isolation_tables()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entity_envelope_compiles_dual_db_and_rejects_missing_guards() -> Res<()> {
        for s in extension_isolation_tables() {
            AxiomaEntityEnvelope::validate_table(&s)?;
            let pg = DualDbDdlCompiler::compile_pg19(&s)?;
            let sq = DualDbDdlCompiler::compile_sqlite_strict(&s)?;
            assert!(pg.contains("FORCE ROW LEVEL SECURITY;"));
            assert!(pg.contains("can_read_sensitive()"));
            if s.name == "ext_quarantine_backlog" {
                assert!(pg.contains("current_org_id()") && sq.contains("axioma_current_org_id()"));
            }
            let raw = format!("_raw_{}", s.name);
            assert!(sq.contains(&raw) && sq.contains("INSTEAD OF UPDATE"));
            assert!(sq.contains(") STRICT;"));
        }
        let e = AxiomaEntityEnvelope::standard("cst", "DOC_OWNER_WINS");
        assert!(e.build_table("ent_contract_stage", vec![], vec![]).is_err());
        let mut bad = axioma_ref_tombstone_spec();
        bad.columns.retain(|c| c.name != "is_sensitive");
        assert!(AxiomaEntityEnvelope::validate_table(&bad).is_err());
        Ok(())
    }
}
