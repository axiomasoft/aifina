//! Single-source PG 19 & SQLite STRICT table definitions for settlement open items and N-ary WORM batches.

use crate::{
    ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy as Policy, RlsConfig, TableSpec,
};
use T::{
    BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
    UnixEpochMsI64 as Int,
};

const fn col(n: &'static str, t: T) -> C {
    C::not_null(n, t)
}

const fn opt(n: &'static str, t: T) -> C {
    C::nullable(n, t)
}

/// Returns `fin_settlement_account_role`, `fin_open_item`, `fin_settlement_batch`, and `fin_settlement_leg` in FK order.
#[must_use]
pub fn new_tables() -> Vec<TableSpec> {
    let worm = Policy::AppendOnlyWorm;
    let mutable = Policy::MutableTenant {
        allow_delete: false,
    };

    let account_role = TableSpec {
        schema: "public",
        name: "fin_settlement_account_role",
        columns: vec![
            col("org_id", Id),
            col("role_code", Text).with_check(
                "role_code IN ('STATUTORY_CASH', 'STATUTORY_AR', 'STATUTORY_AR_ADVANCE', 'STATUTORY_AP', 'STATUTORY_AP_ADVANCE', 'STATUTORY_VAT_PAYABLE', 'STATUTORY_AR_ADVANCE_VAT', 'STATUTORY_AP_ADVANCE_VAT', 'STATUTORY_REVENUE', 'STATUTORY_EXPENSE', 'MGMT_CASH', 'MGMT_AR', 'MGMT_ADV_IN', 'MGMT_AP', 'MGMT_ADV_OUT', 'MGMT_VAT_PAY', 'MGMT_VAT_REC', 'MGMT_REVENUE', 'MGMT_EXPENSE')",
            ),
            col("book_scope", Text).with_check("book_scope IN ('RSBU', 'MGMT')"),
            col("account_code", Text).with_check("length(trim(account_code)) > 0"),
            col("updated_at", Int),
        ],
        primary_key: vec!["org_id", "role_code"],
        mutability: mutable,
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let open_item = TableSpec {
        schema: "public",
        name: "fin_open_item",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("book_code", Text)
                .with_default("'RSBU'", "'RSBU'")
                .with_check("book_code IN ('RSBU', 'MGMT')"),
            col("item_kind", Text).with_check(
                "item_kind IN ('AR_INVOICE', 'AR_ADVANCE', 'AP_BILL', 'AP_ADVANCE', 'AR_CREDIT_MEMO', 'AP_DEBIT_MEMO', 'AR_OVERPAYMENT', 'AP_OVERPAYMENT')",
            ),
            col("party_id", Id),
            col("contract_id", Id),
            opt("agency_principal_party_id", Id),
            col("source_document_id", Id),
            col("source_entry_id", Id),
            opt("vat_entry_id", Id),
            col("economic_date", Date),
            col("currency", Text).with_check("length(currency) = 3"),
            col("fx_settlement_mode", Text)
                .with_default("'NONE'", "'NONE'")
                .with_check(
                    "fx_settlement_mode IN ('NONE', 'MONETARY_SPOT', 'ADVANCE_HISTORICAL_LOCKED', 'UE_CONTRACT_RATE')",
                ),
            col("orig_amount_minor", Minor).with_check("orig_amount_minor > 0"),
            col("open_amount_minor", Minor)
                .with_check("open_amount_minor >= 0 AND open_amount_minor <= orig_amount_minor"),
            col("orig_bu_base_minor", Minor).with_check("orig_bu_base_minor >= 0"),
            col("open_bu_base_minor", Minor)
                .with_check("open_bu_base_minor >= 0 AND open_bu_base_minor <= 999999999999999"),
            col("orig_nu_base_minor", Minor).with_check("orig_nu_base_minor >= 0"),
            col("open_nu_base_minor", Minor)
                .with_check("open_nu_base_minor >= 0 AND open_nu_base_minor <= 999999999999999"),
            opt("vat_rate_code", Text),
            opt("vat_rate_num", Int).with_check("vat_rate_num IS NULL OR vat_rate_num >= 0"),
            opt("vat_rate_den", Int).with_check("vat_rate_den IS NULL OR vat_rate_den > 0"),
            opt("vat_rounding_mode", Text).with_check(
                "vat_rounding_mode IS NULL OR vat_rounding_mode IN ('HALF_UP', 'HALF_EVEN', 'FLOOR', 'CEIL', 'WHOLE_UNIT_HALF_UP')",
            ),
            opt("vat_subaccount_code", Text),
            col("orig_vat_minor", Minor)
                .with_default("0", "0")
                .with_check("orig_vat_minor >= 0"),
            col("open_vat_minor", Minor)
                .with_default("0", "0")
                .with_check("open_vat_minor >= 0 AND open_vat_minor <= orig_vat_minor"),
            opt("advance_vat_invoice_id", Id),
            col("status", Text)
                .with_default("'OPEN'", "'OPEN'")
                .with_check("status IN ('OPEN', 'CLEARED', 'WRITTEN_OFF')"),
            col("created_at", Int),
            col("updated_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: mutable,
        rls: RlsConfig::tenant(),
        indexes: vec![
            IndexSpec {
                name: "fin_open_item_org_book_id_uq",
                columns: vec!["org_id", "book_code", "id"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "fin_open_item_active_fifo_idx",
                columns: vec![
                    "org_id",
                    "book_code",
                    "party_id",
                    "contract_id",
                    "item_kind",
                    "economic_date",
                    "id",
                ],
                unique: false,
                where_clause: Some("status = 'OPEN'"),
            },
            // Keyset order of `fin.open_items`: one counterparty, or the whole organization.
            IndexSpec {
                name: "fin_open_item_party_date_idx",
                columns: vec!["org_id", "party_id", "economic_date", "id"],
                unique: false,
                where_clause: None,
            },
            IndexSpec {
                name: "fin_open_item_org_date_idx",
                columns: vec!["org_id", "economic_date", "id"],
                unique: false,
                where_clause: None,
            },
        ],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let batch = TableSpec {
        schema: "public",
        name: "fin_settlement_batch",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("book_code", Text).with_check("book_code IN ('RSBU', 'MGMT')"),
            col("batch_kind", Text)
                .with_default("'CLEARING'", "'CLEARING'")
                .with_check(
                    "batch_kind IN ('CLEARING', 'TRIPARTITE_NETTING', 'UKD_ADJUSTMENT', 'UNALLOCATION', 'WRITE_OFF')",
                ),
            col("allocation_mode", Text).with_check(
                "allocation_mode IN ('direct_on_pay', 'clearing_entry', 'retro_reclass', 'tripartite_410gk', 'unallocation_storno')",
            ),
            col("expected_legs", Int).with_check("expected_legs BETWEEN 1 AND 1000"),
            opt("reversal_of_batch_id", Id),
            col("clearing_entry_id", Id),
            opt("vat_deduction_entry_id", Id),
            opt("fx_realized_entry_id", Id),
            opt("write_off_reason", Text),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: worm,
        rls: RlsConfig::tenant(),
        indexes: vec![
            IndexSpec {
                name: "fin_settlement_batch_reversal_uq",
                columns: vec!["org_id", "reversal_of_batch_id"],
                unique: true,
                where_clause: Some("reversal_of_batch_id IS NOT NULL"),
            },
            // Keyset order of `fin.settlement_batches` and `fin.settlement_allocations`.
            IndexSpec {
                name: "fin_settlement_batch_org_created_idx",
                columns: vec!["org_id", "created_at", "id"],
                unique: false,
                where_clause: None,
            },
        ],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let leg = TableSpec {
        schema: "public",
        name: "fin_settlement_leg",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("batch_id", Id),
            col("leg_no", Int).with_check("leg_no BETWEEN 1 AND 1000"),
            col("open_item_id", Id),
            col("leg_role", Text)
                .with_check("leg_role IN ('DEBIT_OBLIGATION', 'CREDIT_SETTLEMENT')"),
            col("delta_amount_minor", Minor).with_check("delta_amount_minor <> 0"),
            col("delta_bu_base_minor", Minor),
            col("delta_nu_base_minor", Minor),
            col("delta_vat_minor", Minor).with_default("0", "0"),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: worm,
        rls: RlsConfig::tenant(),
        indexes: vec![
            IndexSpec {
                name: "fin_settlement_leg_batch_leg_no_uq",
                columns: vec!["org_id", "batch_id", "leg_no"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "fin_settlement_leg_batch_item_uq",
                columns: vec!["org_id", "batch_id", "open_item_id"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "fin_settlement_leg_item_idx",
                columns: vec!["org_id", "open_item_id", "batch_id"],
                unique: false,
                where_clause: None,
            },
        ],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    vec![account_role, open_item, batch, leg]
}

/// Inserts settlement tables in strict FK topological order (`fin_settlement_account_role` and
/// `fin_open_item` before `fin_journal_line`, `fin_settlement_batch` and `fin_settlement_leg` after).
pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    let mut all = new_tables();
    let leg = all.pop();
    let batch = all.pop();
    let open_item = all.pop();
    let account_role = all.pop();

    // `fin.settlement_balances` of one counterparty/contract: only a few percent of journal lines
    // carry a party, so the partial index stays small and spares the read a scan of every line.
    if let Some(line) = specs.iter_mut().find(|t| t.name == "fin_journal_line") {
        line.indexes.push(IndexSpec {
            name: "fin_journal_line_party_contract_idx",
            columns: vec!["org_id", "party_id", "contract_id", "entry_id"],
            unique: false,
            where_clause: Some("party_id IS NOT NULL"),
        });
    }

    if let Some(ar) = account_role {
        let pos = specs
            .iter()
            .position(|t| t.name == "fin_journal_line")
            .unwrap_or(specs.len());
        specs.insert(pos, ar);
    }
    if let Some(oi) = open_item {
        let pos = specs
            .iter()
            .position(|t| t.name == "fin_journal_line")
            .unwrap_or(specs.len());
        specs.insert(pos, oi);
    }
    if let (Some(b), Some(l)) = (batch, leg) {
        let after_line = specs
            .iter()
            .position(|t| t.name == "fin_journal_line")
            .map_or(specs.len(), |i| i + 1);
        specs.splice(after_line..after_line, [b, l]);
    }
}

/// Composite tenant-scoped foreign keys shared across PG 19 and SQLite STRICT (`ON DELETE RESTRICT`).
pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "fin_settlement_account_role" => {
            ",\n    FOREIGN KEY (org_id, book_scope, account_code) REFERENCES fin_account (org_id, book_scope, code) ON DELETE RESTRICT"
        }
        "fin_open_item" => concat!(
            ",\n    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, agency_principal_party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, vat_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT"
        ),
        "fin_journal_line" => {
            ",\n    FOREIGN KEY (org_id, book_code, open_item_id) REFERENCES fin_open_item (org_id, book_code, id) ON DELETE RESTRICT"
        }
        "fin_settlement_batch" => concat!(
            ",\n    FOREIGN KEY (org_id, reversal_of_batch_id) REFERENCES fin_settlement_batch (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, clearing_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, vat_deduction_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, fx_realized_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT"
        ),
        "fin_settlement_leg" => concat!(
            ",\n    FOREIGN KEY (org_id, batch_id) REFERENCES fin_settlement_batch (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, open_item_id) REFERENCES fin_open_item (org_id, id) ON DELETE RESTRICT"
        ),
        _ => "",
    }
}

/// SQLite-specific deferred batch-seal FK (PG adds the same FK after `fin_settlement_leg` via `02_batches.sql`).
pub(crate) fn sqlite_extra_foreign_keys(table: &str) -> &'static str {
    match table {
        "fin_settlement_batch" => {
            ",\n    FOREIGN KEY (org_id, id, expected_legs) REFERENCES fin_settlement_leg (org_id, batch_id, leg_no) DEFERRABLE INITIALLY DEFERRED"
        }
        _ => "",
    }
}

/// Table-level CHECK invariants identical across PG 19 and SQLite STRICT (0 country tokens).
pub(crate) fn table_checks(table: &str) -> &'static str {
    match table {
        "fin_open_item" => concat!(
            ",\n    CHECK ((item_kind IN ('AR_ADVANCE', 'AP_ADVANCE') AND (orig_vat_minor = 0 OR (vat_subaccount_code IS NOT NULL AND length(trim(vat_subaccount_code)) > 0))) OR (item_kind NOT IN ('AR_ADVANCE', 'AP_ADVANCE') AND vat_subaccount_code IS NULL AND orig_vat_minor = 0 AND open_vat_minor = 0))",
            ",\n    CHECK ((open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0 AND status <> 'OPEN') OR (open_amount_minor > 0 AND status = 'OPEN'))",
            ",\n    CHECK (((fx_settlement_mode = 'NONE' OR item_kind IN ('AR_ADVANCE', 'AP_ADVANCE')) AND open_bu_base_minor <= orig_bu_base_minor AND open_nu_base_minor <= orig_nu_base_minor) OR (fx_settlement_mode <> 'NONE' AND item_kind NOT IN ('AR_ADVANCE', 'AP_ADVANCE')))"
        ),
        "fin_settlement_batch" => concat!(
            ",\n    CHECK ((batch_kind = 'UNALLOCATION') = (reversal_of_batch_id IS NOT NULL))",
            ",\n    CHECK ((batch_kind = 'UNALLOCATION') = (allocation_mode = 'unallocation_storno'))",
            ",\n    CHECK (reversal_of_batch_id IS NULL OR reversal_of_batch_id <> id)",
            ",\n    CHECK ((batch_kind IN ('WRITE_OFF', 'UNALLOCATION') AND expected_legs >= 1) OR (batch_kind NOT IN ('WRITE_OFF', 'UNALLOCATION') AND expected_legs >= 2))",
            ",\n    CHECK ((batch_kind = 'WRITE_OFF') = (write_off_reason IS NOT NULL AND length(trim(write_off_reason)) > 0))"
        ),
        "fin_settlement_leg" => {
            ",\n    CHECK ((delta_amount_minor > 0 AND delta_bu_base_minor >= 0 AND delta_nu_base_minor >= 0 AND delta_vat_minor >= 0) OR (delta_amount_minor < 0 AND delta_bu_base_minor <= 0 AND delta_nu_base_minor <= 0 AND delta_vat_minor <= 0))"
        }
        _ => "",
    }
}

/// Ordered PostgreSQL 19 settlement guard SQL (`01_open_items -> 02_batches -> 03_leg_deltas -> 04_batch_seals`).
pub const PG_GUARDS: &str = concat!(
    include_str!("../sql/pg/settlement/01_open_items.sql"),
    "\n",
    include_str!("../sql/pg/settlement/02_batches.sql"),
    "\n",
    include_str!("../sql/pg/settlement/03_leg_deltas.sql"),
    "\n",
    include_str!("../sql/pg/settlement/04_batch_seals.sql"),
    "\n",
);

/// Ordered SQLite STRICT settlement guard SQL (`01_open_items -> 02_batches -> 03_leg_deltas -> 04_batch_seals`).
pub const SQLITE_GUARDS: &str = concat!(
    include_str!("../sql/sqlite/settlement/01_open_items.sql"),
    "\n",
    include_str!("../sql/sqlite/settlement/02_batches.sql"),
    "\n",
    include_str!("../sql/sqlite/settlement/03_leg_deltas.sql"),
    "\n",
    include_str!("../sql/sqlite/settlement/04_batch_seals.sql"),
    include_str!("../sql/sqlite/universal_journal/queries/settlement_guard.sql"),
    "\n",
);

/// Tables materialized by the settlement Data Plane upgrade.
#[must_use]
pub fn is_settlement_table(name: &str) -> bool {
    matches!(
        name,
        "fin_settlement_account_role"
            | "fin_open_item"
            | "fin_settlement_batch"
            | "fin_settlement_leg"
    )
}
