//! Unconditional [`AxiomaEntityEnvelope`] compiler + `axioma_ref_tombstone` &
//! `ext_quarantine_backlog` Dual-DB schema (`PG 19 InitPlan FORCE RLS` <-> `SQLite STRICT`).
#![forbid(unsafe_code)]

use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, DualDbDdlCompiler, IndexSpec, LogicalType as T, MutabilityPolicy,
    RlsConfig, SchemaGenError, SchemaNamespace, SyncClass, TableSpec, ix, req,
};
use crate::schemas::SchemaModule;

type Res<T> = Result<T, SchemaGenError>;
fn err(t: &str, d: &str) -> SchemaGenError {
    SchemaGenError::InvalidTableSpec {
        table: t.into(),
        detail: d.into(),
    }
}
fn chk(n: &'static str, ty: T, c: &'static str) -> ColumnSpec {
    req(n, ty).with_check(c)
}

/// Allowed `sync_class` SQL CHECK constraint shared across PG 19 and SQLite `STRICT`.
pub const ENVELOPE_SYNC_CLASS_CHECK: &str =
    "sync_class IN ('MASTER_BIDI','DOC_OWNER_WINS','REF_DOWNSTREAM','LEDGER_APPEND','LOCAL_ONLY')";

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
    fn make(&self, name: &'static str, dom: Vec<ColumnSpec>, idx: Vec<IndexSpec>) -> TableSpec {
        let id = if self.id_prefix == Some("qbl") {
            chk(self.id_column, T::PrefixedUlid, "id LIKE 'qbl_%'")
        } else {
            req(self.id_column, T::PrefixedUlid)
        };
        let (def, sc) = match self.default_sync_class {
            "MASTER_BIDI" => ("'MASTER_BIDI'", SyncClass::ClassCMasterData),
            "DOC_OWNER_WINS" => ("'DOC_OWNER_WINS'", SyncClass::ClassBDocuments),
            "REF_DOWNSTREAM" => ("'REF_DOWNSTREAM'", SyncClass::ClassCMasterData),
            "LEDGER_APPEND" => ("'LEDGER_APPEND'", SyncClass::ClassALedgerWorm),
            _ => ("'LOCAL_ONLY'", SyncClass::ClassDLocalDerived),
        };
        let mut columns = vec![req("tenant_id", T::PrefixedUlid), id];
        columns.extend(dom);
        columns.extend([
            req("is_sensitive", T::BoolFlag).with_default("FALSE", "0"),
            chk(
                "direction_scope",
                T::CanonicalText,
                "length(trim(direction_scope)) > 0",
            )
            .with_default("'*'", "'*'"),
            chk("row_version", T::UnixEpochMsI64, "row_version >= 1").with_default("1", "1"),
            chk("sync_class", T::CanonicalText, ENVELOPE_SYNC_CLASS_CHECK).with_default(def, def),
        ]);
        TableSpec {
            schema: "public",
            name,
            columns,
            primary_key: vec!["tenant_id", self.id_column],
            mutability: MutabilityPolicy::MutableTenant {
                allow_delete: false,
            },
            rls: RlsConfig::tenant_account(),
            indexes: idx,
            sync_class: sc,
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
        let res = [
            "tenant_id",
            self.id_column,
            "is_sensitive",
            "direction_scope",
            "row_version",
            "sync_class",
        ];
        if dom.iter().any(|c| res.contains(&c.name)) {
            return Err(err(name, "duplicates AxiomaEntityEnvelope"));
        }
        let spec = self.make(name, dom, idx);
        Self::validate_table(&spec)?;
        DualDbDdlCompiler::validate(&spec)?;
        Ok(spec)
    }
    /// Physically enforces that `spec` carries the full [`AxiomaEntityEnvelope`] contract.
    pub fn validate_table(spec: &TableSpec) -> Res<()> {
        if spec.primary_key.first() != Some(&"tenant_id")
            || !spec.rls.tenant_scoped
            || !spec.rls.tenant_account_scoped
        {
            return Err(err(spec.name, "requires tenant_id PK[0] and FORCE RLS"));
        }
        let id = *spec
            .primary_key
            .get(1)
            .ok_or_else(|| err(spec.name, "missing PK[1]"))?;
        let must = [
            ("tenant_id", T::PrefixedUlid),
            (id, T::PrefixedUlid),
            ("is_sensitive", T::BoolFlag),
            ("direction_scope", T::CanonicalText),
            ("row_version", T::UnixEpochMsI64),
            ("sync_class", T::CanonicalText),
        ];
        if !must.iter().all(|(n, ty)| {
            spec.columns
                .iter()
                .any(|c| c.name == *n && c.ty == *ty && !c.nullable)
        }) {
            return Err(err(spec.name, "missing AxiomaEntityEnvelope column"));
        }
        Ok(())
    }
    /// Appends PG 19 InitPlan restrictive `FORCE RLS` policies for `is_sensitive` and `direction_scope`.
    pub fn append_pg_initplan_rls(spec: &TableSpec, out: &mut String) {
        if !spec.rls.tenant_account_scoped || Self::validate_table(spec).is_err() {
            return;
        }
        let (s, n) = (spec.schema, spec.name);
        out.push_str(&format!(
            "DROP POLICY IF EXISTS axg_envelope_sensitivity ON {s}.{n};\n\
             CREATE POLICY axg_envelope_sensitivity ON {s}.{n} AS RESTRICTIVE FOR SELECT TO axioma_app \
             USING (NOT is_sensitive OR (SELECT axioma.can_read_sensitive()));\n\
             DROP POLICY IF EXISTS axg_envelope_direction ON {s}.{n};\n\
             CREATE POLICY axg_envelope_direction ON {s}.{n} AS RESTRICTIVE FOR ALL TO axioma_app \
             USING (direction_scope = '*' OR (SELECT axioma.scope_all_directions()) OR direction_scope = ANY((SELECT axioma.visible_direction_ids())::text[])) \
             WITH CHECK (direction_scope = '*' OR (SELECT axioma.scope_all_directions()) OR direction_scope = ANY((SELECT axioma.visible_direction_ids())::text[]));\n"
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
        chk(
            "entity_type",
            T::CanonicalText,
            "length(trim(entity_type)) > 0",
        ),
        req("display_code", T::CanonicalText),
        req("display_name", T::CanonicalText),
        chk("archived_at", T::UnixEpochMsI64, "archived_at > 0"),
    ];
    let idx = vec![ix(
        "axioma_ref_tombstone_tenant_type_idx",
        vec!["tenant_id", "entity_type", "archived_at"],
    )];
    e.make("axioma_ref_tombstone", cols, idx)
}

/// Canonical `ext_quarantine_backlog` table recording non-critical hook failures for replay.
#[must_use]
pub fn ext_quarantine_backlog_spec() -> TableSpec {
    let ct = |n, c| chk(n, T::CanonicalText, c);
    let ms = |n, c| chk(n, T::UnixEpochMsI64, c);
    let ph = "hook_phase IN ('before_post','on_post','delta_validate')";
    let st = "status IN ('PENDING','REPLAYED','QUARANTINED','RESOLVED')";
    let cols = vec![
        req("org_id", T::PrefixedUlid),
        req("extension_id", T::PrefixedUlid),
        req("document_id", T::PrefixedUlid),
        ct("hook_phase", ph),
        ct("savepoint_name", "length(trim(savepoint_name)) > 0"),
        ct("error_code", "length(trim(error_code)) > 0"),
        req("error_detail", T::CanonicalText),
        req("payload_jcs", T::SearchableJson),
        ms("failure_count", "failure_count >= 1").with_default("1", "1"),
        ct("status", st).with_default("'PENDING'", "'PENDING'"),
        ms("created_at_ms", "created_at_ms > 0"),
        ms("updated_at_ms", "updated_at_ms > 0"),
    ];
    let i1 = ix(
        "ext_quarantine_backlog_tenant_ext_status_idx",
        vec!["tenant_id", "extension_id", "status"],
    );
    let i2 = ix(
        "ext_quarantine_backlog_tenant_doc_idx",
        vec!["tenant_id", "document_id"],
    );
    AxiomaEntityEnvelope::standard("qbl", "LOCAL_ONLY").make(
        "ext_quarantine_backlog",
        cols,
        vec![i1, i2],
    )
}

/// Ordered list of Wave-1 extension isolation tables.
#[must_use]
pub fn extension_isolation_tables() -> Vec<TableSpec> {
    vec![axioma_ref_tombstone_spec(), ext_quarantine_backlog_spec()]
}

/// Compiles PG 19 or SQLite 3.54+ `STRICT` DDL for `axioma_ref_tombstone` and `ext_quarantine_backlog`.
pub fn compile_extension_isolation_ddl(pg: bool) -> Res<String> {
    let f = if pg {
        DualDbDdlCompiler::compile_pg19
    } else {
        DualDbDdlCompiler::compile_sqlite_strict
    };
    Ok(format!(
        "{}\n{}\n",
        f(&axioma_ref_tombstone_spec())?,
        f(&ext_quarantine_backlog_spec())?
    ))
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
            assert!(
                pg.contains("FORCE ROW LEVEL SECURITY;")
                    && pg.contains("(SELECT axioma.can_read_sensitive())")
            );
            assert!(sq.contains(") STRICT;") && sq.contains("row_version"));
        }
        assert!(
            AxiomaEntityEnvelope::standard("cst", "DOC_OWNER_WINS")
                .build_table("ent_contract_stage", vec![], vec![])
                .is_err()
        );
        let mut bad = axioma_ref_tombstone_spec();
        bad.columns.retain(|c| c.name != "is_sensitive");
        assert!(AxiomaEntityEnvelope::validate_table(&bad).is_err());
        Ok(())
    }
}
