//! Idempotent SQLite 3.54 `STRICT` DDL for all `aifina-sdk-domain` and `erp-sdk-runtime` tables.
//! Strictly ZERO `REAL`/`FLOAT`/`DOUBLE` columns; integer minor units & micro quantities only.

/// Creates every `sdk_*` table and index required by `SqliteSdkAdapterBundle`.
pub const SDK_SQLITE_STRICT_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sdk_orgs (
    org_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    legal_name TEXT NOT NULL,
    tax_id TEXT,
    base_currency TEXT NOT NULL,
    fiscal_year_start_month INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_directions (
    org_id TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_parties (
    org_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    display_name TEXT NOT NULL,
    tax_id TEXT,
    is_sensitive INTEGER NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, party_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_contracts (
    org_id TEXT NOT NULL,
    contract_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    number TEXT NOT NULL,
    currency TEXT NOT NULL,
    signed_on TEXT NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, contract_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_stock_items (
    org_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    sku TEXT NOT NULL,
    name TEXT NOT NULL,
    unit TEXT NOT NULL,
    default_price_minor INTEGER,
    default_price_currency TEXT,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, item_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_warehouses (
    org_id TEXT NOT NULL,
    warehouse_id TEXT NOT NULL,
    code TEXT NOT NULL,
    name TEXT NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, warehouse_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_accounts (
    org_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    code TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    currency TEXT,
    allow_manual_posting INTEGER NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, account_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_accounts_code ON sdk_accounts(org_id, code);

CREATE TABLE IF NOT EXISTS sdk_currency_rates (
    org_id TEXT NOT NULL,
    base_currency TEXT NOT NULL,
    quote_currency TEXT NOT NULL,
    effective_date TEXT NOT NULL,
    rate_num INTEGER NOT NULL,
    rate_den INTEGER NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY (org_id, base_currency, quote_currency, effective_date)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_custom_catalogs (
    org_id TEXT NOT NULL,
    catalog_key TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    code TEXT NOT NULL,
    title TEXT NOT NULL,
    parent_id TEXT,
    owner_id TEXT,
    is_folder INTEGER NOT NULL,
    fields_json TEXT NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, catalog_key, entry_id)
) STRICT;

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
    total_minor INTEGER NOT NULL,
    required_capability TEXT,
    version INTEGER NOT NULL,
    header_json TEXT NOT NULL,
    lines_json TEXT NOT NULL,
    PRIMARY KEY (org_id, document_id)
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_documents_kind_date ON sdk_documents(org_id, doc_kind, economic_date);

CREATE TABLE IF NOT EXISTS sdk_document_links (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    source_doc_id TEXT NOT NULL,
    target_module TEXT NOT NULL,
    target_entity_id TEXT NOT NULL,
    relation TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_doc_links_src ON sdk_document_links(org_id, source_doc_id);

CREATE TABLE IF NOT EXISTS sdk_document_derivations (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    parent_doc_id TEXT NOT NULL,
    child_doc_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    target_ref TEXT
) STRICT;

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
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_journal_legs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    journal_entry_id TEXT NOT NULL,
    line_id TEXT NOT NULL,
    account_code TEXT NOT NULL,
    side TEXT NOT NULL,
    amount_minor INTEGER NOT NULL,
    currency TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    memo TEXT NOT NULL,
    dimensions_json TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_journal_legs_acct ON sdk_journal_legs(org_id, account_code, currency, economic_date);
CREATE INDEX IF NOT EXISTS idx_sdk_journal_legs_entry ON sdk_journal_legs(org_id, journal_entry_id);

CREATE TABLE IF NOT EXISTS sdk_accum_guard_modes (
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    guard_mode TEXT NOT NULL,
    PRIMARY KEY (org_id, register_key)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_accum_movements (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    sign TEXT NOT NULL,
    dimensions_json TEXT NOT NULL,
    money_deltas_json TEXT NOT NULL,
    qty_deltas_json TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_accum_reg_date ON sdk_accum_movements(org_id, register_key, economic_date);
CREATE INDEX IF NOT EXISTS idx_sdk_accum_doc ON sdk_accum_movements(org_id, source_document_id);

CREATE TABLE IF NOT EXISTS sdk_info_register (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    valid_from TEXT NOT NULL,
    dimensions_json TEXT NOT NULL,
    values_json TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_info_reg_date ON sdk_info_register(org_id, register_key, valid_from);

CREATE TABLE IF NOT EXISTS sdk_calc_register (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    record_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    calc_kind TEXT NOT NULL,
    action_period_start TEXT NOT NULL,
    action_period_end TEXT NOT NULL,
    base_period_start TEXT,
    base_period_end TEXT,
    is_reversal INTEGER NOT NULL,
    dimensions_json TEXT NOT NULL,
    amount_minor INTEGER NOT NULL,
    currency TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_calc_reg_doc ON sdk_calc_register(org_id, register_key, source_document_id);

CREATE TABLE IF NOT EXISTS sdk_settings (
    org_id TEXT NOT NULL,
    setting_key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    version INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, setting_key)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_treasury_payments (
    org_id TEXT NOT NULL,
    payment_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    amount_minor INTEGER NOT NULL,
    currency TEXT NOT NULL,
    due_date TEXT NOT NULL,
    budget_line_key TEXT NOT NULL,
    purpose TEXT NOT NULL,
    status TEXT NOT NULL,
    PRIMARY KEY (org_id, payment_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_treasury_budgets (
    org_id TEXT NOT NULL,
    budget_line_key TEXT NOT NULL,
    period_key TEXT NOT NULL,
    limit_minor INTEGER NOT NULL,
    committed_minor INTEGER NOT NULL,
    currency TEXT NOT NULL,
    PRIMARY KEY (org_id, budget_line_key, period_key)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_assets (
    org_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    inventory_number TEXT NOT NULL,
    name TEXT NOT NULL,
    initial_cost_minor INTEGER NOT NULL,
    accumulated_depr_minor INTEGER NOT NULL,
    currency TEXT NOT NULL,
    commissioned_on TEXT NOT NULL,
    useful_life_months INTEGER NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, asset_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_outbox (
    outbox_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    event_json TEXT NOT NULL,
    status TEXT NOT NULL,
    attempt_count INTEGER NOT NULL,
    fencing_token INTEGER NOT NULL,
    lease_owner TEXT,
    lease_until_ms INTEGER NOT NULL,
    next_attempt_at_ms INTEGER NOT NULL,
    last_error TEXT
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_outbox_status ON sdk_outbox(status, next_attempt_at_ms, lease_until_ms);

CREATE TABLE IF NOT EXISTS sdk_event_inbox (
    org_id TEXT NOT NULL,
    subscriber_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    processed INTEGER NOT NULL,
    claimed_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, subscriber_id, event_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_closed_periods (
    org_id TEXT NOT NULL,
    period_key TEXT NOT NULL,
    status TEXT NOT NULL,
    hard_seal INTEGER NOT NULL,
    closed_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, period_key)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_scheduled_jobs (
    job_key TEXT PRIMARY KEY,
    module_id TEXT NOT NULL,
    interval_secs INTEGER NOT NULL,
    misfire_policy TEXT NOT NULL,
    lease_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_job_leases (
    job_key TEXT NOT NULL,
    org_id TEXT NOT NULL,
    run_key TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    fencing_token INTEGER NOT NULL,
    lease_until_ms INTEGER NOT NULL,
    completed INTEGER NOT NULL,
    PRIMARY KEY (job_key, org_id, run_key)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_job_runs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    job_key TEXT NOT NULL,
    org_id TEXT NOT NULL,
    run_key TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    started_at_ms INTEGER NOT NULL,
    finished_at_ms INTEGER NOT NULL,
    status TEXT NOT NULL,
    diagnostic TEXT
) STRICT;
"#;
