//! Single-source PG 19 & SQLite STRICT table definitions for `MonthCloseDAG`, Stage 6V VAT 170,
//! and 3-channel balance-sheet PBU 18/02 (`DDL 02 §2.3`).

use crate::{
    ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy as Policy, RlsConfig, TableSpec,
};
use T::{
    BoolFlag as Bool, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
    SignedJcsText as Jcs, UnixEpochMsI64 as Int,
};

const fn col(n: &'static str, t: T) -> C {
    C::not_null(n, t)
}
const fn opt(n: &'static str, t: T) -> C {
    C::nullable(n, t)
}

/// Returns the 4 month-close / VAT 170 / PBU 18 tables in FK topological order.
#[must_use]
pub fn new_tables() -> Vec<TableSpec> {
    let run = TableSpec {
        schema: "public",
        name: "fin_month_close_run",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("book_code", Text).with_check("book_code IN ('RSBU', 'MGMT', 'MGMT_ELIM')"),
            col("posting_period", Text).with_check("length(posting_period) = 7"),
            col("is_year_reformation", Bool).with_default("FALSE", "0"),
            col("license_admission_epoch", Int).with_default("1", "1"),
            col("input_fingerprint", Text).with_check("length(input_fingerprint) = 64"),
            opt("superseded_run_id", Id),
            col("precheck_36_report_jcs", Jcs).with_default("'{}'", "'{}'"),
            col("completed_stages_jcs", Jcs).with_default("'[]'", "'[]'"),
            col("pbu18_rounded_terms_count", Int)
                .with_default("0", "0")
                .with_check("pbu18_rounded_terms_count >= 0"),
            col("pbu18_identity_residual_minor", Minor).with_default("0", "0"),
            col("status", Text).with_check(
                "status IN ('RUNNING', 'SUCCEEDED', 'SUPERSEDED', 'FAILED_ROLLED_BACK')",
            ),
            col("started_at", Int),
            opt("completed_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "fin_month_close_active_succeeded_uq",
            columns: vec!["org_id", "book_code", "posting_period"],
            unique: true,
            where_clause: Some("status = 'SUCCEEDED'"),
        }],
    };

    let vat_170 = TableSpec {
        schema: "public",
        name: "tax_vat_170_proportion_snap",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("close_run_id", Id),
            col("vat_period", Text).with_check("length(vat_period) = 7"),
            col("taxable_revenue_minor", Minor).with_check("taxable_revenue_minor >= 0"),
            col("exempt_revenue_149_minor", Minor).with_check("exempt_revenue_149_minor >= 0"),
            col("direct_exempt_cost_minor", Minor).with_check("direct_exempt_cost_minor >= 0"),
            col("allocated_ohr_exempt_minor", Minor).with_check("allocated_ohr_exempt_minor >= 0"),
            col("total_aggregate_cost_minor", Minor).with_check("total_aggregate_cost_minor >= 0"),
            col("exempt_cost_share_ppm", Int)
                .with_check("exempt_cost_share_ppm BETWEEN 0 AND 1000000"),
            col("barrier_5pct_passed", Bool),
            col("mixed_pool_vat_19_minor", Minor)
                .with_default("0", "0")
                .with_check("mixed_pool_vat_19_minor >= 0"),
            col("deductible_6802_minor", Minor)
                .with_default("0", "0")
                .with_check("deductible_6802_minor >= 0"),
            col("capitalized_cost_minor", Minor)
                .with_default("0", "0")
                .with_check("capitalized_cost_minor >= 0"),
            opt("posted_entry_id", Id),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::AppendOnlyWorm,
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "tax_vat_170_run_period_uq",
            columns: vec!["org_id", "close_run_id", "vat_period"],
            unique: true,
            where_clause: None,
        }],
    };

    let item_snap = TableSpec {
        schema: "public",
        name: "tax_deferred_item_snap",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("close_run_id", Id),
            col("pbu18_category", Text),
            col("pbu18_origin", Text).with_check("pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')"),
            col("profit_tax_rate_num", Int).with_check("profit_tax_rate_num >= 0"),
            col("profit_tax_rate_den", Int).with_check("profit_tax_rate_den > 0"),
            col("object_kind", Text).with_check(
                "object_kind IN ('FA_ASSET','LEASE_ROU','LEASE_LIABILITY','OPEN_ITEM_FX','DOUBTFUL_DEBT','WIP_CONTRACT_PBU2','LOSS_LOT_283','PROVISION_96','INVENTORY_LOT','CESSION_LOSS_LOT')",
            ),
            col("balance_nature", Text)
                .with_check("balance_nature IN ('ASSET', 'LIABILITY', 'CONTRA_ASSET')"),
            col("object_ulid", Id),
            col("carrying_bu_minor", Minor),
            col("carrying_nu_minor", Minor),
            col("opening_td_minor", Minor).with_default("0", "0"),
            col("originated_td_minor", Minor).with_default("0", "0"),
            col("settled_td_minor", Minor).with_default("0", "0"),
            col("closing_td_minor", Minor),
            col("deferred_tax_minor", Minor),
            opt("source_document_id", Id),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::AppendOnlyWorm,
        rls: RlsConfig::tenant(),
        indexes: vec![
            IndexSpec {
                name: "tax_deferred_item_unique_uq",
                columns: vec![
                    "org_id",
                    "close_run_id",
                    "pbu18_category",
                    "pbu18_origin",
                    "profit_tax_rate_num",
                    "profit_tax_rate_den",
                    "object_kind",
                    "object_ulid",
                ],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "tax_deferred_item_object_idx",
                columns: vec!["org_id", "object_kind", "object_ulid", "close_run_id"],
                unique: false,
                where_clause: None,
            },
        ],
    };

    let balance_snap = TableSpec {
        schema: "public",
        name: "tax_deferred_balance_snap",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("close_run_id", Id),
            col("posting_period", Text),
            col("pbu18_category", Text),
            col("pbu18_origin", Text)
                .with_check("pbu18_origin IN ('pnl_99', 'oci_83', 'equity_84')"),
            col("carrying_bu_minor", Minor),
            col("carrying_nu_minor", Minor),
            col("taxable_td_sum_minor", Minor)
                .with_default("0", "0")
                .with_check("taxable_td_sum_minor >= 0"),
            col("deductible_td_sum_minor", Minor)
                .with_default("0", "0")
                .with_check("deductible_td_sum_minor >= 0"),
            col("profit_tax_rate_num", Int).with_check("profit_tax_rate_num >= 0"),
            col("profit_tax_rate_den", Int).with_check("profit_tax_rate_den > 0"),
            col("target_ona_09_minor", Minor).with_check("target_ona_09_minor >= 0"),
            col("target_ono_77_minor", Minor).with_check("target_ono_77_minor >= 0"),
            col("delta_ona_09_minor", Minor),
            col("delta_ono_77_minor", Minor),
            col("rate_change_remeasure_minor", Minor).with_default("0", "0"),
            opt("posted_entry_id", Id),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::AppendOnlyWorm,
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "tax_deferred_balance_unique_uq",
            columns: vec![
                "org_id",
                "close_run_id",
                "pbu18_category",
                "pbu18_origin",
                "profit_tax_rate_num",
                "profit_tax_rate_den",
            ],
            unique: true,
            where_clause: None,
        }],
    };

    vec![run, vat_170, item_snap, balance_snap]
}

pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    specs.extend(new_tables());
}

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "fin_month_close_run" => {
            ",\n    FOREIGN KEY (org_id, superseded_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT"
        }
        "tax_vat_170_proportion_snap" | "tax_deferred_balance_snap" => concat!(
            ",\n    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT"
        ),
        "tax_deferred_item_snap" => {
            ",\n    FOREIGN KEY (org_id, close_run_id) REFERENCES fin_month_close_run (org_id, id) ON DELETE RESTRICT"
        }
        _ => "",
    }
}

pub(crate) fn pg_table_checks(table: &str) -> &'static str {
    match table {
        "fin_month_close_run" => {
            ",\n    CHECK (ABS(pbu18_identity_residual_minor) <= ((pbu18_rounded_terms_count + 1) / 2))"
        }
        "tax_vat_170_proportion_snap" => concat!(
            ",\n    CHECK (NOT barrier_5pct_passed OR (total_aggregate_cost_minor > 0 AND (direct_exempt_cost_minor::numeric + allocated_ohr_exempt_minor) * 100 <= total_aggregate_cost_minor::numeric * 5))",
            ",\n    CHECK (total_aggregate_cost_minor > 0 OR NOT barrier_5pct_passed)",
            ",\n    CHECK (NOT barrier_5pct_passed OR capitalized_cost_minor = 0)",
            ",\n    CHECK (deductible_6802_minor + capitalized_cost_minor = mixed_pool_vat_19_minor)"
        ),
        "tax_deferred_item_snap" => concat!(
            ",\n    CHECK (opening_td_minor + originated_td_minor - settled_td_minor = closing_td_minor)",
            ",\n    CHECK (closing_td_minor = CASE WHEN balance_nature = 'ASSET' THEN carrying_bu_minor - carrying_nu_minor ELSE carrying_nu_minor - carrying_bu_minor END)"
        ),
        _ => "",
    }
}

pub(crate) fn sqlite_table_checks(table: &str) -> &'static str {
    match table {
        "fin_month_close_run" => {
            ",\n    CHECK (ABS(pbu18_identity_residual_minor) <= ((pbu18_rounded_terms_count + 1) / 2))"
        }
        "tax_vat_170_proportion_snap" => concat!(
            ",\n    CHECK (barrier_5pct_passed = 0 OR (total_aggregate_cost_minor > 0 AND ((direct_exempt_cost_minor + allocated_ohr_exempt_minor) * 100) <= (total_aggregate_cost_minor * 5)))",
            ",\n    CHECK (total_aggregate_cost_minor > 0 OR barrier_5pct_passed = 0)",
            ",\n    CHECK (NOT barrier_5pct_passed OR capitalized_cost_minor = 0)",
            ",\n    CHECK (deductible_6802_minor + capitalized_cost_minor = mixed_pool_vat_19_minor)"
        ),
        "tax_deferred_item_snap" => concat!(
            ",\n    CHECK (opening_td_minor + originated_td_minor - settled_td_minor = closing_td_minor)",
            ",\n    CHECK (closing_td_minor = CASE WHEN balance_nature = 'ASSET' THEN carrying_bu_minor - carrying_nu_minor ELSE carrying_nu_minor - carrying_bu_minor END)"
        ),
        _ => "",
    }
}

/// Ordered PostgreSQL 19 month-close guard SQL.
pub const PG_GUARDS: &str = concat!(
    include_str!("../../aifina-store-pg/sql/month_close/run_guards.sql"),
    "\n",
);

/// Ordered SQLite STRICT month-close guard SQL.
pub const SQLITE_GUARDS: &str = concat!(
    include_str!("../../aifina-store-sqlite/sql/month_close/run_guards.sql"),
    "\n",
);

/// Returns true iff `name` is one of the 4 month-close / PBU 18 tables.
#[must_use]
pub fn is_month_close_table(name: &str) -> bool {
    matches!(
        name,
        "fin_month_close_run"
            | "tax_vat_170_proportion_snap"
            | "tax_deferred_item_snap"
            | "tax_deferred_balance_snap"
    )
}
