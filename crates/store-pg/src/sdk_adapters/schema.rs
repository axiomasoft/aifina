//! Idempotent PostgreSQL 19 DDL for all `aifina-sdk-domain` and `erp-sdk-runtime` tables.
//! Every org-scoped table enforces `ENABLE ROW LEVEL SECURITY` + `FORCE ROW LEVEL SECURITY`
//! with an InitPlan policy matching `current_setting('app.org_id', true)`.

/// PG19 tables with `FORCE ROW LEVEL SECURITY` on all tenant-owned data.
pub const SDK_PG19_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sdk_orgs (
    org_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    legal_name TEXT NOT NULL,
    tax_id TEXT,
    base_currency TEXT NOT NULL,
    fiscal_year_start_month INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sdk_directions (
    org_id TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, id)
);

CREATE TABLE IF NOT EXISTS sdk_parties (
    org_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    display_name TEXT NOT NULL,
    tax_id TEXT,
    is_sensitive BOOLEAN NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, party_id)
);

CREATE TABLE IF NOT EXISTS sdk_contracts (
    org_id TEXT NOT NULL,
    contract_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    number TEXT NOT NULL,
    currency TEXT NOT NULL,
    signed_on TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, contract_id)
);

CREATE TABLE IF NOT EXISTS sdk_stock_items (
    org_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    sku TEXT NOT NULL,
    name TEXT NOT NULL,
    unit TEXT NOT NULL,
    default_price_minor BIGINT,
    default_price_currency TEXT,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, item_id)
);

CREATE TABLE IF NOT EXISTS sdk_warehouses (
    org_id TEXT NOT NULL,
    warehouse_id TEXT NOT NULL,
    code TEXT NOT NULL,
    name TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, warehouse_id)
);

CREATE TABLE IF NOT EXISTS sdk_accounts (
    org_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    code TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    currency TEXT,
    allow_manual_posting BOOLEAN NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, account_id)
);
CREATE INDEX IF NOT EXISTS idx_sdk_accounts_code ON sdk_accounts(org_id, code);

CREATE TABLE IF NOT EXISTS sdk_currency_rates (
    org_id TEXT NOT NULL,
    base_currency TEXT NOT NULL,
    quote_currency TEXT NOT NULL,
    effective_date TEXT NOT NULL,
    rate_num BIGINT NOT NULL,
    rate_den BIGINT NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY (org_id, base_currency, quote_currency, effective_date)
);

CREATE TABLE IF NOT EXISTS sdk_custom_catalogs (
    org_id TEXT NOT NULL,
    catalog_key TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    code TEXT NOT NULL,
    title TEXT NOT NULL,
    parent_id TEXT,
    owner_id TEXT,
    is_folder BOOLEAN NOT NULL,
    fields_json TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, catalog_key, entry_id)
);
CREATE INDEX IF NOT EXISTS idx_sdk_catalogs_parent ON sdk_custom_catalogs(org_id, catalog_key, parent_id);
CREATE INDEX IF NOT EXISTS idx_sdk_catalogs_owner ON sdk_custom_catalogs(org_id, catalog_key, owner_id);

CREATE TABLE IF NOT EXISTS sdk_documents (
    org_id TEXT NOT NULL,
    document_id TEXT NOT NULL,
    doc_kind TEXT NOT NULL,
    status TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    party_id TEXT,
    currency TEXT NOT NULL,
    total_minor BIGINT NOT NULL,
    required_capability TEXT,
    version BIGINT NOT NULL,
    header_json TEXT NOT NULL,
    lines_json TEXT NOT NULL,
    PRIMARY KEY (org_id, document_id)
);
CREATE INDEX IF NOT EXISTS idx_sdk_documents_kind_date ON sdk_documents(org_id, doc_kind, economic_date);

CREATE TABLE IF NOT EXISTS sdk_document_links (
    seq BIGSERIAL PRIMARY KEY,
    org_id TEXT NOT NULL,
    source_doc_id TEXT NOT NULL,
    target_module TEXT NOT NULL,
    target_entity_id TEXT NOT NULL,
    relation TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sdk_doc_links_src ON sdk_document_links(org_id, source_doc_id);

CREATE TABLE IF NOT EXISTS sdk_document_derivations (
    seq BIGSERIAL PRIMARY KEY,
    org_id TEXT NOT NULL,
    parent_doc_id TEXT NOT NULL,
    child_doc_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    target_ref TEXT
);
CREATE INDEX IF NOT EXISTS idx_sdk_deriv_parent ON sdk_document_derivations(org_id, parent_doc_id);
CREATE INDEX IF NOT EXISTS idx_sdk_deriv_child ON sdk_document_derivations(org_id, child_doc_id);

CREATE TABLE IF NOT EXISTS sdk_journal_entries (
    org_id TEXT NOT NULL,
    journal_entry_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    reverses_journal_id TEXT,
    UNIQUE (org_id, idempotency_key),
    PRIMARY KEY (org_id, journal_entry_id)
);

CREATE TABLE IF NOT EXISTS sdk_journal_legs (
    seq BIGSERIAL PRIMARY KEY,
    org_id TEXT NOT NULL,
    journal_entry_id TEXT NOT NULL,
    line_id TEXT NOT NULL,
    account_code TEXT NOT NULL,
    side TEXT NOT NULL,
    amount_minor BIGINT NOT NULL,
    currency TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    memo TEXT NOT NULL,
    dimensions_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sdk_journal_legs_acct ON sdk_journal_legs(org_id, account_code, currency, economic_date);
CREATE INDEX IF NOT EXISTS idx_sdk_journal_legs_entry ON sdk_journal_legs(org_id, journal_entry_id);

CREATE TABLE IF NOT EXISTS sdk_accum_guard_modes (
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    guard_mode TEXT NOT NULL,
    PRIMARY KEY (org_id, register_key)
);

CREATE TABLE IF NOT EXISTS sdk_accum_movements (
    seq BIGSERIAL PRIMARY KEY,
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    sign TEXT NOT NULL,
    dimensions_json TEXT NOT NULL,
    money_deltas_json TEXT NOT NULL,
    qty_deltas_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sdk_accum_reg_date ON sdk_accum_movements(org_id, register_key, economic_date);
CREATE INDEX IF NOT EXISTS idx_sdk_accum_doc ON sdk_accum_movements(org_id, source_document_id);

CREATE TABLE IF NOT EXISTS sdk_info_register (
    seq BIGSERIAL PRIMARY KEY,
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    valid_from TEXT NOT NULL,
    dimensions_json TEXT NOT NULL,
    values_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sdk_info_reg_date ON sdk_info_register(org_id, register_key, valid_from);

CREATE TABLE IF NOT EXISTS sdk_calc_register (
    seq BIGSERIAL PRIMARY KEY,
    org_id TEXT NOT NULL,
    record_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    calc_kind TEXT NOT NULL,
    action_period_start TEXT NOT NULL,
    action_period_end TEXT NOT NULL,
    base_period_start TEXT,
    base_period_end TEXT,
    is_reversal BOOLEAN NOT NULL,
    dimensions_json TEXT NOT NULL,
    amount_minor BIGINT NOT NULL,
    currency TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sdk_calc_reg_doc ON sdk_calc_register(org_id, register_key, source_document_id);

CREATE TABLE IF NOT EXISTS sdk_settings (
    org_id TEXT NOT NULL,
    setting_key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    version BIGINT NOT NULL,
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, setting_key)
);

CREATE TABLE IF NOT EXISTS sdk_treasury_payments (
    org_id TEXT NOT NULL,
    payment_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    amount_minor BIGINT NOT NULL,
    currency TEXT NOT NULL,
    due_date TEXT NOT NULL,
    budget_line_key TEXT NOT NULL,
    purpose TEXT NOT NULL,
    status TEXT NOT NULL,
    PRIMARY KEY (org_id, payment_id)
);

CREATE TABLE IF NOT EXISTS sdk_treasury_budgets (
    org_id TEXT NOT NULL,
    budget_line_key TEXT NOT NULL,
    period_key TEXT NOT NULL,
    limit_minor BIGINT NOT NULL,
    committed_minor BIGINT NOT NULL,
    currency TEXT NOT NULL,
    PRIMARY KEY (org_id, budget_line_key, period_key)
);

CREATE TABLE IF NOT EXISTS sdk_assets (
    org_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    inventory_number TEXT NOT NULL,
    name TEXT NOT NULL,
    initial_cost_minor BIGINT NOT NULL,
    accumulated_depr_minor BIGINT NOT NULL,
    currency TEXT NOT NULL,
    commissioned_on TEXT NOT NULL,
    useful_life_months INTEGER NOT NULL,
    active BOOLEAN NOT NULL,
    PRIMARY KEY (org_id, asset_id)
);

CREATE TABLE IF NOT EXISTS sdk_outbox (
    outbox_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    event_json TEXT NOT NULL,
    status TEXT NOT NULL,
    attempt_count INTEGER NOT NULL,
    fencing_token BIGINT NOT NULL,
    lease_owner TEXT,
    lease_until_ms BIGINT NOT NULL,
    next_attempt_at_ms BIGINT NOT NULL,
    last_error TEXT
);
CREATE INDEX IF NOT EXISTS idx_sdk_outbox_status ON sdk_outbox(status, next_attempt_at_ms, lease_until_ms);

CREATE TABLE IF NOT EXISTS sdk_event_inbox (
    org_id TEXT NOT NULL,
    subscriber_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    processed BOOLEAN NOT NULL,
    claimed_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, subscriber_id, event_id)
);

CREATE TABLE IF NOT EXISTS sdk_closed_periods (
    org_id TEXT NOT NULL,
    period_key TEXT NOT NULL,
    status TEXT NOT NULL,
    hard_seal BOOLEAN NOT NULL,
    closed_at_ms BIGINT NOT NULL,
    PRIMARY KEY (org_id, period_key)
);

CREATE TABLE IF NOT EXISTS sdk_scheduled_jobs (
    job_key TEXT PRIMARY KEY,
    module_id TEXT NOT NULL,
    interval_secs BIGINT NOT NULL,
    misfire_policy TEXT NOT NULL,
    lease_ms BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS sdk_job_leases (
    job_key TEXT NOT NULL,
    org_id TEXT NOT NULL,
    run_key TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    fencing_token BIGINT NOT NULL,
    lease_until_ms BIGINT NOT NULL,
    completed BOOLEAN NOT NULL,
    PRIMARY KEY (job_key, org_id, run_key)
);

CREATE TABLE IF NOT EXISTS sdk_job_runs (
    seq BIGSERIAL PRIMARY KEY,
    job_key TEXT NOT NULL,
    org_id TEXT NOT NULL,
    run_key TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    started_at_ms BIGINT NOT NULL,
    finished_at_ms BIGINT NOT NULL,
    status TEXT NOT NULL,
    diagnostic TEXT
);

DO $$
DECLARE
    tbl TEXT;
BEGIN
    FOREACH tbl IN ARRAY ARRAY[
        'sdk_orgs', 'sdk_directions', 'sdk_parties', 'sdk_contracts',
        'sdk_stock_items', 'sdk_warehouses', 'sdk_accounts', 'sdk_currency_rates',
        'sdk_custom_catalogs', 'sdk_documents', 'sdk_document_links',
        'sdk_document_derivations', 'sdk_journal_entries', 'sdk_journal_legs',
        'sdk_accum_guard_modes', 'sdk_accum_movements', 'sdk_info_register',
        'sdk_calc_register', 'sdk_settings', 'sdk_treasury_payments',
        'sdk_treasury_budgets', 'sdk_assets', 'sdk_event_inbox', 'sdk_closed_periods',
        'sdk_job_leases', 'sdk_job_runs'
    ]
    LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', tbl);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY', tbl);
        EXECUTE format('DROP POLICY IF EXISTS %I_org_isolation ON %I', tbl, tbl);
        EXECUTE format(
            'CREATE POLICY %I_org_isolation ON %I USING (org_id = (SELECT current_setting(''app.org_id'', true))) WITH CHECK (org_id = (SELECT current_setting(''app.org_id'', true)))',
            tbl, tbl
        );
    END LOOP;
END $$;
"#;
