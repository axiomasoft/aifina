//! Independent expectations for the known SDK changes since the frozen 0003 release.
//! No filtering, whitespace normalization or rewriting of compiler output.
use crate::{DualDbDdlCompiler, SchemaGenError};
use std::sync::LazyLock;

const SHARED: [&str; 6] = [
    "authz_role",
    "authz_policy",
    "authz_sod_rule",
    "ext_field_def",
    "tax_regime",
    "tax_rule",
];

pub(crate) static SQLITE: LazyLock<String> = LazyLock::new(|| {
    let published = include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
    let mut sql = crate::release_identifiers::strict(published, 1391);
    assert_eq!(sql.matches("_supersede_only BEFORE UPDATE").count(), 24);
    let old = "OR NEW.superseded_by_id IS NULL OR NEW.superseded_at IS NULL";
    assert_eq!(sql.matches(old).count(), 24);
    sql = sql.replace("_supersede_only BEFORE UPDATE", "_supersede_only_v2 BEFORE UPDATE")
        .replace(old, "OR NEW.superseded_by_id IS NULL OR NEW.superseded_by_id = OLD.id OR NEW.superseded_at IS NULL");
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
        assert_eq!(sql.matches(&old).count(), 1, "{table}");
        sql = sql.replacen(&old, &new, 1);
    }
    sql
});

fn pg_grants(mut sql: String) -> String {
    for table in SHARED.into_iter().chain([
        "sync_tenant_seq",
        "sync_devices",
        "sync_command_inbox",
        "sync_conflicts",
        "sync_snapshots",
        "cas_objects",
    ]) {
        let grant =
            format!("GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE public.{table} TO axioma_app;");
        assert_eq!(sql.matches(&grant).count(), 1, "{table}");
        sql = sql.replacen(&grant, &grant.replace(", DELETE", ""), 1);
    }
    sql
}

// The separate cash extension has a forward installer, but no section in 0003.
// Require exactly its table, in the designated position, in both full migrations.
pub(crate) fn baseline(published: String, pg: bool) -> Result<String, SchemaGenError> {
    let cash = crate::primary_doc_tables::tables()
        .into_iter()
        .find(|t| t.name == "doc_primary_cash")
        .expect("cash extension");
    let (mut sql, schema, ddl) = if pg {
        (
            pg_grants(published),
            "public.",
            DualDbDdlCompiler::compile_pg19(&cash)?,
        )
    } else {
        assert_eq!(
            published,
            include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql")
        );
        (
            SQLITE.clone(),
            "",
            DualDbDdlCompiler::compile_sqlite_strict(&cash)?,
        )
    };
    let position = sql
        .find(&format!("-- Table: {schema}doc_supplier_item_map\n"))
        .expect("cash placement");
    sql.insert_str(
        position,
        &format!("-- Table: {schema}doc_primary_cash\n{ddl}\n"),
    );
    // Both forward-installed RegHub tables follow the original payout register.
    let next = if pg { "sync_tenant_seq" } else { "sync_state" };
    let position = sql
        .find(&format!("-- Table: {schema}{next}\n"))
        .expect("RegHub placement");
    let registers = crate::reghub_tables::tables();
    for name in ["reghub_delivery", "reghub_capability_tokens"] {
        let spec = registers
            .iter()
            .find(|t| t.name == name)
            .expect("RegHub register");
        let ddl = if pg {
            DualDbDdlCompiler::compile_pg19(spec)?
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(spec)?
        };
        sql.insert_str(position, &format!("-- Table: {schema}{name}\n{ddl}\n"));
    }
    // Chat registers are installed by the forward migration after the frozen release.
    let mut chat = String::new();
    for spec in crate::ai_chat_tables() {
        let ddl = if pg {
            DualDbDdlCompiler::compile_pg19(&spec)?
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&spec)?
        };
        chat.push_str(&format!("-- Table: {schema}{}\n{ddl}\n", spec.name));
    }
    sql.insert_str(
        sql.find(&format!("-- Table: {schema}agt_session\n"))
            .expect("agent placement"),
        &chat,
    );
    let mut ext = String::new();
    for s in crate::entity_envelope::extension_isolation_tables() {
        let f = if pg {
            DualDbDdlCompiler::compile_pg19
        } else {
            DualDbDdlCompiler::compile_sqlite_strict
        };
        ext.push_str(&format!("-- Table: {schema}{}\n{}\n", s.name, f(&s)?));
    }
    let a = if pg {
        crate::METADATA_PG_GUARDS
    } else {
        crate::METADATA_SQLITE_GUARDS
    };
    sql.insert_str(sql.find(a).expect("extension isolation placement"), &ext);
    Ok(sql)
}
