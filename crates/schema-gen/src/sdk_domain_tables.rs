//! SDK domain, runtime and metadata storage shared by both database adapters.
#![forbid(unsafe_code)]

use crate::SchemaGenError;

/// Forward installer for the persistent SDK stores.
pub const MIGRATION: &str = "0018_sdk_domain_storage.sql";

// Keep the original integer widths on PostgreSQL. SQLite STRICT represents both
// integer widths and booleans with INTEGER, and uses an autoincrement rowid.
const TABLES: &[(&str, &str)] = &[
    (
        "sdk_orgs",
        "org_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, legal_name TEXT NOT NULL,
    tax_id TEXT, base_currency TEXT NOT NULL, fiscal_year_start_month INTEGER NOT NULL",
    ),
    (
        "sdk_directions",
        "org_id TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, id)",
    ),
    (
        "sdk_parties",
        "org_id TEXT NOT NULL, party_id TEXT NOT NULL, kind TEXT NOT NULL,
    display_name TEXT NOT NULL, tax_id TEXT, is_sensitive BOOLEAN NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, party_id)",
    ),
    (
        "sdk_contracts",
        "org_id TEXT NOT NULL, contract_id TEXT NOT NULL, party_id TEXT NOT NULL,
    number TEXT NOT NULL, currency TEXT NOT NULL, signed_on TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, contract_id)",
    ),
    (
        "sdk_stock_items",
        "org_id TEXT NOT NULL, item_id TEXT NOT NULL, sku TEXT NOT NULL, name TEXT NOT NULL,
    unit TEXT NOT NULL, default_price_minor BIGINT, default_price_currency TEXT,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, item_id)",
    ),
    (
        "sdk_warehouses",
        "org_id TEXT NOT NULL, warehouse_id TEXT NOT NULL, code TEXT NOT NULL,
    name TEXT NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, warehouse_id)",
    ),
    (
        "sdk_accounts",
        "org_id TEXT NOT NULL, account_id TEXT NOT NULL, code TEXT NOT NULL,
    name TEXT NOT NULL, kind TEXT NOT NULL, currency TEXT,
    allow_manual_posting BOOLEAN NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, account_id)",
    ),
    (
        "sdk_currency_rates",
        "org_id TEXT NOT NULL, base_currency TEXT NOT NULL, quote_currency TEXT NOT NULL,
    effective_date TEXT NOT NULL, rate_num BIGINT NOT NULL, rate_den BIGINT NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY (org_id, base_currency, quote_currency, effective_date)",
    ),
    (
        "sdk_custom_catalogs",
        "org_id TEXT NOT NULL, catalog_key TEXT NOT NULL, entry_id TEXT NOT NULL,
    code TEXT NOT NULL, title TEXT NOT NULL, parent_id TEXT, owner_id TEXT,
    is_folder BOOLEAN NOT NULL, fields_json TEXT NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, catalog_key, entry_id)",
    ),
    (
        "sdk_documents",
        "org_id TEXT NOT NULL, document_id TEXT NOT NULL, doc_kind TEXT NOT NULL,
    status TEXT NOT NULL, economic_date TEXT NOT NULL, party_id TEXT,
    currency TEXT NOT NULL, total_minor BIGINT NOT NULL, required_capability TEXT,
    version BIGINT NOT NULL, header_json TEXT NOT NULL, lines_json TEXT NOT NULL,
    PRIMARY KEY (org_id, document_id)",
    ),
    (
        "sdk_document_links",
        "seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, source_doc_id TEXT NOT NULL,
    target_module TEXT NOT NULL, target_entity_id TEXT NOT NULL, relation TEXT NOT NULL",
    ),
    (
        "sdk_document_derivations",
        "seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, parent_doc_id TEXT NOT NULL,
    child_doc_id TEXT NOT NULL, relation TEXT NOT NULL, target_ref TEXT",
    ),
    (
        "sdk_journal_entries",
        "org_id TEXT NOT NULL, journal_entry_id TEXT NOT NULL, idempotency_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL, economic_date TEXT NOT NULL,
    reverses_journal_id TEXT,
    UNIQUE (org_id, idempotency_key),
    PRIMARY KEY (org_id, journal_entry_id)",
    ),
    (
        "sdk_journal_legs",
        "seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, journal_entry_id TEXT NOT NULL,
    line_id TEXT NOT NULL, account_code TEXT NOT NULL, side TEXT NOT NULL,
    amount_minor BIGINT NOT NULL, currency TEXT NOT NULL, economic_date TEXT NOT NULL,
    memo TEXT NOT NULL, dimensions_json TEXT NOT NULL",
    ),
    (
        "sdk_accum_guard_modes",
        "org_id TEXT NOT NULL, register_key TEXT NOT NULL, guard_mode TEXT NOT NULL,
    PRIMARY KEY (org_id, register_key)",
    ),
    (
        "sdk_accum_movements",
        "seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, register_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL, economic_date TEXT NOT NULL, sign TEXT NOT NULL,
    dimensions_json TEXT NOT NULL, money_deltas_json TEXT NOT NULL,
    qty_deltas_json TEXT NOT NULL",
    ),
    (
        "sdk_info_register",
        "seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, register_key TEXT NOT NULL,
    valid_from TEXT NOT NULL, dimensions_json TEXT NOT NULL, values_json TEXT NOT NULL",
    ),
    (
        "sdk_calc_register",
        "seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, record_id TEXT NOT NULL,
    register_key TEXT NOT NULL, source_document_id TEXT NOT NULL,
    calc_kind TEXT NOT NULL, action_period_start TEXT NOT NULL,
    action_period_end TEXT NOT NULL, base_period_start TEXT, base_period_end TEXT,
    is_reversal BOOLEAN NOT NULL, dimensions_json TEXT NOT NULL,
    amount_minor BIGINT NOT NULL, currency TEXT NOT NULL",
    ),
    (
        "sdk_settings",
        "org_id TEXT NOT NULL, setting_key TEXT NOT NULL, value_json TEXT NOT NULL,
    version BIGINT NOT NULL, updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, setting_key)",
    ),
    (
        "sdk_treasury_payments",
        "org_id TEXT NOT NULL, payment_id TEXT NOT NULL, party_id TEXT NOT NULL,
    amount_minor BIGINT NOT NULL, currency TEXT NOT NULL, due_date TEXT NOT NULL,
    budget_line_key TEXT NOT NULL, purpose TEXT NOT NULL, status TEXT NOT NULL,
    PRIMARY KEY (org_id, payment_id)",
    ),
    (
        "sdk_treasury_budgets",
        "org_id TEXT NOT NULL, budget_line_key TEXT NOT NULL, period_key TEXT NOT NULL,
    limit_minor BIGINT NOT NULL, committed_minor BIGINT NOT NULL,
    currency TEXT NOT NULL,
    PRIMARY KEY (org_id, budget_line_key, period_key)",
    ),
    (
        "sdk_assets",
        "org_id TEXT NOT NULL, asset_id TEXT NOT NULL, inventory_number TEXT NOT NULL,
    name TEXT NOT NULL, initial_cost_minor BIGINT NOT NULL,
    accumulated_depr_minor BIGINT NOT NULL, currency TEXT NOT NULL,
    commissioned_on TEXT NOT NULL, useful_life_months INTEGER NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, asset_id)",
    ),
    (
        "sdk_outbox",
        "outbox_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, event_json TEXT NOT NULL,
    status TEXT NOT NULL, attempt_count INTEGER NOT NULL, fencing_token BIGINT NOT NULL,
    lease_owner TEXT, lease_until_ms BIGINT NOT NULL,
    next_attempt_at_ms BIGINT NOT NULL, last_error TEXT",
    ),
    (
        "sdk_event_inbox",
        "org_id TEXT NOT NULL, subscriber_id TEXT NOT NULL, event_id TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL, processed BOOLEAN NOT NULL,
    claimed_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, subscriber_id, event_id)",
    ),
    (
        "sdk_closed_periods",
        "org_id TEXT NOT NULL, period_key TEXT NOT NULL, status TEXT NOT NULL,
    hard_seal BOOLEAN NOT NULL, closed_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, period_key)",
    ),
    (
        "sdk_scheduled_jobs",
        "job_key TEXT PRIMARY KEY, module_id TEXT NOT NULL, interval_secs BIGINT NOT NULL,
    misfire_policy TEXT NOT NULL, lease_ms BIGINT NOT NULL",
    ),
    (
        "sdk_job_leases",
        "job_key TEXT NOT NULL, org_id TEXT NOT NULL, run_key TEXT NOT NULL,
    worker_id TEXT NOT NULL, fencing_token BIGINT NOT NULL,
    lease_until_ms BIGINT NOT NULL, completed BOOLEAN NOT NULL,
    PRIMARY KEY (job_key, org_id, run_key)",
    ),
    (
        "sdk_job_runs",
        "seq BIGSERIAL PRIMARY KEY, job_key TEXT NOT NULL, org_id TEXT NOT NULL,
    run_key TEXT NOT NULL, worker_id TEXT NOT NULL, started_at_ms BIGINT NOT NULL,
    finished_at_ms BIGINT NOT NULL, status TEXT NOT NULL, diagnostic TEXT",
    ),
    (
        "sdk_metadata_revisions",
        "revision_id BIGSERIAL PRIMARY KEY, digest_sha256 TEXT NOT NULL,
    bundle_json TEXT NOT NULL, status TEXT NOT NULL, error_detail TEXT,
    applied_at_ms BIGINT NOT NULL",
    ),
    (
        "sdk_studio_search_index",
        "org_id TEXT NOT NULL, object_key TEXT NOT NULL, record_id TEXT NOT NULL,
    code TEXT NOT NULL, title TEXT NOT NULL, search_text TEXT NOT NULL,
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, object_key, record_id)",
    ),
    (
        "sdk_object_versions",
        "org_id TEXT NOT NULL, object_key TEXT NOT NULL, record_id TEXT NOT NULL,
    version BIGINT NOT NULL,
    PRIMARY KEY (org_id, object_key, record_id)",
    ),
];

const fn table_names<const N: usize>(tenant_only: bool) -> [&'static str; N] {
    let mut names = [""; N];
    let mut i = 0;
    let mut count = 0;
    while i < TABLES.len() {
        let name = TABLES[i].0;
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
    let mut sql = String::new();
    if pg {
        sql.push_str(PG_HEADER);
    }
    let mut policies = String::new();
    let mut sequences = Vec::new();
    for &(table, columns) in TABLES {
        let global = !SDK_TENANT_TABLES.contains(&table);
        if global == columns.contains("org_id TEXT") {
            return Err(SchemaGenError::InvalidTableSpec {
                table: table.into(),
                detail: "SDK table scope does not match org_id declaration".into(),
            });
        }
        sql.push_str(&format!("CREATE TABLE IF NOT EXISTS {table} (\n    "));
        if !pg {
            sql.push_str(
                &columns
                    .replace("BIGSERIAL PRIMARY KEY", "INTEGER PRIMARY KEY AUTOINCREMENT")
                    .replace("BIGINT", "INTEGER")
                    .replace("BOOLEAN", "INTEGER"),
            );
            sql.push_str("\n) STRICT;\n");
            continue;
        }
        sql.push_str(columns);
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
        for &(name, columns) in TABLES {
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
