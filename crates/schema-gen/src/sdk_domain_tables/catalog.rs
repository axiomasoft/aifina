//! Physical SDK fields shared by the released DDL and online migration codecs.
//! Groups preserve the line breaks of the published 0018 installer.

/// SQL storage classes used by the SDK. JSON payloads are opaque TEXT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// UTF-8 text.
    Text,
    /// PostgreSQL integer.
    Integer,
    /// Signed 64-bit integer.
    BigInt,
    /// Generated 64-bit row number.
    Serial,
    /// PostgreSQL boolean, SQLite integer.
    Bool,
}

/// Physical columns and ordered keys in the SDK installer.
#[derive(Debug)]
pub struct SdkTable {
    /// Trusted identifier from the schema manifest.
    pub name: &'static str,
    /// Ordered primary key of the published table.
    pub primary_key: &'static [&'static str],
    unique: &'static [&'static str],
    groups: &'static [&'static [(&'static str, Storage, bool)]],
}

impl SdkTable {
    /// Physical columns in declaration order, with their nullability.
    pub fn columns(&self) -> impl Iterator<Item = (&'static str, Storage, bool)> {
        self.groups.iter().flat_map(|group| group.iter().copied())
    }

    /// The local sequence is meaningful only within one organization's history.
    pub fn has_sequence(&self) -> bool {
        self.columns().any(|(_, ty, _)| ty == Storage::Serial)
    }

    pub(super) fn declaration(&self) -> String {
        let mut lines = Vec::new();
        for group in self.groups {
            let mut columns = Vec::new();
            for &(name, kind, nullable) in *group {
                let sql_type = match kind {
                    Storage::Text => "TEXT",
                    Storage::Integer => "INTEGER",
                    Storage::BigInt => "BIGINT",
                    Storage::Serial => "BIGSERIAL",
                    Storage::Bool => "BOOLEAN",
                };
                let constraint = if self.primary_key == [name] {
                    " PRIMARY KEY"
                } else if nullable {
                    ""
                } else {
                    " NOT NULL"
                };
                columns.push(format!("{name} {sql_type}{constraint}"));
            }
            lines.push(columns.join(", "));
        }
        if !self.unique.is_empty() {
            lines.push(format!("UNIQUE ({})", self.unique.join(", ")));
        }
        if self.primary_key.len() > 1 {
            lines.push(format!("PRIMARY KEY ({})", self.primary_key.join(", ")));
        }
        lines.join(",\n    ")
    }
}

macro_rules! table {
    ($name:ident ($($pk:ident),+) $(unique ($($uq:ident),+))? { $([$($col:ident: $ty:ident $($opt:ident)?),+])+ }) => {
        SdkTable {
            name: stringify!($name),
            primary_key: &[$(stringify!($pk)),+],
            unique: &[$($(stringify!($uq)),+)?],
            groups: &[$(&[$((stringify!($col), Storage::$ty, table!(@nullable $($opt)?))),+]),+],
        }
    };
    (@nullable optional) => { true };
    (@nullable) => { false };
}

pub(super) const TABLES: &[SdkTable] = &[
    table!(sdk_orgs (org_id) {
        [org_id: Text, tenant_id: Text, legal_name: Text]
        [tax_id: Text optional, base_currency: Text, fiscal_year_start_month: Integer]
    }),
    table!(sdk_directions (org_id, id) {
        [org_id: Text, id: Text, name: Text, active: Bool]
    }),
    table!(sdk_parties (org_id, party_id) {
        [org_id: Text, party_id: Text, kind: Text]
        [display_name: Text, tax_id: Text optional, is_sensitive: Bool]
        [active: Bool]
    }),
    table!(sdk_contracts (org_id, contract_id) {
        [org_id: Text, contract_id: Text, party_id: Text]
        [number: Text, currency: Text, signed_on: Text]
        [active: Bool]
    }),
    table!(sdk_stock_items (org_id, item_id) {
        [org_id: Text, item_id: Text, sku: Text, name: Text]
        [unit: Text, default_price_minor: BigInt optional, default_price_currency: Text optional]
        [active: Bool]
    }),
    table!(sdk_warehouses (org_id, warehouse_id) {
        [org_id: Text, warehouse_id: Text, code: Text]
        [name: Text, active: Bool]
    }),
    table!(sdk_accounts (org_id, account_id) {
        [org_id: Text, account_id: Text, code: Text]
        [name: Text, kind: Text, currency: Text optional]
        [allow_manual_posting: Bool, active: Bool]
    }),
    table!(sdk_currency_rates (org_id, base_currency, quote_currency, effective_date) {
        [org_id: Text, base_currency: Text, quote_currency: Text]
        [effective_date: Text, rate_num: BigInt, rate_den: BigInt]
        [source: Text]
    }),
    table!(sdk_custom_catalogs (org_id, catalog_key, entry_id) {
        [org_id: Text, catalog_key: Text, entry_id: Text]
        [code: Text, title: Text, parent_id: Text optional, owner_id: Text optional]
        [is_folder: Bool, fields_json: Text, active: Bool]
    }),
    table!(sdk_documents (org_id, document_id) {
        [org_id: Text, document_id: Text, doc_kind: Text]
        [status: Text, economic_date: Text, party_id: Text optional]
        [currency: Text, total_minor: BigInt, required_capability: Text optional]
        [version: BigInt, header_json: Text, lines_json: Text]
    }),
    table!(sdk_document_links (seq) {
        [seq: Serial, org_id: Text, source_doc_id: Text]
        [target_module: Text, target_entity_id: Text, relation: Text]
    }),
    table!(sdk_document_derivations (seq) {
        [seq: Serial, org_id: Text, parent_doc_id: Text]
        [child_doc_id: Text, relation: Text, target_ref: Text optional]
    }),
    table!(sdk_journal_entries (org_id, journal_entry_id) unique (org_id, idempotency_key) {
        [org_id: Text, journal_entry_id: Text, idempotency_key: Text]
        [source_document_id: Text, economic_date: Text]
        [reverses_journal_id: Text optional]
    }),
    table!(sdk_journal_legs (seq) {
        [seq: Serial, org_id: Text, journal_entry_id: Text]
        [line_id: Text, account_code: Text, side: Text]
        [amount_minor: BigInt, currency: Text, economic_date: Text]
        [memo: Text, dimensions_json: Text]
    }),
    table!(sdk_accum_guard_modes (org_id, register_key) {
        [org_id: Text, register_key: Text, guard_mode: Text]
    }),
    table!(sdk_accum_movements (seq) {
        [seq: Serial, org_id: Text, register_key: Text]
        [source_document_id: Text, economic_date: Text, sign: Text]
        [dimensions_json: Text, money_deltas_json: Text]
        [qty_deltas_json: Text]
    }),
    table!(sdk_info_register (seq) {
        [seq: Serial, org_id: Text, register_key: Text]
        [valid_from: Text, dimensions_json: Text, values_json: Text]
    }),
    table!(sdk_calc_register (seq) {
        [seq: Serial, org_id: Text, record_id: Text]
        [register_key: Text, source_document_id: Text]
        [calc_kind: Text, action_period_start: Text]
        [action_period_end: Text, base_period_start: Text optional, base_period_end: Text optional]
        [is_reversal: Bool, dimensions_json: Text]
        [amount_minor: BigInt, currency: Text]
    }),
    table!(sdk_settings (org_id, setting_key) {
        [org_id: Text, setting_key: Text, value_json: Text]
        [version: BigInt, updated_at_ms: BigInt]
    }),
    table!(sdk_treasury_payments (org_id, payment_id) {
        [org_id: Text, payment_id: Text, party_id: Text]
        [amount_minor: BigInt, currency: Text, due_date: Text]
        [budget_line_key: Text, purpose: Text, status: Text]
    }),
    table!(sdk_treasury_budgets (org_id, budget_line_key, period_key) {
        [org_id: Text, budget_line_key: Text, period_key: Text]
        [limit_minor: BigInt, committed_minor: BigInt]
        [currency: Text]
    }),
    table!(sdk_assets (org_id, asset_id) {
        [org_id: Text, asset_id: Text, inventory_number: Text]
        [name: Text, initial_cost_minor: BigInt]
        [accumulated_depr_minor: BigInt, currency: Text]
        [commissioned_on: Text, useful_life_months: Integer]
        [active: Bool]
    }),
    table!(sdk_outbox (outbox_id) {
        [outbox_id: Text, org_id: Text, event_json: Text]
        [status: Text, attempt_count: Integer, fencing_token: BigInt]
        [lease_owner: Text optional, lease_until_ms: BigInt]
        [next_attempt_at_ms: BigInt, last_error: Text optional]
    }),
    table!(sdk_event_inbox (org_id, subscriber_id, event_id) {
        [org_id: Text, subscriber_id: Text, event_id: Text]
        [payload_sha256: Text, processed: Bool]
        [claimed_at_ms: BigInt]
    }),
    table!(sdk_closed_periods (org_id, period_key) {
        [org_id: Text, period_key: Text, status: Text]
        [hard_seal: Bool, closed_at_ms: BigInt]
    }),
    table!(sdk_scheduled_jobs (job_key) {
        [job_key: Text, module_id: Text, interval_secs: BigInt]
        [misfire_policy: Text, lease_ms: BigInt]
    }),
    table!(sdk_job_leases (job_key, org_id, run_key) {
        [job_key: Text, org_id: Text, run_key: Text]
        [worker_id: Text, fencing_token: BigInt]
        [lease_until_ms: BigInt, completed: Bool]
    }),
    table!(sdk_job_runs (seq) {
        [seq: Serial, job_key: Text, org_id: Text]
        [run_key: Text, worker_id: Text, started_at_ms: BigInt]
        [finished_at_ms: BigInt, status: Text, diagnostic: Text optional]
    }),
    table!(sdk_metadata_revisions (revision_id) {
        [revision_id: Serial, digest_sha256: Text]
        [bundle_json: Text, status: Text, error_detail: Text optional]
        [applied_at_ms: BigInt]
    }),
    table!(sdk_studio_search_index (org_id, object_key, record_id) {
        [org_id: Text, object_key: Text, record_id: Text]
        [code: Text, title: Text, search_text: Text]
        [updated_at_ms: BigInt]
    }),
    table!(sdk_object_versions (org_id, object_key, record_id) {
        [org_id: Text, object_key: Text, record_id: Text]
        [version: BigInt]
    }),
];
