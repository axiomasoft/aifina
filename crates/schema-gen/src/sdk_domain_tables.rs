//! SDK domain, runtime and metadata storage shared by both database adapters.
#![forbid(unsafe_code)]

use crate::SchemaGenError;

/// Forward installer for the persistent SDK stores.
pub const MIGRATION: &str = "0018_sdk_domain_storage.sql";

mod catalog;
mod online;
use catalog::TABLES;
pub use catalog::{SdkTable, Storage};
pub use online::postgres_online_sql;

/// Tenant storage in dependency order, excluding global schedules and metadata.
pub fn tenant_tables() -> impl Iterator<Item = &'static SdkTable> {
    TABLES
        .iter()
        .filter(|t| SDK_TENANT_TABLES.contains(&t.name))
}

const fn table_names<const N: usize>(tenant_only: bool) -> [&'static str; N] {
    let mut names = [""; N];
    let mut i = 0;
    let mut count = 0;
    while i < TABLES.len() {
        let name = TABLES[i].name;
        let global = matches!(
            name.as_bytes(),
            b"sdk_scheduled_jobs" | b"sdk_metadata_revisions"
        );
        if !tenant_only || !global {
            names[count] = name;
            count += 1;
        }
        i += 1;
    }
    assert!(count == N);
    names
}

/// Every SDK table required for a ready database.
pub const SDK_ALL_TABLES: &[&str] = &table_names::<{ TABLES.len() }>(false);
/// SDK tables containing organization data, including the outbox and inbox.
pub const SDK_TENANT_TABLES: &[&str] = &table_names::<{ TABLES.len() - 2 }>(true);

const INDEXES: &str = "
CREATE INDEX IF NOT EXISTS idx_sdk_accounts_code ON sdk_accounts(org_id, code);
CREATE INDEX IF NOT EXISTS idx_sdk_catalogs_parent ON sdk_custom_catalogs(org_id, catalog_key, parent_id);
CREATE INDEX IF NOT EXISTS idx_sdk_catalogs_owner ON sdk_custom_catalogs(org_id, catalog_key, owner_id);
CREATE INDEX IF NOT EXISTS idx_sdk_documents_kind_date ON sdk_documents(org_id, doc_kind, economic_date);
CREATE INDEX IF NOT EXISTS idx_sdk_doc_links_src ON sdk_document_links(org_id, source_doc_id);
CREATE INDEX IF NOT EXISTS idx_sdk_deriv_parent ON sdk_document_derivations(org_id, parent_doc_id);
CREATE INDEX IF NOT EXISTS idx_sdk_deriv_child ON sdk_document_derivations(org_id, child_doc_id);
CREATE INDEX IF NOT EXISTS idx_sdk_journal_legs_acct ON sdk_journal_legs(org_id, account_code, currency, economic_date);
CREATE INDEX IF NOT EXISTS idx_sdk_journal_legs_entry ON sdk_journal_legs(org_id, journal_entry_id);
CREATE INDEX IF NOT EXISTS idx_sdk_accum_reg_date ON sdk_accum_movements(org_id, register_key, economic_date);
CREATE INDEX IF NOT EXISTS idx_sdk_accum_doc ON sdk_accum_movements(org_id, source_document_id);
CREATE INDEX IF NOT EXISTS idx_sdk_info_reg_date ON sdk_info_register(org_id, register_key, valid_from);
CREATE INDEX IF NOT EXISTS idx_sdk_calc_reg_doc ON sdk_calc_register(org_id, register_key, source_document_id);
CREATE INDEX IF NOT EXISTS idx_sdk_outbox_status ON sdk_outbox(status, next_attempt_at_ms, lease_until_ms);
";

const PG_HEADER: &str = "\
-- SDK data is scoped by transaction-local axioma.org_id, including sdk_outbox.
-- Provision a separate relay login with membership in aifina_sdk_outbox_relay
-- only. Never grant this role to application users or make it an axioma_app member.
-- The relay has no BYPASSRLS. Its permissive SELECT and UPDATE policies add
-- cross-org access only for delivery, retries and dead-letter handling.
";

const RELAY: &str = "
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_sdk_outbox_relay') THEN
        IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND (rolsuper OR rolcreaterole)) THEN
            CREATE ROLE aifina_sdk_outbox_relay NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
        ELSE
            RAISE EXCEPTION 'Missing role aifina_sdk_outbox_relay; run infra/pg19/init/00_cluster_roles_and_extensions.sql first';
        END IF;
    END IF;
    IF EXISTS (
        SELECT 1 FROM pg_roles WHERE rolname = 'aifina_sdk_outbox_relay'
          AND (rolcanlogin OR rolbypassrls OR rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication)
    ) OR EXISTS (
        SELECT 1 FROM pg_roles WHERE rolname IN ('axioma_app', 'aifina_app', 'aifina_runtime', 'aifina_worker', 'aifina_migrator')
          AND (pg_has_role('aifina_sdk_outbox_relay', oid, 'MEMBER')
            OR pg_has_role(oid, 'aifina_sdk_outbox_relay', 'MEMBER'))
    ) THEN
        RAISE EXCEPTION 'Invalid SDK outbox relay role privileges or membership';
    END IF;
    IF NOT has_schema_privilege('aifina_sdk_outbox_relay', 'public', 'USAGE') THEN
        GRANT USAGE ON SCHEMA public TO aifina_sdk_outbox_relay;
    END IF;
END $$;
REVOKE ALL ON TABLE sdk_outbox FROM PUBLIC;
REVOKE ALL ON TABLE sdk_outbox FROM aifina_sdk_outbox_relay;
GRANT SELECT, UPDATE ON TABLE sdk_outbox TO aifina_sdk_outbox_relay;
DROP POLICY IF EXISTS sdk_outbox_relay_select ON sdk_outbox;
CREATE POLICY sdk_outbox_relay_select ON sdk_outbox FOR SELECT TO aifina_sdk_outbox_relay USING (true);
DROP POLICY IF EXISTS sdk_outbox_relay_update ON sdk_outbox;
CREATE POLICY sdk_outbox_relay_update ON sdk_outbox FOR UPDATE TO aifina_sdk_outbox_relay
    USING (true) WITH CHECK (true);
";

/// Compile the idempotent installer without replacing any platform functions or grants.
pub fn upgrade_sql(pg: bool) -> Result<String, SchemaGenError> {
    compile_schema(pg, false)
}

/// SQLite target schema with separate physical rowids and portable SDK sequence keys.
pub fn sqlite_online_sql() -> Result<String, SchemaGenError> {
    compile_schema(false, true)
}

fn compile_schema(pg: bool, online: bool) -> Result<String, SchemaGenError> {
    let mut sql = String::new();
    if pg {
        sql.push_str(PG_HEADER);
    }
    let mut policies = String::new();
    let mut sequences = Vec::new();
    for spec in TABLES {
        let table = spec.name;
        let columns = spec.declaration();
        let global = !SDK_TENANT_TABLES.contains(&table);
        if global == columns.contains("org_id TEXT") {
            return Err(SchemaGenError::InvalidTableSpec {
                table: table.into(),
                detail: "SDK table scope does not match org_id declaration".into(),
            });
        }
        sql.push_str(&format!("CREATE TABLE IF NOT EXISTS {table} (\n    "));
        if !pg {
            let mut columns = columns
                .replace("BIGSERIAL PRIMARY KEY", "INTEGER PRIMARY KEY AUTOINCREMENT")
                .replace("BIGINT", "INTEGER")
                .replace("BOOLEAN", "INTEGER");
            if online && spec.has_sequence() && !global {
                columns = columns.replace(
                    "seq INTEGER PRIMARY KEY AUTOINCREMENT",
                    "local_seq INTEGER PRIMARY KEY AUTOINCREMENT, imported_seq INTEGER,
    seq INTEGER GENERATED ALWAYS AS (coalesce(imported_seq,local_seq)) VIRTUAL",
                );
            }
            sql.push_str(&columns);
            sql.push_str("\n) STRICT;\n");
            if online && spec.has_sequence() && !global {
                sql.push_str(&format!("CREATE UNIQUE INDEX IF NOT EXISTS idx_{table}_org_seq ON {table}(org_id,seq);\n"));
            }
            continue;
        }
        sql.push_str(&columns);
        sql.push_str("\n);\n");
        if let Some((column, _)) = columns.split_once(" BIGSERIAL PRIMARY KEY") {
            sequences.push(format!("{table}_{column}_seq"));
        }
        if global {
            continue;
        }
        // Remove the previous metadata policies too. Permissive policies combine with OR.
        if matches!(table, "sdk_studio_search_index" | "sdk_object_versions") {
            policies.push_str(&format!(
                "DROP POLICY IF EXISTS {table}_org_iso ON {table};\n"
            ));
        }
        policies.push_str(&format!(
            "ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;
ALTER TABLE {table} FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS {table}_org_isolation ON {table};
"
        ));
        for role in ["axioma_app", "aifina_app"] {
            policies.push_str(&format!(
                "DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{role}') THEN
        DROP POLICY IF EXISTS {table}_{role}_tenant ON {table};
        CREATE POLICY {table}_{role}_tenant ON {table} AS RESTRICTIVE FOR ALL TO {role}
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS {table}_{role}_scope ON {table};
        CREATE POLICY {table}_{role}_scope ON {table} AS PERMISSIVE FOR ALL TO {role}
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
"
            ));
        }
        // The direct migration pool is intentionally outside both app roles.
        // Permit its source probe to see only the current organization's rows.
        policies.push_str(&format!(
            "DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON {table} TO aifina_migrator;
        DROP POLICY IF EXISTS {table}_migrator_tenant ON {table};
        CREATE POLICY {table}_migrator_tenant ON {table} AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS {table}_migrator_scope ON {table};
        CREATE POLICY {table}_migrator_scope ON {table} AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
"
        ));
    }
    sql.push_str(INDEXES);
    if pg {
        sql.push_str(&policies);
        sql.push_str(RELAY);
        let tables = SDK_ALL_TABLES.join(", ");
        let sequences = sequences.join(", ");
        for role in ["axioma_app", "aifina_app"] {
            sql.push_str(&format!(
                "DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{role}') THEN
        IF NOT has_schema_privilege('{role}', 'public', 'USAGE') THEN
            GRANT USAGE ON SCHEMA public TO {role};
        END IF;
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE {tables} TO {role};
        GRANT USAGE, SELECT ON SEQUENCE {sequences} TO {role};
    END IF;
END $$;
"
            ));
        }
    }
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_dialects_cover_the_full_sdk_schema() -> Result<(), SchemaGenError> {
        assert_eq!(SDK_ALL_TABLES.len(), 31);
        assert_eq!(SDK_TENANT_TABLES.len(), 29);
        for spec in TABLES {
            let name = spec.name;
            let columns = spec.declaration();
            assert!(SDK_ALL_TABLES.contains(&name));
            assert_eq!(
                SDK_TENANT_TABLES.contains(&name),
                columns.contains("org_id TEXT")
            );
        }
        let pg = upgrade_sql(true)?;
        let sqlite = upgrade_sql(false)?;
        for sql in [&pg, &sqlite] {
            assert_eq!(sql.matches("CREATE TABLE IF NOT EXISTS sdk_").count(), 31);
            assert_eq!(
                sql.matches("CREATE INDEX IF NOT EXISTS idx_sdk_").count(),
                14
            );
        }
        assert_eq!(sqlite.matches(") STRICT;").count(), 31);
        assert_eq!(pg.matches(" FORCE ROW LEVEL SECURITY;").count(), 29);
        assert_eq!(pg.matches(" ENABLE ROW LEVEL SECURITY;").count(), 29);
        for role in ["axioma_app", "aifina_app"] {
            for kind in ["RESTRICTIVE", "PERMISSIVE"] {
                assert_eq!(
                    pg.matches(&format!("AS {kind} FOR ALL TO {role}")).count(),
                    29
                );
            }
        }
        assert!(!pg.contains("TO PUBLIC"));
        assert!(!pg.contains("'app."));
        assert!(!pg.contains("FUNCTION axioma."));
        assert!(pg.contains("CREATE ROLE aifina_sdk_outbox_relay NOLOGIN"));
        assert!(pg.contains("rolsuper OR rolcreaterole"));
        assert!(pg.contains("Missing role aifina_sdk_outbox_relay"));
        for cmd in ["select", "update"] {
            assert!(pg.contains(&format!(
                "CREATE POLICY sdk_outbox_relay_{cmd} ON sdk_outbox FOR {} TO aifina_sdk_outbox_relay",
                cmd.to_uppercase()
            )));
        }
        Ok(())
    }
}
