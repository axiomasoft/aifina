//! Single-source PG 19 & SQLite STRICT table definitions for contractual FX rules and WORM FX audit.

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

/// Returns `fin_contract_fx_rule` and `fin_fx_revaluation` in FK topological order.
#[must_use]
pub fn new_tables() -> Vec<TableSpec> {
    let contract_rule = TableSpec {
        schema: "public",
        name: "fin_contract_fx_rule",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("contract_id", Id),
            col("fx_clause_mode", Text).with_check(
                "fx_clause_mode IN ('NONE', 'CBR_SPOT', 'CBR_PLUS_PCT', 'CORRIDOR', 'FIXED_RATE')",
            ),
            col("rate_date_shift_days", Int)
                .with_default("0", "0")
                .with_check("rate_date_shift_days BETWEEN -365 AND 365"),
            col("spread_bps", Int)
                .with_default("0", "0")
                .with_check("spread_bps > -10000"),
            opt("corridor_min_nano", Int)
                .with_check("corridor_min_nano IS NULL OR corridor_min_nano > 0"),
            opt("corridor_max_nano", Int)
                .with_check("corridor_max_nano IS NULL OR corridor_max_nano > 0"),
            opt("fixed_rate_nano", Int)
                .with_check("fixed_rate_nano IS NULL OR fixed_rate_nano > 0"),
            col("valid_from", Date),
            opt("valid_to", Date),
            col("recorded_at", Int),
            opt("superseded_by_id", Id),
            opt("superseded_at", Int)
                .with_check("superseded_at IS NULL OR superseded_at > recorded_at"),
            col("created_at_ms", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::TemporalSupersedeOnly {
            scope_key_col: "contract_id",
            valid_from_col: "valid_from",
            valid_to_col: "valid_to",
        },
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "fin_contract_fx_rule_active_idx",
            columns: vec!["org_id", "contract_id", "valid_from"],
            unique: false,
            where_clause: Some("superseded_by_id IS NULL"),
        }],
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };
    let reval = TableSpec {
        schema: "public",
        name: "fin_fx_revaluation",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("book_code", Text).with_check("book_code IN ('RSBU', 'MGMT')"),
            col("reval_trigger", Text).with_check(
                "reval_trigger IN ('TX_SETTLEMENT', 'ACCOUNT_OPERATION', 'MONTH_END_STAGE2')",
            ),
            col("eval_date", Date),
            opt("close_run_id", Id),
            col("source_id", Text).with_check("length(trim(source_id)) > 0"),
            opt("reversal_of_id", Id),
            col("account_version_id", Id),
            opt("open_item_id", Id),
            opt("contract_fx_rule_id", Id),
            col("rate_ref", Text).with_check("length(trim(rate_ref)) > 0"),
            col("rate_date", Date),
            col("currency", Text).with_check("length(currency) = 3"),
            col("functional_currency", Text).with_check("length(functional_currency) = 3"),
            col("foreign_amount_minor", Minor).with_check("foreign_amount_minor >= 0"),
            col("prev_rate_nano", Int).with_check("prev_rate_nano >= 0"),
            col("new_rate_nano", Int).with_check("new_rate_nano > 0"),
            col("unit_scale", Int).with_check("unit_scale IN (1, 10, 100, 1000)"),
            col("prev_bu_base_minor", Minor).with_check("prev_bu_base_minor >= 0"),
            col("new_bu_base_minor", Minor).with_check("new_bu_base_minor >= 0"),
            col("delta_bu_minor", Minor),
            col("prev_nu_base_minor", Minor).with_check("prev_nu_base_minor >= 0"),
            col("new_nu_base_minor", Minor).with_check("new_nu_base_minor >= 0"),
            col("delta_nu_base_minor", Minor),
            col("settled_nu_hist_minor", Minor).with_check("settled_nu_hist_minor >= 0"),
            col("delta_nu_realized_minor", Minor),
            opt("bu_entry_id", Id),
            opt("nu_entry_id", Id),
            col("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
            col("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash) = 64"),
            col("created_at_ms", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::AppendOnlyWorm,
        rls: RlsConfig::tenant(),
        indexes: vec![
            IndexSpec {
                name: "fin_fx_reval_open_item_source_uq",
                columns: vec!["org_id", "book_code", "open_item_id", "source_id"],
                unique: true,
                where_clause: Some("open_item_id IS NOT NULL AND reversal_of_id IS NULL"),
            },
            IndexSpec {
                name: "fin_fx_reval_spot_source_uq",
                columns: vec![
                    "org_id",
                    "book_code",
                    "account_version_id",
                    "currency",
                    "source_id",
                ],
                unique: true,
                where_clause: Some("open_item_id IS NULL AND reversal_of_id IS NULL"),
            },
            IndexSpec {
                name: "fin_fx_reval_reversal_uq",
                columns: vec!["org_id", "reversal_of_id"],
                unique: true,
                where_clause: Some("reversal_of_id IS NOT NULL"),
            },
            IndexSpec {
                name: "fin_fx_reval_lookup_idx",
                columns: vec!["org_id", "book_code", "eval_date", "reval_trigger"],
                unique: false,
                where_clause: None,
            },
        ],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };
    vec![contract_rule, reval]
}

pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    let mut all = new_tables();
    let (reval, rule) = (all.pop(), all.pop());
    if let Some(r) = rule {
        let pos = specs
            .iter()
            .position(|t| t.name == "cat_contract")
            .map_or(specs.len(), |i| i + 1);
        specs.insert(pos, r);
    }
    if let Some(f) = reval {
        let pos = specs
            .iter()
            .position(|t| t.name == "fin_settlement_leg")
            .map_or(specs.len(), |i| i + 1);
        specs.insert(pos, f);
    }
}

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "fin_contract_fx_rule" => {
            ",\n    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT"
        }
        "fin_fx_revaluation" => concat!(
            ",\n    FOREIGN KEY (org_id, account_version_id) REFERENCES fin_account_version (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, book_code, open_item_id) REFERENCES fin_open_item (org_id, book_code, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, contract_fx_rule_id) REFERENCES fin_contract_fx_rule (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, bu_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, nu_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, reversal_of_id) REFERENCES fin_fx_revaluation (org_id, id) ON DELETE RESTRICT"
        ),
        _ => "",
    }
}

pub(crate) fn table_checks(table: &str) -> &'static str {
    match table {
        "fin_contract_fx_rule" => concat!(
            ",\n    CHECK ((fx_clause_mode <> 'FIXED_RATE' AND fixed_rate_nano IS NULL) OR (fx_clause_mode = 'FIXED_RATE' AND fixed_rate_nano IS NOT NULL AND fixed_rate_nano > 0))",
            ",\n    CHECK ((fx_clause_mode <> 'CORRIDOR' AND corridor_min_nano IS NULL AND corridor_max_nano IS NULL) OR (fx_clause_mode = 'CORRIDOR' AND corridor_min_nano IS NOT NULL AND corridor_max_nano IS NOT NULL AND corridor_max_nano >= corridor_min_nano))"
        ),
        "fin_fx_revaluation" => concat!(
            ",\n    CHECK (new_bu_base_minor - prev_bu_base_minor = delta_bu_minor)",
            ",\n    CHECK (new_nu_base_minor - prev_nu_base_minor = delta_nu_base_minor)",
            ",\n    CHECK (delta_bu_minor = 0 OR bu_entry_id IS NOT NULL)",
            ",\n    CHECK (delta_nu_realized_minor = 0 OR nu_entry_id IS NOT NULL)",
            ",\n    CHECK (reversal_of_id IS NULL OR reversal_of_id <> id)"
        ),
        _ => "",
    }
}

/// Ordered PostgreSQL 19 FX revaluation upgrade + guard SQL.
pub const PG_GUARDS: &str = concat!(
    include_str!("../sql/pg/fx_revaluation/upgrade_open_item.sql"),
    "\n",
    include_str!("../sql/pg/fx_revaluation/valuation_guards.sql"),
    "\n",
);

/// Ordered SQLite STRICT FX revaluation guard SQL.
pub const SQLITE_GUARDS: &str = concat!(
    include_str!("../sql/sqlite/fx_revaluation/upgrade_open_item.sql"),
    "\n",
    include_str!("../sql/sqlite/fx_revaluation/valuation_guards.sql"),
    "\n",
);

/// Tables materialized by the FX revaluation Data Plane upgrade.
#[must_use]
pub fn is_fx_revaluation_table(name: &str) -> bool {
    matches!(name, "fin_contract_fx_rule" | "fin_fx_revaluation")
}
