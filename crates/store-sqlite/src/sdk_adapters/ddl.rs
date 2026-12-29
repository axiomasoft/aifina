//! Idempotent SQLite 3.54 `STRICT` DDL for the persistent `SqliteSdkStore` runtime.
//!
//! Money values are stored as exact `INTEGER` minor units, quantities as `INTEGER` micro-units,
//! dates as ISO-8601 `TEXT`, and structured metadata/payloads as canonical JSON `TEXT`.

/// Idempotent schema creating all SDK domain tables in SQLite 3.54 `STRICT` mode.
pub const SDK_RUNTIME_STRICT_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS sdk_sequences (
    name TEXT PRIMARY KEY,
    next_val INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_orgs (
    tenant_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    name TEXT NOT NULL,
    base_currency TEXT NOT NULL,
    parent_org_id TEXT,
    active INTEGER NOT NULL,
    tax_code TEXT,
    legal_address TEXT,
    tax_regime_code TEXT,
    accounting_policy_json TEXT NOT NULL,
    bank_accounts_json TEXT NOT NULL,
    signers_json TEXT NOT NULL,
    version INTEGER NOT NULL,
    is_demo INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, org_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_directions (
    org_id TEXT NOT NULL,
    direction_id TEXT NOT NULL,
    title TEXT NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, direction_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_parties (
    org_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    kind_json TEXT NOT NULL,
    name TEXT NOT NULL,
    tax_code TEXT,
    default_currency TEXT NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, party_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_contracts (
    org_id TEXT NOT NULL,
    contract_id TEXT NOT NULL,
    party_id TEXT NOT NULL,
    number TEXT NOT NULL,
    title TEXT NOT NULL,
    currency TEXT NOT NULL,
    valid_from TEXT NOT NULL,
    credit_limit_minor INTEGER,
    credit_limit_currency TEXT,
    version INTEGER NOT NULL,
    PRIMARY KEY (org_id, contract_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_stock_items (
    org_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    sku TEXT NOT NULL,
    title TEXT NOT NULL,
    uom TEXT NOT NULL,
    is_stocked INTEGER NOT NULL,
    default_account_code TEXT NOT NULL,
    PRIMARY KEY (org_id, item_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_warehouses (
    org_id TEXT NOT NULL,
    warehouse_id TEXT NOT NULL,
    code TEXT NOT NULL,
    title TEXT NOT NULL,
    active INTEGER NOT NULL,
    PRIMARY KEY (org_id, warehouse_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_accounts (
    org_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    code TEXT NOT NULL,
    title TEXT NOT NULL,
    kind_json TEXT NOT NULL,
    dimension_keys_json TEXT NOT NULL,
    postable INTEGER NOT NULL,
    PRIMARY KEY (org_id, account_id),
    UNIQUE (org_id, code)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_currency_rates (
    org_id TEXT NOT NULL,
    base_currency TEXT NOT NULL,
    quote_currency TEXT NOT NULL,
    effective_date TEXT NOT NULL,
    rate_num INTEGER NOT NULL,
    rate_den INTEGER NOT NULL,
    PRIMARY KEY (org_id, base_currency, quote_currency, effective_date)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_custom_catalog_entries (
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

CREATE TABLE IF NOT EXISTS sdk_documents (
    org_id TEXT NOT NULL,
    doc_id TEXT NOT NULL,
    doc_kind TEXT NOT NULL,
    number TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    status_json TEXT NOT NULL,
    party_id TEXT,
    currency TEXT NOT NULL,
    total_minor INTEGER NOT NULL,
    required_capability TEXT,
    header_json TEXT NOT NULL,
    lines_json TEXT NOT NULL,
    version INTEGER NOT NULL,
    PRIMARY KEY (org_id, doc_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_document_links (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    link_name TEXT NOT NULL,
    target_entity TEXT NOT NULL,
    target_id TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_doc_links_src
    ON sdk_document_links (org_id, source_id);

CREATE INDEX IF NOT EXISTS idx_sdk_doc_links_tgt
    ON sdk_document_links (org_id, target_id);

CREATE TABLE IF NOT EXISTS sdk_journal_entries (
    org_id TEXT NOT NULL,
    journal_entry_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    reversal_of TEXT,
    debit_totals_json TEXT NOT NULL,
    leg_count INTEGER NOT NULL,
    PRIMARY KEY (org_id, journal_entry_id),
    UNIQUE (org_id, idempotency_key)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_journal_legs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    journal_entry_id TEXT NOT NULL,
    line_id TEXT NOT NULL,
    account_code TEXT NOT NULL,
    side_json TEXT NOT NULL,
    currency TEXT NOT NULL,
    amount_minor INTEGER NOT NULL,
    memo TEXT NOT NULL,
    dimensions_json TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_jlegs_entry
    ON sdk_journal_legs (org_id, journal_entry_id);

CREATE INDEX IF NOT EXISTS idx_sdk_jlegs_acct
    ON sdk_journal_legs (org_id, account_code);

CREATE TABLE IF NOT EXISTS sdk_accum_guards (
    register_key TEXT PRIMARY KEY,
    guard_mode TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_accum_movements (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    economic_date TEXT NOT NULL,
    sign_json TEXT NOT NULL,
    dimensions_json TEXT NOT NULL,
    money_deltas_json TEXT NOT NULL,
    qty_deltas_json TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_accum_reg
    ON sdk_accum_movements (org_id, register_key, economic_date);

CREATE TABLE IF NOT EXISTS sdk_info_register (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    valid_from TEXT NOT NULL,
    known_at_ms INTEGER NOT NULL,
    dimensions_json TEXT NOT NULL,
    values_json TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_info_reg
    ON sdk_info_register (org_id, register_key, valid_from);

CREATE TABLE IF NOT EXISTS sdk_calc_entries (
    org_id TEXT NOT NULL,
    register_key TEXT NOT NULL,
    record_id TEXT NOT NULL,
    source_document_id TEXT NOT NULL,
    record_json TEXT NOT NULL,
    action_start TEXT NOT NULL,
    action_end TEXT NOT NULL,
    PRIMARY KEY (org_id, register_key, record_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_tax_regimes (
    org_id TEXT NOT NULL,
    regime_code TEXT NOT NULL,
    effective_from TEXT NOT NULL,
    rate_num INTEGER NOT NULL,
    rate_den INTEGER NOT NULL,
    currency TEXT NOT NULL,
    PRIMARY KEY (org_id, effective_from)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_budget_limits (
    org_id TEXT NOT NULL,
    budget_code TEXT NOT NULL,
    period TEXT NOT NULL,
    currency TEXT NOT NULL,
    limit_minor INTEGER NOT NULL,
    consumed_minor INTEGER NOT NULL,
    PRIMARY KEY (org_id, budget_code, period)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_payment_requests (
    org_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    source_document_id TEXT,
    party_id TEXT NOT NULL,
    currency TEXT NOT NULL,
    amount_minor INTEGER NOT NULL,
    due_date TEXT NOT NULL,
    budget_code TEXT NOT NULL,
    status TEXT NOT NULL,
    purpose TEXT NOT NULL,
    PRIMARY KEY (org_id, request_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_assets (
    org_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    record_json TEXT NOT NULL,
    PRIMARY KEY (org_id, asset_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_settings (
    org_id TEXT NOT NULL,
    setting_key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    version INTEGER NOT NULL,
    write_ability TEXT,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, setting_key)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_document_derivations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    parent_doc_id TEXT NOT NULL,
    child_doc_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    target_ref TEXT
) STRICT;

CREATE INDEX IF NOT EXISTS idx_sdk_deriv_parent
    ON sdk_document_derivations (org_id, parent_doc_id);

CREATE INDEX IF NOT EXISTS idx_sdk_deriv_child
    ON sdk_document_derivations (org_id, child_doc_id);

CREATE TABLE IF NOT EXISTS sdk_outbox_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    envelope_json TEXT NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_hitl_approvals (
    org_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    summary TEXT NOT NULL,
    risk_tier TEXT NOT NULL,
    preview_json TEXT NOT NULL,
    status TEXT NOT NULL,
    PRIMARY KEY (org_id, request_id)
) STRICT;
"#;

/// Applies [`SDK_RUNTIME_STRICT_DDL`] idempotently on `conn`.
pub fn apply_sdk_runtime_ddl(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SDK_RUNTIME_STRICT_DDL)
}
