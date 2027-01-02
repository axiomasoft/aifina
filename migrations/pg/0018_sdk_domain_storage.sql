-- SDK data is scoped by transaction-local axioma.org_id, including sdk_outbox.
-- Provision a separate relay login with membership in aifina_sdk_outbox_relay
-- only. Never grant this role to application users or make it an axioma_app member.
-- The relay has no BYPASSRLS. Its permissive SELECT and UPDATE policies add
-- cross-org access only for delivery, retries and dead-letter handling.
CREATE TABLE IF NOT EXISTS sdk_orgs (
    org_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, legal_name TEXT NOT NULL,
    tax_id TEXT, base_currency TEXT NOT NULL, fiscal_year_start_month INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_directions (
    org_id TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, id)
);
CREATE TABLE IF NOT EXISTS sdk_parties (
    org_id TEXT NOT NULL, party_id TEXT NOT NULL, kind TEXT NOT NULL,
    display_name TEXT NOT NULL, tax_id TEXT, is_sensitive BOOLEAN NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, party_id)
);
CREATE TABLE IF NOT EXISTS sdk_contracts (
    org_id TEXT NOT NULL, contract_id TEXT NOT NULL, party_id TEXT NOT NULL,
    number TEXT NOT NULL, currency TEXT NOT NULL, signed_on TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, contract_id)
);
CREATE TABLE IF NOT EXISTS sdk_stock_items (
    org_id TEXT NOT NULL, item_id TEXT NOT NULL, sku TEXT NOT NULL, name TEXT NOT NULL,
    unit TEXT NOT NULL, default_price_minor BIGINT, default_price_currency TEXT,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, item_id)
);
CREATE TABLE IF NOT EXISTS sdk_warehouses (
    org_id TEXT NOT NULL, warehouse_id TEXT NOT NULL, code TEXT NOT NULL,
    name TEXT NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, warehouse_id)
);
CREATE TABLE IF NOT EXISTS sdk_accounts (
    org_id TEXT NOT NULL, account_id TEXT NOT NULL, code TEXT NOT NULL,
    name TEXT NOT NULL, kind TEXT NOT NULL, currency TEXT,
    allow_manual_posting BOOLEAN NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, account_id)
);
CREATE TABLE IF NOT EXISTS sdk_currency_rates (
    org_id TEXT NOT NULL, base_currency TEXT NOT NULL, quote_currency TEXT NOT NULL,
    effective_date TEXT NOT NULL, rate_num BIGINT NOT NULL, rate_den BIGINT NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY (org_id, base_currency, quote_currency, effective_date)
);
CREATE TABLE IF NOT EXISTS sdk_custom_catalogs (
    org_id TEXT NOT NULL, catalog_key TEXT NOT NULL, entry_id TEXT NOT NULL,
    code TEXT NOT NULL, title TEXT NOT NULL, parent_id TEXT, owner_id TEXT,
    is_folder BOOLEAN NOT NULL, fields_json TEXT NOT NULL, active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, catalog_key, entry_id)
);
CREATE TABLE IF NOT EXISTS sdk_documents (
    org_id TEXT NOT NULL, document_id TEXT NOT NULL, doc_kind TEXT NOT NULL,
    status TEXT NOT NULL, economic_date TEXT NOT NULL, party_id TEXT,
    currency TEXT NOT NULL, total_minor BIGINT NOT NULL, required_capability TEXT,
    version BIGINT NOT NULL, header_json TEXT NOT NULL, lines_json TEXT NOT NULL,
    PRIMARY KEY (org_id, document_id)
);
CREATE TABLE IF NOT EXISTS sdk_document_links (
    seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, source_doc_id TEXT NOT NULL,
    target_module TEXT NOT NULL, target_entity_id TEXT NOT NULL, relation TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_document_derivations (
    seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, parent_doc_id TEXT NOT NULL,
    child_doc_id TEXT NOT NULL, relation TEXT NOT NULL, target_ref TEXT
);
CREATE TABLE IF NOT EXISTS sdk_journal_entries (
    org_id TEXT NOT NULL, journal_entry_id TEXT NOT NULL, idempotency_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL, economic_date TEXT NOT NULL,
    reverses_journal_id TEXT,
    UNIQUE (org_id, idempotency_key),
    PRIMARY KEY (org_id, journal_entry_id)
);
CREATE TABLE IF NOT EXISTS sdk_journal_legs (
    seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, journal_entry_id TEXT NOT NULL,
    line_id TEXT NOT NULL, account_code TEXT NOT NULL, side TEXT NOT NULL,
    amount_minor BIGINT NOT NULL, currency TEXT NOT NULL, economic_date TEXT NOT NULL,
    memo TEXT NOT NULL, dimensions_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_accum_guard_modes (
    org_id TEXT NOT NULL, register_key TEXT NOT NULL, guard_mode TEXT NOT NULL,
    PRIMARY KEY (org_id, register_key)
);
CREATE TABLE IF NOT EXISTS sdk_accum_movements (
    seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, register_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL, economic_date TEXT NOT NULL, sign TEXT NOT NULL,
    dimensions_json TEXT NOT NULL, money_deltas_json TEXT NOT NULL,
    qty_deltas_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_info_register (
    seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, register_key TEXT NOT NULL,
    valid_from TEXT NOT NULL, dimensions_json TEXT NOT NULL, values_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_calc_register (
    seq BIGSERIAL PRIMARY KEY, org_id TEXT NOT NULL, record_id TEXT NOT NULL,
    register_key TEXT NOT NULL, source_document_id TEXT NOT NULL,
    calc_kind TEXT NOT NULL, action_period_start TEXT NOT NULL,
    action_period_end TEXT NOT NULL, base_period_start TEXT, base_period_end TEXT,
    is_reversal BOOLEAN NOT NULL, dimensions_json TEXT NOT NULL,
    amount_minor BIGINT NOT NULL, currency TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_settings (
    org_id TEXT NOT NULL, setting_key TEXT NOT NULL, value_json TEXT NOT NULL,
    version BIGINT NOT NULL, updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, setting_key)
);
CREATE TABLE IF NOT EXISTS sdk_treasury_payments (
    org_id TEXT NOT NULL, payment_id TEXT NOT NULL, party_id TEXT NOT NULL,
    amount_minor BIGINT NOT NULL, currency TEXT NOT NULL, due_date TEXT NOT NULL,
    budget_line_key TEXT NOT NULL, purpose TEXT NOT NULL, status TEXT NOT NULL,
    PRIMARY KEY (org_id, payment_id)
);
CREATE TABLE IF NOT EXISTS sdk_treasury_budgets (
    org_id TEXT NOT NULL, budget_line_key TEXT NOT NULL, period_key TEXT NOT NULL,
    limit_minor BIGINT NOT NULL, committed_minor BIGINT NOT NULL,
    currency TEXT NOT NULL,
    PRIMARY KEY (org_id, budget_line_key, period_key)
);
CREATE TABLE IF NOT EXISTS sdk_assets (
    org_id TEXT NOT NULL, asset_id TEXT NOT NULL, inventory_number TEXT NOT NULL,
    name TEXT NOT NULL, initial_cost_minor BIGINT NOT NULL,
    accumulated_depr_minor BIGINT NOT NULL, currency TEXT NOT NULL,
    commissioned_on TEXT NOT NULL, useful_life_months INTEGER NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, asset_id)
);
CREATE TABLE IF NOT EXISTS sdk_outbox (
    outbox_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, event_json TEXT NOT NULL,
    status TEXT NOT NULL, attempt_count INTEGER NOT NULL, fencing_token BIGINT NOT NULL,
    lease_owner TEXT, lease_until_ms BIGINT NOT NULL,
    next_attempt_at_ms BIGINT NOT NULL, last_error TEXT
);
CREATE TABLE IF NOT EXISTS sdk_event_inbox (
    org_id TEXT NOT NULL, subscriber_id TEXT NOT NULL, event_id TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL, processed BOOLEAN NOT NULL,
    claimed_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, subscriber_id, event_id)
);
CREATE TABLE IF NOT EXISTS sdk_closed_periods (
    org_id TEXT NOT NULL, period_key TEXT NOT NULL, status TEXT NOT NULL,
    hard_seal BOOLEAN NOT NULL, closed_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, period_key)
);
CREATE TABLE IF NOT EXISTS sdk_scheduled_jobs (
    job_key TEXT PRIMARY KEY, module_id TEXT NOT NULL, interval_secs BIGINT NOT NULL,
    misfire_policy TEXT NOT NULL, lease_ms BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_job_leases (
    job_key TEXT NOT NULL, org_id TEXT NOT NULL, run_key TEXT NOT NULL,
    worker_id TEXT NOT NULL, fencing_token BIGINT NOT NULL,
    lease_until_ms BIGINT NOT NULL, completed BOOLEAN NOT NULL,
    PRIMARY KEY (job_key, org_id, run_key)
);
CREATE TABLE IF NOT EXISTS sdk_job_runs (
    seq BIGSERIAL PRIMARY KEY, job_key TEXT NOT NULL, org_id TEXT NOT NULL,
    run_key TEXT NOT NULL, worker_id TEXT NOT NULL, started_at_ms BIGINT NOT NULL,
    finished_at_ms BIGINT NOT NULL, status TEXT NOT NULL, diagnostic TEXT
);
CREATE TABLE IF NOT EXISTS sdk_metadata_revisions (
    revision_id BIGSERIAL PRIMARY KEY, digest_sha256 TEXT NOT NULL,
    bundle_json TEXT NOT NULL, status TEXT NOT NULL, error_detail TEXT,
    applied_at_ms BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS sdk_studio_search_index (
    org_id TEXT NOT NULL, object_key TEXT NOT NULL, record_id TEXT NOT NULL,
    code TEXT NOT NULL, title TEXT NOT NULL, search_text TEXT NOT NULL,
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, object_key, record_id)
);
CREATE TABLE IF NOT EXISTS sdk_object_versions (
    org_id TEXT NOT NULL, object_key TEXT NOT NULL, record_id TEXT NOT NULL,
    version BIGINT NOT NULL,
    PRIMARY KEY (org_id, object_key, record_id)
);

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
ALTER TABLE sdk_orgs ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_orgs FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_orgs_org_isolation ON sdk_orgs;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_orgs_axioma_app_tenant ON sdk_orgs;
        CREATE POLICY sdk_orgs_axioma_app_tenant ON sdk_orgs AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_orgs_axioma_app_scope ON sdk_orgs;
        CREATE POLICY sdk_orgs_axioma_app_scope ON sdk_orgs AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_orgs_aifina_app_tenant ON sdk_orgs;
        CREATE POLICY sdk_orgs_aifina_app_tenant ON sdk_orgs AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_orgs_aifina_app_scope ON sdk_orgs;
        CREATE POLICY sdk_orgs_aifina_app_scope ON sdk_orgs AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_orgs TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_orgs_migrator_tenant ON sdk_orgs;
        CREATE POLICY sdk_orgs_migrator_tenant ON sdk_orgs AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_orgs_migrator_scope ON sdk_orgs;
        CREATE POLICY sdk_orgs_migrator_scope ON sdk_orgs AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_directions ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_directions FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_directions_org_isolation ON sdk_directions;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_directions_axioma_app_tenant ON sdk_directions;
        CREATE POLICY sdk_directions_axioma_app_tenant ON sdk_directions AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_directions_axioma_app_scope ON sdk_directions;
        CREATE POLICY sdk_directions_axioma_app_scope ON sdk_directions AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_directions_aifina_app_tenant ON sdk_directions;
        CREATE POLICY sdk_directions_aifina_app_tenant ON sdk_directions AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_directions_aifina_app_scope ON sdk_directions;
        CREATE POLICY sdk_directions_aifina_app_scope ON sdk_directions AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_directions TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_directions_migrator_tenant ON sdk_directions;
        CREATE POLICY sdk_directions_migrator_tenant ON sdk_directions AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_directions_migrator_scope ON sdk_directions;
        CREATE POLICY sdk_directions_migrator_scope ON sdk_directions AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_parties ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_parties FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_parties_org_isolation ON sdk_parties;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_parties_axioma_app_tenant ON sdk_parties;
        CREATE POLICY sdk_parties_axioma_app_tenant ON sdk_parties AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_parties_axioma_app_scope ON sdk_parties;
        CREATE POLICY sdk_parties_axioma_app_scope ON sdk_parties AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_parties_aifina_app_tenant ON sdk_parties;
        CREATE POLICY sdk_parties_aifina_app_tenant ON sdk_parties AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_parties_aifina_app_scope ON sdk_parties;
        CREATE POLICY sdk_parties_aifina_app_scope ON sdk_parties AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_parties TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_parties_migrator_tenant ON sdk_parties;
        CREATE POLICY sdk_parties_migrator_tenant ON sdk_parties AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_parties_migrator_scope ON sdk_parties;
        CREATE POLICY sdk_parties_migrator_scope ON sdk_parties AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_contracts ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_contracts FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_contracts_org_isolation ON sdk_contracts;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_contracts_axioma_app_tenant ON sdk_contracts;
        CREATE POLICY sdk_contracts_axioma_app_tenant ON sdk_contracts AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_contracts_axioma_app_scope ON sdk_contracts;
        CREATE POLICY sdk_contracts_axioma_app_scope ON sdk_contracts AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_contracts_aifina_app_tenant ON sdk_contracts;
        CREATE POLICY sdk_contracts_aifina_app_tenant ON sdk_contracts AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_contracts_aifina_app_scope ON sdk_contracts;
        CREATE POLICY sdk_contracts_aifina_app_scope ON sdk_contracts AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_contracts TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_contracts_migrator_tenant ON sdk_contracts;
        CREATE POLICY sdk_contracts_migrator_tenant ON sdk_contracts AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_contracts_migrator_scope ON sdk_contracts;
        CREATE POLICY sdk_contracts_migrator_scope ON sdk_contracts AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_stock_items ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_stock_items FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_stock_items_org_isolation ON sdk_stock_items;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_stock_items_axioma_app_tenant ON sdk_stock_items;
        CREATE POLICY sdk_stock_items_axioma_app_tenant ON sdk_stock_items AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_stock_items_axioma_app_scope ON sdk_stock_items;
        CREATE POLICY sdk_stock_items_axioma_app_scope ON sdk_stock_items AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_stock_items_aifina_app_tenant ON sdk_stock_items;
        CREATE POLICY sdk_stock_items_aifina_app_tenant ON sdk_stock_items AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_stock_items_aifina_app_scope ON sdk_stock_items;
        CREATE POLICY sdk_stock_items_aifina_app_scope ON sdk_stock_items AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_stock_items TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_stock_items_migrator_tenant ON sdk_stock_items;
        CREATE POLICY sdk_stock_items_migrator_tenant ON sdk_stock_items AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_stock_items_migrator_scope ON sdk_stock_items;
        CREATE POLICY sdk_stock_items_migrator_scope ON sdk_stock_items AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_warehouses ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_warehouses FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_warehouses_org_isolation ON sdk_warehouses;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_warehouses_axioma_app_tenant ON sdk_warehouses;
        CREATE POLICY sdk_warehouses_axioma_app_tenant ON sdk_warehouses AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_warehouses_axioma_app_scope ON sdk_warehouses;
        CREATE POLICY sdk_warehouses_axioma_app_scope ON sdk_warehouses AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_warehouses_aifina_app_tenant ON sdk_warehouses;
        CREATE POLICY sdk_warehouses_aifina_app_tenant ON sdk_warehouses AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_warehouses_aifina_app_scope ON sdk_warehouses;
        CREATE POLICY sdk_warehouses_aifina_app_scope ON sdk_warehouses AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_warehouses TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_warehouses_migrator_tenant ON sdk_warehouses;
        CREATE POLICY sdk_warehouses_migrator_tenant ON sdk_warehouses AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_warehouses_migrator_scope ON sdk_warehouses;
        CREATE POLICY sdk_warehouses_migrator_scope ON sdk_warehouses AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_accounts ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_accounts FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_accounts_org_isolation ON sdk_accounts;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_accounts_axioma_app_tenant ON sdk_accounts;
        CREATE POLICY sdk_accounts_axioma_app_tenant ON sdk_accounts AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accounts_axioma_app_scope ON sdk_accounts;
        CREATE POLICY sdk_accounts_axioma_app_scope ON sdk_accounts AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_accounts_aifina_app_tenant ON sdk_accounts;
        CREATE POLICY sdk_accounts_aifina_app_tenant ON sdk_accounts AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accounts_aifina_app_scope ON sdk_accounts;
        CREATE POLICY sdk_accounts_aifina_app_scope ON sdk_accounts AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_accounts TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_accounts_migrator_tenant ON sdk_accounts;
        CREATE POLICY sdk_accounts_migrator_tenant ON sdk_accounts AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accounts_migrator_scope ON sdk_accounts;
        CREATE POLICY sdk_accounts_migrator_scope ON sdk_accounts AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_currency_rates ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_currency_rates FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_currency_rates_org_isolation ON sdk_currency_rates;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_currency_rates_axioma_app_tenant ON sdk_currency_rates;
        CREATE POLICY sdk_currency_rates_axioma_app_tenant ON sdk_currency_rates AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_currency_rates_axioma_app_scope ON sdk_currency_rates;
        CREATE POLICY sdk_currency_rates_axioma_app_scope ON sdk_currency_rates AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_currency_rates_aifina_app_tenant ON sdk_currency_rates;
        CREATE POLICY sdk_currency_rates_aifina_app_tenant ON sdk_currency_rates AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_currency_rates_aifina_app_scope ON sdk_currency_rates;
        CREATE POLICY sdk_currency_rates_aifina_app_scope ON sdk_currency_rates AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_currency_rates TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_currency_rates_migrator_tenant ON sdk_currency_rates;
        CREATE POLICY sdk_currency_rates_migrator_tenant ON sdk_currency_rates AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_currency_rates_migrator_scope ON sdk_currency_rates;
        CREATE POLICY sdk_currency_rates_migrator_scope ON sdk_currency_rates AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_custom_catalogs ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_custom_catalogs FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_custom_catalogs_org_isolation ON sdk_custom_catalogs;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_custom_catalogs_axioma_app_tenant ON sdk_custom_catalogs;
        CREATE POLICY sdk_custom_catalogs_axioma_app_tenant ON sdk_custom_catalogs AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_custom_catalogs_axioma_app_scope ON sdk_custom_catalogs;
        CREATE POLICY sdk_custom_catalogs_axioma_app_scope ON sdk_custom_catalogs AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_custom_catalogs_aifina_app_tenant ON sdk_custom_catalogs;
        CREATE POLICY sdk_custom_catalogs_aifina_app_tenant ON sdk_custom_catalogs AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_custom_catalogs_aifina_app_scope ON sdk_custom_catalogs;
        CREATE POLICY sdk_custom_catalogs_aifina_app_scope ON sdk_custom_catalogs AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_custom_catalogs TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_custom_catalogs_migrator_tenant ON sdk_custom_catalogs;
        CREATE POLICY sdk_custom_catalogs_migrator_tenant ON sdk_custom_catalogs AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_custom_catalogs_migrator_scope ON sdk_custom_catalogs;
        CREATE POLICY sdk_custom_catalogs_migrator_scope ON sdk_custom_catalogs AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_documents ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_documents FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_documents_org_isolation ON sdk_documents;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_documents_axioma_app_tenant ON sdk_documents;
        CREATE POLICY sdk_documents_axioma_app_tenant ON sdk_documents AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_documents_axioma_app_scope ON sdk_documents;
        CREATE POLICY sdk_documents_axioma_app_scope ON sdk_documents AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_documents_aifina_app_tenant ON sdk_documents;
        CREATE POLICY sdk_documents_aifina_app_tenant ON sdk_documents AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_documents_aifina_app_scope ON sdk_documents;
        CREATE POLICY sdk_documents_aifina_app_scope ON sdk_documents AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_documents TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_documents_migrator_tenant ON sdk_documents;
        CREATE POLICY sdk_documents_migrator_tenant ON sdk_documents AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_documents_migrator_scope ON sdk_documents;
        CREATE POLICY sdk_documents_migrator_scope ON sdk_documents AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_document_links ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_document_links FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_document_links_org_isolation ON sdk_document_links;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_document_links_axioma_app_tenant ON sdk_document_links;
        CREATE POLICY sdk_document_links_axioma_app_tenant ON sdk_document_links AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_document_links_axioma_app_scope ON sdk_document_links;
        CREATE POLICY sdk_document_links_axioma_app_scope ON sdk_document_links AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_document_links_aifina_app_tenant ON sdk_document_links;
        CREATE POLICY sdk_document_links_aifina_app_tenant ON sdk_document_links AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_document_links_aifina_app_scope ON sdk_document_links;
        CREATE POLICY sdk_document_links_aifina_app_scope ON sdk_document_links AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_document_links TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_document_links_migrator_tenant ON sdk_document_links;
        CREATE POLICY sdk_document_links_migrator_tenant ON sdk_document_links AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_document_links_migrator_scope ON sdk_document_links;
        CREATE POLICY sdk_document_links_migrator_scope ON sdk_document_links AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_document_derivations ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_document_derivations FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_document_derivations_org_isolation ON sdk_document_derivations;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_document_derivations_axioma_app_tenant ON sdk_document_derivations;
        CREATE POLICY sdk_document_derivations_axioma_app_tenant ON sdk_document_derivations AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_document_derivations_axioma_app_scope ON sdk_document_derivations;
        CREATE POLICY sdk_document_derivations_axioma_app_scope ON sdk_document_derivations AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_document_derivations_aifina_app_tenant ON sdk_document_derivations;
        CREATE POLICY sdk_document_derivations_aifina_app_tenant ON sdk_document_derivations AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_document_derivations_aifina_app_scope ON sdk_document_derivations;
        CREATE POLICY sdk_document_derivations_aifina_app_scope ON sdk_document_derivations AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_document_derivations TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_document_derivations_migrator_tenant ON sdk_document_derivations;
        CREATE POLICY sdk_document_derivations_migrator_tenant ON sdk_document_derivations AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_document_derivations_migrator_scope ON sdk_document_derivations;
        CREATE POLICY sdk_document_derivations_migrator_scope ON sdk_document_derivations AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_journal_entries ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_journal_entries FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_journal_entries_org_isolation ON sdk_journal_entries;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_journal_entries_axioma_app_tenant ON sdk_journal_entries;
        CREATE POLICY sdk_journal_entries_axioma_app_tenant ON sdk_journal_entries AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_journal_entries_axioma_app_scope ON sdk_journal_entries;
        CREATE POLICY sdk_journal_entries_axioma_app_scope ON sdk_journal_entries AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_journal_entries_aifina_app_tenant ON sdk_journal_entries;
        CREATE POLICY sdk_journal_entries_aifina_app_tenant ON sdk_journal_entries AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_journal_entries_aifina_app_scope ON sdk_journal_entries;
        CREATE POLICY sdk_journal_entries_aifina_app_scope ON sdk_journal_entries AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_journal_entries TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_journal_entries_migrator_tenant ON sdk_journal_entries;
        CREATE POLICY sdk_journal_entries_migrator_tenant ON sdk_journal_entries AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_journal_entries_migrator_scope ON sdk_journal_entries;
        CREATE POLICY sdk_journal_entries_migrator_scope ON sdk_journal_entries AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_journal_legs ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_journal_legs FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_journal_legs_org_isolation ON sdk_journal_legs;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_journal_legs_axioma_app_tenant ON sdk_journal_legs;
        CREATE POLICY sdk_journal_legs_axioma_app_tenant ON sdk_journal_legs AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_journal_legs_axioma_app_scope ON sdk_journal_legs;
        CREATE POLICY sdk_journal_legs_axioma_app_scope ON sdk_journal_legs AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_journal_legs_aifina_app_tenant ON sdk_journal_legs;
        CREATE POLICY sdk_journal_legs_aifina_app_tenant ON sdk_journal_legs AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_journal_legs_aifina_app_scope ON sdk_journal_legs;
        CREATE POLICY sdk_journal_legs_aifina_app_scope ON sdk_journal_legs AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_journal_legs TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_journal_legs_migrator_tenant ON sdk_journal_legs;
        CREATE POLICY sdk_journal_legs_migrator_tenant ON sdk_journal_legs AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_journal_legs_migrator_scope ON sdk_journal_legs;
        CREATE POLICY sdk_journal_legs_migrator_scope ON sdk_journal_legs AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_accum_guard_modes ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_accum_guard_modes FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_accum_guard_modes_org_isolation ON sdk_accum_guard_modes;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_accum_guard_modes_axioma_app_tenant ON sdk_accum_guard_modes;
        CREATE POLICY sdk_accum_guard_modes_axioma_app_tenant ON sdk_accum_guard_modes AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accum_guard_modes_axioma_app_scope ON sdk_accum_guard_modes;
        CREATE POLICY sdk_accum_guard_modes_axioma_app_scope ON sdk_accum_guard_modes AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_accum_guard_modes_aifina_app_tenant ON sdk_accum_guard_modes;
        CREATE POLICY sdk_accum_guard_modes_aifina_app_tenant ON sdk_accum_guard_modes AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accum_guard_modes_aifina_app_scope ON sdk_accum_guard_modes;
        CREATE POLICY sdk_accum_guard_modes_aifina_app_scope ON sdk_accum_guard_modes AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_accum_guard_modes TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_accum_guard_modes_migrator_tenant ON sdk_accum_guard_modes;
        CREATE POLICY sdk_accum_guard_modes_migrator_tenant ON sdk_accum_guard_modes AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accum_guard_modes_migrator_scope ON sdk_accum_guard_modes;
        CREATE POLICY sdk_accum_guard_modes_migrator_scope ON sdk_accum_guard_modes AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_accum_movements ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_accum_movements FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_accum_movements_org_isolation ON sdk_accum_movements;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_accum_movements_axioma_app_tenant ON sdk_accum_movements;
        CREATE POLICY sdk_accum_movements_axioma_app_tenant ON sdk_accum_movements AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accum_movements_axioma_app_scope ON sdk_accum_movements;
        CREATE POLICY sdk_accum_movements_axioma_app_scope ON sdk_accum_movements AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_accum_movements_aifina_app_tenant ON sdk_accum_movements;
        CREATE POLICY sdk_accum_movements_aifina_app_tenant ON sdk_accum_movements AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accum_movements_aifina_app_scope ON sdk_accum_movements;
        CREATE POLICY sdk_accum_movements_aifina_app_scope ON sdk_accum_movements AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_accum_movements TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_accum_movements_migrator_tenant ON sdk_accum_movements;
        CREATE POLICY sdk_accum_movements_migrator_tenant ON sdk_accum_movements AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_accum_movements_migrator_scope ON sdk_accum_movements;
        CREATE POLICY sdk_accum_movements_migrator_scope ON sdk_accum_movements AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_info_register ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_info_register FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_info_register_org_isolation ON sdk_info_register;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_info_register_axioma_app_tenant ON sdk_info_register;
        CREATE POLICY sdk_info_register_axioma_app_tenant ON sdk_info_register AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_info_register_axioma_app_scope ON sdk_info_register;
        CREATE POLICY sdk_info_register_axioma_app_scope ON sdk_info_register AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_info_register_aifina_app_tenant ON sdk_info_register;
        CREATE POLICY sdk_info_register_aifina_app_tenant ON sdk_info_register AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_info_register_aifina_app_scope ON sdk_info_register;
        CREATE POLICY sdk_info_register_aifina_app_scope ON sdk_info_register AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_info_register TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_info_register_migrator_tenant ON sdk_info_register;
        CREATE POLICY sdk_info_register_migrator_tenant ON sdk_info_register AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_info_register_migrator_scope ON sdk_info_register;
        CREATE POLICY sdk_info_register_migrator_scope ON sdk_info_register AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_calc_register ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_calc_register FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_calc_register_org_isolation ON sdk_calc_register;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_calc_register_axioma_app_tenant ON sdk_calc_register;
        CREATE POLICY sdk_calc_register_axioma_app_tenant ON sdk_calc_register AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_calc_register_axioma_app_scope ON sdk_calc_register;
        CREATE POLICY sdk_calc_register_axioma_app_scope ON sdk_calc_register AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_calc_register_aifina_app_tenant ON sdk_calc_register;
        CREATE POLICY sdk_calc_register_aifina_app_tenant ON sdk_calc_register AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_calc_register_aifina_app_scope ON sdk_calc_register;
        CREATE POLICY sdk_calc_register_aifina_app_scope ON sdk_calc_register AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_calc_register TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_calc_register_migrator_tenant ON sdk_calc_register;
        CREATE POLICY sdk_calc_register_migrator_tenant ON sdk_calc_register AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_calc_register_migrator_scope ON sdk_calc_register;
        CREATE POLICY sdk_calc_register_migrator_scope ON sdk_calc_register AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_settings FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_settings_org_isolation ON sdk_settings;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_settings_axioma_app_tenant ON sdk_settings;
        CREATE POLICY sdk_settings_axioma_app_tenant ON sdk_settings AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_settings_axioma_app_scope ON sdk_settings;
        CREATE POLICY sdk_settings_axioma_app_scope ON sdk_settings AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_settings_aifina_app_tenant ON sdk_settings;
        CREATE POLICY sdk_settings_aifina_app_tenant ON sdk_settings AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_settings_aifina_app_scope ON sdk_settings;
        CREATE POLICY sdk_settings_aifina_app_scope ON sdk_settings AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_settings TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_settings_migrator_tenant ON sdk_settings;
        CREATE POLICY sdk_settings_migrator_tenant ON sdk_settings AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_settings_migrator_scope ON sdk_settings;
        CREATE POLICY sdk_settings_migrator_scope ON sdk_settings AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_treasury_payments ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_treasury_payments FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_treasury_payments_org_isolation ON sdk_treasury_payments;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_treasury_payments_axioma_app_tenant ON sdk_treasury_payments;
        CREATE POLICY sdk_treasury_payments_axioma_app_tenant ON sdk_treasury_payments AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_treasury_payments_axioma_app_scope ON sdk_treasury_payments;
        CREATE POLICY sdk_treasury_payments_axioma_app_scope ON sdk_treasury_payments AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_treasury_payments_aifina_app_tenant ON sdk_treasury_payments;
        CREATE POLICY sdk_treasury_payments_aifina_app_tenant ON sdk_treasury_payments AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_treasury_payments_aifina_app_scope ON sdk_treasury_payments;
        CREATE POLICY sdk_treasury_payments_aifina_app_scope ON sdk_treasury_payments AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_treasury_payments TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_treasury_payments_migrator_tenant ON sdk_treasury_payments;
        CREATE POLICY sdk_treasury_payments_migrator_tenant ON sdk_treasury_payments AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_treasury_payments_migrator_scope ON sdk_treasury_payments;
        CREATE POLICY sdk_treasury_payments_migrator_scope ON sdk_treasury_payments AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_treasury_budgets ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_treasury_budgets FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_treasury_budgets_org_isolation ON sdk_treasury_budgets;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_treasury_budgets_axioma_app_tenant ON sdk_treasury_budgets;
        CREATE POLICY sdk_treasury_budgets_axioma_app_tenant ON sdk_treasury_budgets AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_treasury_budgets_axioma_app_scope ON sdk_treasury_budgets;
        CREATE POLICY sdk_treasury_budgets_axioma_app_scope ON sdk_treasury_budgets AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_treasury_budgets_aifina_app_tenant ON sdk_treasury_budgets;
        CREATE POLICY sdk_treasury_budgets_aifina_app_tenant ON sdk_treasury_budgets AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_treasury_budgets_aifina_app_scope ON sdk_treasury_budgets;
        CREATE POLICY sdk_treasury_budgets_aifina_app_scope ON sdk_treasury_budgets AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_treasury_budgets TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_treasury_budgets_migrator_tenant ON sdk_treasury_budgets;
        CREATE POLICY sdk_treasury_budgets_migrator_tenant ON sdk_treasury_budgets AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_treasury_budgets_migrator_scope ON sdk_treasury_budgets;
        CREATE POLICY sdk_treasury_budgets_migrator_scope ON sdk_treasury_budgets AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_assets ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_assets FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_assets_org_isolation ON sdk_assets;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_assets_axioma_app_tenant ON sdk_assets;
        CREATE POLICY sdk_assets_axioma_app_tenant ON sdk_assets AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_assets_axioma_app_scope ON sdk_assets;
        CREATE POLICY sdk_assets_axioma_app_scope ON sdk_assets AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_assets_aifina_app_tenant ON sdk_assets;
        CREATE POLICY sdk_assets_aifina_app_tenant ON sdk_assets AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_assets_aifina_app_scope ON sdk_assets;
        CREATE POLICY sdk_assets_aifina_app_scope ON sdk_assets AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_assets TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_assets_migrator_tenant ON sdk_assets;
        CREATE POLICY sdk_assets_migrator_tenant ON sdk_assets AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_assets_migrator_scope ON sdk_assets;
        CREATE POLICY sdk_assets_migrator_scope ON sdk_assets AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_outbox FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_outbox_org_isolation ON sdk_outbox;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_outbox_axioma_app_tenant ON sdk_outbox;
        CREATE POLICY sdk_outbox_axioma_app_tenant ON sdk_outbox AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_outbox_axioma_app_scope ON sdk_outbox;
        CREATE POLICY sdk_outbox_axioma_app_scope ON sdk_outbox AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_outbox_aifina_app_tenant ON sdk_outbox;
        CREATE POLICY sdk_outbox_aifina_app_tenant ON sdk_outbox AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_outbox_aifina_app_scope ON sdk_outbox;
        CREATE POLICY sdk_outbox_aifina_app_scope ON sdk_outbox AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_outbox TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_outbox_migrator_tenant ON sdk_outbox;
        CREATE POLICY sdk_outbox_migrator_tenant ON sdk_outbox AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_outbox_migrator_scope ON sdk_outbox;
        CREATE POLICY sdk_outbox_migrator_scope ON sdk_outbox AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_event_inbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_event_inbox FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_event_inbox_org_isolation ON sdk_event_inbox;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_event_inbox_axioma_app_tenant ON sdk_event_inbox;
        CREATE POLICY sdk_event_inbox_axioma_app_tenant ON sdk_event_inbox AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_event_inbox_axioma_app_scope ON sdk_event_inbox;
        CREATE POLICY sdk_event_inbox_axioma_app_scope ON sdk_event_inbox AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_event_inbox_aifina_app_tenant ON sdk_event_inbox;
        CREATE POLICY sdk_event_inbox_aifina_app_tenant ON sdk_event_inbox AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_event_inbox_aifina_app_scope ON sdk_event_inbox;
        CREATE POLICY sdk_event_inbox_aifina_app_scope ON sdk_event_inbox AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_event_inbox TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_event_inbox_migrator_tenant ON sdk_event_inbox;
        CREATE POLICY sdk_event_inbox_migrator_tenant ON sdk_event_inbox AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_event_inbox_migrator_scope ON sdk_event_inbox;
        CREATE POLICY sdk_event_inbox_migrator_scope ON sdk_event_inbox AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_closed_periods ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_closed_periods FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_closed_periods_org_isolation ON sdk_closed_periods;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_closed_periods_axioma_app_tenant ON sdk_closed_periods;
        CREATE POLICY sdk_closed_periods_axioma_app_tenant ON sdk_closed_periods AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_closed_periods_axioma_app_scope ON sdk_closed_periods;
        CREATE POLICY sdk_closed_periods_axioma_app_scope ON sdk_closed_periods AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_closed_periods_aifina_app_tenant ON sdk_closed_periods;
        CREATE POLICY sdk_closed_periods_aifina_app_tenant ON sdk_closed_periods AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_closed_periods_aifina_app_scope ON sdk_closed_periods;
        CREATE POLICY sdk_closed_periods_aifina_app_scope ON sdk_closed_periods AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_closed_periods TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_closed_periods_migrator_tenant ON sdk_closed_periods;
        CREATE POLICY sdk_closed_periods_migrator_tenant ON sdk_closed_periods AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_closed_periods_migrator_scope ON sdk_closed_periods;
        CREATE POLICY sdk_closed_periods_migrator_scope ON sdk_closed_periods AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_job_leases ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_job_leases FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_job_leases_org_isolation ON sdk_job_leases;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_job_leases_axioma_app_tenant ON sdk_job_leases;
        CREATE POLICY sdk_job_leases_axioma_app_tenant ON sdk_job_leases AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_job_leases_axioma_app_scope ON sdk_job_leases;
        CREATE POLICY sdk_job_leases_axioma_app_scope ON sdk_job_leases AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_job_leases_aifina_app_tenant ON sdk_job_leases;
        CREATE POLICY sdk_job_leases_aifina_app_tenant ON sdk_job_leases AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_job_leases_aifina_app_scope ON sdk_job_leases;
        CREATE POLICY sdk_job_leases_aifina_app_scope ON sdk_job_leases AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_job_leases TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_job_leases_migrator_tenant ON sdk_job_leases;
        CREATE POLICY sdk_job_leases_migrator_tenant ON sdk_job_leases AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_job_leases_migrator_scope ON sdk_job_leases;
        CREATE POLICY sdk_job_leases_migrator_scope ON sdk_job_leases AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
ALTER TABLE sdk_job_runs ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_job_runs FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_job_runs_org_isolation ON sdk_job_runs;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_job_runs_axioma_app_tenant ON sdk_job_runs;
        CREATE POLICY sdk_job_runs_axioma_app_tenant ON sdk_job_runs AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_job_runs_axioma_app_scope ON sdk_job_runs;
        CREATE POLICY sdk_job_runs_axioma_app_scope ON sdk_job_runs AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_job_runs_aifina_app_tenant ON sdk_job_runs;
        CREATE POLICY sdk_job_runs_aifina_app_tenant ON sdk_job_runs AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_job_runs_aifina_app_scope ON sdk_job_runs;
        CREATE POLICY sdk_job_runs_aifina_app_scope ON sdk_job_runs AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_job_runs TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_job_runs_migrator_tenant ON sdk_job_runs;
        CREATE POLICY sdk_job_runs_migrator_tenant ON sdk_job_runs AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_job_runs_migrator_scope ON sdk_job_runs;
        CREATE POLICY sdk_job_runs_migrator_scope ON sdk_job_runs AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
DROP POLICY IF EXISTS sdk_studio_search_index_org_iso ON sdk_studio_search_index;
ALTER TABLE sdk_studio_search_index ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_studio_search_index FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_studio_search_index_org_isolation ON sdk_studio_search_index;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_studio_search_index_axioma_app_tenant ON sdk_studio_search_index;
        CREATE POLICY sdk_studio_search_index_axioma_app_tenant ON sdk_studio_search_index AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_studio_search_index_axioma_app_scope ON sdk_studio_search_index;
        CREATE POLICY sdk_studio_search_index_axioma_app_scope ON sdk_studio_search_index AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_studio_search_index_aifina_app_tenant ON sdk_studio_search_index;
        CREATE POLICY sdk_studio_search_index_aifina_app_tenant ON sdk_studio_search_index AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_studio_search_index_aifina_app_scope ON sdk_studio_search_index;
        CREATE POLICY sdk_studio_search_index_aifina_app_scope ON sdk_studio_search_index AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_studio_search_index TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_studio_search_index_migrator_tenant ON sdk_studio_search_index;
        CREATE POLICY sdk_studio_search_index_migrator_tenant ON sdk_studio_search_index AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_studio_search_index_migrator_scope ON sdk_studio_search_index;
        CREATE POLICY sdk_studio_search_index_migrator_scope ON sdk_studio_search_index AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;
DROP POLICY IF EXISTS sdk_object_versions_org_iso ON sdk_object_versions;
ALTER TABLE sdk_object_versions ENABLE ROW LEVEL SECURITY;
ALTER TABLE sdk_object_versions FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS sdk_object_versions_org_isolation ON sdk_object_versions;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        DROP POLICY IF EXISTS sdk_object_versions_axioma_app_tenant ON sdk_object_versions;
        CREATE POLICY sdk_object_versions_axioma_app_tenant ON sdk_object_versions AS RESTRICTIVE FOR ALL TO axioma_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_object_versions_axioma_app_scope ON sdk_object_versions;
        CREATE POLICY sdk_object_versions_axioma_app_scope ON sdk_object_versions AS PERMISSIVE FOR ALL TO axioma_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        DROP POLICY IF EXISTS sdk_object_versions_aifina_app_tenant ON sdk_object_versions;
        CREATE POLICY sdk_object_versions_aifina_app_tenant ON sdk_object_versions AS RESTRICTIVE FOR ALL TO aifina_app
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''))
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_object_versions_aifina_app_scope ON sdk_object_versions;
        CREATE POLICY sdk_object_versions_aifina_app_scope ON sdk_object_versions AS PERMISSIVE FOR ALL TO aifina_app
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL)
            WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_migrator') THEN
        GRANT SELECT (org_id) ON sdk_object_versions TO aifina_migrator;
        DROP POLICY IF EXISTS sdk_object_versions_migrator_tenant ON sdk_object_versions;
        CREATE POLICY sdk_object_versions_migrator_tenant ON sdk_object_versions AS RESTRICTIVE FOR SELECT TO aifina_migrator
            USING (org_id = NULLIF(current_setting('axioma.org_id', true), ''));
        DROP POLICY IF EXISTS sdk_object_versions_migrator_scope ON sdk_object_versions;
        CREATE POLICY sdk_object_versions_migrator_scope ON sdk_object_versions AS PERMISSIVE FOR SELECT TO aifina_migrator
            USING (NULLIF(current_setting('axioma.org_id', true), '') IS NOT NULL);
    END IF;
END $$;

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
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
        IF NOT has_schema_privilege('axioma_app', 'public', 'USAGE') THEN
            GRANT USAGE ON SCHEMA public TO axioma_app;
        END IF;
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE sdk_orgs, sdk_directions, sdk_parties, sdk_contracts, sdk_stock_items, sdk_warehouses, sdk_accounts, sdk_currency_rates, sdk_custom_catalogs, sdk_documents, sdk_document_links, sdk_document_derivations, sdk_journal_entries, sdk_journal_legs, sdk_accum_guard_modes, sdk_accum_movements, sdk_info_register, sdk_calc_register, sdk_settings, sdk_treasury_payments, sdk_treasury_budgets, sdk_assets, sdk_outbox, sdk_event_inbox, sdk_closed_periods, sdk_scheduled_jobs, sdk_job_leases, sdk_job_runs, sdk_metadata_revisions, sdk_studio_search_index, sdk_object_versions TO axioma_app;
        GRANT USAGE, SELECT ON SEQUENCE sdk_document_links_seq_seq, sdk_document_derivations_seq_seq, sdk_journal_legs_seq_seq, sdk_accum_movements_seq_seq, sdk_info_register_seq_seq, sdk_calc_register_seq_seq, sdk_job_runs_seq_seq, sdk_metadata_revisions_revision_id_seq TO axioma_app;
    END IF;
END $$;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
        IF NOT has_schema_privilege('aifina_app', 'public', 'USAGE') THEN
            GRANT USAGE ON SCHEMA public TO aifina_app;
        END IF;
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE sdk_orgs, sdk_directions, sdk_parties, sdk_contracts, sdk_stock_items, sdk_warehouses, sdk_accounts, sdk_currency_rates, sdk_custom_catalogs, sdk_documents, sdk_document_links, sdk_document_derivations, sdk_journal_entries, sdk_journal_legs, sdk_accum_guard_modes, sdk_accum_movements, sdk_info_register, sdk_calc_register, sdk_settings, sdk_treasury_payments, sdk_treasury_budgets, sdk_assets, sdk_outbox, sdk_event_inbox, sdk_closed_periods, sdk_scheduled_jobs, sdk_job_leases, sdk_job_runs, sdk_metadata_revisions, sdk_studio_search_index, sdk_object_versions TO aifina_app;
        GRANT USAGE, SELECT ON SEQUENCE sdk_document_links_seq_seq, sdk_document_derivations_seq_seq, sdk_journal_legs_seq_seq, sdk_accum_movements_seq_seq, sdk_info_register_seq_seq, sdk_calc_register_seq_seq, sdk_job_runs_seq_seq, sdk_metadata_revisions_revision_id_seq TO aifina_app;
    END IF;
END $$;
