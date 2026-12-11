//! Shared column and table definitions for the universal journal.
use crate::{
    ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy as Policy, RlsConfig, TableSpec,
};
use T::{
    BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
    PrefixedUlid as Id, UnixEpochMsI64 as Int,
};
const fn col(n: &'static str, t: T) -> C {
    C::not_null(n, t)
}
const fn opt(n: &'static str, t: T) -> C {
    C::nullable(n, t)
}
const SIGNED_MEASURES: &str = "nu_amount_minor BETWEEN -999999999999999 AND 999999999999999 AND (amount_minor<>0 OR base_amount_minor<>0 OR nu_amount_minor<>0 OR qty_micro<>0) AND ((is_red_storno AND amount_minor<=0 AND base_amount_minor<=0 AND nu_amount_minor<=0 AND qty_micro<=0) OR (NOT is_red_storno AND amount_minor>=0 AND base_amount_minor>=0 AND nu_amount_minor>=0 AND qty_micro>=0))";
const BRIDGE_CODES: &str = "recon_bridge_code IN ('IDENTICAL','VAT_EXTRACTION_BRIDGE','TIMING_ACCRUAL_DIFF','VALUATION_POLICY_DIFF','SCOPE_MGMT_ONLY','TAX_NON_DEDUCTIBLE_PERM','CURRENT_PROFIT_TAX','TAX_TEMPORARY_DIFF','PRIOR_PERIOD_RESTATEMENT_84','INTERCOMPANY_ELIMINATION')";
const TAX_DIFFERENCES: &str = "tax_diff_code IN ('PERM_ART270_NONDED','PERM_ART264_CAP_EXCESS','PERM_ART54_PRIOR_YEAR_RATE','PERM_ART251_EXEMPT','PERM_ART251_INCOME_EXEMPT_NEG','STRUCT_VAT_EXTRACTION','TEMP_CARRYING_DIFF','TEMP_LOSS_283','RATE_CHANGE_REMEASURE')";
/// Relations extended by the upgrade.
pub const PREDECESSOR_TABLES: [&str; 5] = [
    "fin_period_lock",
    "fin_account_version",
    "fin_posting_group",
    "fin_journal_entry",
    "fin_journal_line",
];
/// Columns added to predecessor tables by the journal upgrade.
pub fn columns(name: &str) -> Vec<C> {
    match name {
        "fin_period_lock" => vec![opt("reopen_approval_id", Id)],
        "fin_account_version" => vec![col("is_pre_tax_profit", Bool).with_default("FALSE", "0")],
        "fin_posting_group" => vec![
            opt("legacy_payload", Text),
            opt("source_document_id", Id),
            opt("recon_bridge_code", Text).with_check(BRIDGE_CODES),
            col("is_sensitive_entry", Bool).with_default("FALSE", "0"),
            opt("direction_id", Id),
        ],
        "fin_journal_entry" => vec![
            opt("posting_group_id", Id),
            opt("recon_bridge_code", Text).with_check(BRIDGE_CODES),
            opt("economic_date", Date),
            opt("doc_signed_on", Date),
            opt("edo_received_on", Date),
            opt("tax_period_nu", Text),
            opt("vat_period", Text),
            opt("vat_sheet_kind", Text).with_check("vat_sheet_kind IN ('main','additional_sheet')"),
            opt("sequence", Int),
            opt("group_count", Int),
            opt("request_hash", Text),
            col("classification_version", Int).with_default("1", "1"),
            opt("exact_emissions", Text),
            opt("close_run_id", Id),
            opt("idempotency_key", Text),
            opt("storno_mode", Text).with_check("storno_mode IN ('red_negative','counter_entry')"),
            opt("storno_scope", Text).with_check("storno_scope IN ('full','partial')"),
            col("is_sensitive_entry", Bool).with_default("FALSE", "0"),
            opt("direction_id", Id),
        ],
        "fin_journal_line" => vec![
            opt("analytic_slice_blake3", Text),
            col("nu_amount_minor", Minor)
                .with_default("0", "0")
                .with_check(SIGNED_MEASURES),
            opt("recon_bridge_code", Text).with_check(BRIDGE_CODES),
            opt("pbu18_origin", Text).with_check("pbu18_origin IN ('pnl_99','oci_83','equity_84')"),
            opt("tax_diff_code", Text).with_check(TAX_DIFFERENCES),
            opt("tax_calculation_id", Id),
        ],
        _ => vec![],
    }
}
pub(crate) fn extend(tables: &mut Vec<TableSpec>) {
    for t in tables.iter_mut() {
        t.columns.extend(columns(t.name));
        // The book-scoped key is an index, not an inline UNIQUE: `CREATE TABLE IF NOT EXISTS`
        // skips deployed tables, and the holding elimination FK needs it there too.
        let indexes = match t.name {
            "fin_journal_line" => {
                vec![("fin_line_number_uq", vec!["org_id", "entry_id", "line_no"])]
            }
            "fin_journal_entry" => vec![
                (
                    "fin_entry_anchor_uq",
                    vec!["org_id", "id", "posting_group_id"],
                ),
                ("fin_entry_book_uq", vec!["org_id", "id", "book_code"]),
            ],
            _ => vec![],
        };
        for (name, columns) in indexes {
            t.indexes.push(IndexSpec {
                name,
                columns,
                unique: true,
                where_clause: None,
            });
        }

        if matches!(t.name, "fin_posting_group" | "fin_journal_entry") {
            t.rls.sensitive_column = Some("is_sensitive_entry");
            t.rls.direction_column = Some("direction_id");
        }
    }
    tables.extend(new_tables());
    tables.extend(crate::period_tables::new_tables());
}
/// New tenant-scoped relations, in FK order. Also used by both upgrade runners.
pub fn new_tables() -> Vec<TableSpec> {
    let worm = Policy::AppendOnlyWorm;
    let mutable = Policy::MutableTenant {
        allow_delete: false,
    };
    let table = |name, columns, primary_key, mutability, sensitive| {
        let mut rls = RlsConfig::tenant();
        if sensitive {
            rls.sensitive_column = Some("is_sensitive_entry");
            rls.direction_column = Some("direction_id");
        }
        TableSpec {
            schema: "public",
            name,
            columns,
            primary_key,
            mutability,
            rls,
            indexes: vec![],
        }
    };
    let mut tables = vec![
        table(
            "fin_journal_corr_pair",
            vec![
                col("id", Id),
                col("org_id", Id),
                col("entry_id", Id),
                col("book_code", Text),
                col("debit_line_no", Int),
                col("credit_line_no", Int),
                col("debit_account_ver_id", Id),
                col("credit_account_ver_id", Id),
                col("base_amount_minor", Minor),
                col("nu_amount_minor", Minor),
                col("is_sensitive_entry", Bool),
                opt("direction_id", Id),
            ],
            vec!["org_id", "id"],
            worm,
            true,
        ),
        table(
            "fin_tax_period_lock",
            vec![
                col("org_id", Id),
                col("tax_regime", Text).with_check("tax_regime IN ('VAT','PROFIT_TAX')"),
                col("period_id", Text),
                col("lock_status", Text).with_check(
                    "lock_status IN ('OPEN','DECLARATION_FILED','CAMERAL_CLOSED_SEALED')",
                ),
                col("lock_epoch", Int).with_check("lock_epoch >= 1"),
                opt("filing_unit_id", Id),
                opt("pack_sha256", Text),
                opt("rule_snapshot_hash", Text),
            ],
            vec!["org_id", "tax_regime", "period_id"],
            mutable,
            false,
        ),
        table(
            "fin_journal_sequence",
            vec![col("org_id", Id), col("committed_seq", Int)],
            vec!["org_id"],
            mutable,
            false,
        ),
    ];
    tables.push(table(
        "fin_soft_post_admission",
        vec![
            col("org_id", Id),
            col("entry_id", Id),
            col("book_code", Text),
            col("period_id", Text),
            col("actor_id", Text),
            col("lock_epoch", Int).with_check("lock_epoch>=1"),
            opt("close_run_id", Id),
            opt("override_reason", Text),
        ],
        vec!["org_id", "entry_id"],
        worm,
        false,
    ));
    tables.push(table(
        "fin_group_anchor",
        vec![
            col("org_id", Id),
            col("entry_id", Id),
            col("posting_group_id", Id),
        ],
        vec!["org_id", "posting_group_id"],
        worm,
        false,
    ));
    for (name, slice) in [
        ("rpt_rollup_account_day", "slice_key"),
        ("rpt_rollup_analytic_month", "analytic_slice_blake3"),
        ("rpt_rollup_corr_month", "credit_account_ver_id"),
    ] {
        tables.push(table(
            name,
            vec![
                col("org_id", Id),
                col("entry_id", Id),
                col("book_code", Text),
                col("period_id", Text),
                col("account_version_id", Id),
                col(slice, Text),
                col("currency", Text),
                col("turnover_dr", Int),
                col("turnover_cr", Int),
                col("committed_seq", Int),
                col("snapshot_xmin", T::SnapshotXid),
                col("is_sensitive_entry", Bool),
                opt("direction_id", Id),
            ],
            vec!["org_id", "entry_id", "account_version_id", slice],
            worm,
            true,
        ));
    }
    tables
}
/// Engine-specific constraints and projection indexes shared by clean install and upgrade.
pub const PG_GUARDS: &str = concat!(
    include_str!("../../aifina-store-pg/sql/universal_journal/01_entries.sql"),
    include_str!("../../aifina-store-pg/sql/universal_journal/02_lines.sql"),
    include_str!("../../aifina-store-pg/sql/universal_journal/03_seals.sql"),
    include_str!("../../aifina-store-pg/sql/universal_journal/04_storno.sql"),
    include_str!("../../aifina-store-pg/sql/universal_journal/05_projections.sql"),
    include_str!("../../aifina-store-pg/sql/periods/02_transitions.sql"),
    include_str!("../../aifina-store-pg/sql/periods/03_posting_guard.sql"),
    include_str!("../../aifina-store-pg/sql/periods/04_amendments.sql"),
);
/// Engine-specific constraints and projection indexes shared by clean install and upgrade.
pub const SQLITE_GUARDS: &str = concat!(
    include_str!("../../aifina-store-sqlite/sql/universal_journal/01_entries.sql"),
    include_str!("../../aifina-store-sqlite/sql/universal_journal/02_lines.sql"),
    include_str!("../../aifina-store-sqlite/sql/universal_journal/03_seals.sql"),
    include_str!("../../aifina-store-sqlite/sql/universal_journal/04_storno.sql"),
    include_str!("../../aifina-store-sqlite/sql/universal_journal/05_projections.sql"),
    include_str!("../../aifina-store-sqlite/sql/periods/02_transitions.sql"),
    include_str!("../../aifina-store-sqlite/sql/periods/04_amendments.sql"),
);

pub(crate) fn references(table: &str) -> &'static str {
    match table {
        "fin_soft_post_admission" => {
            ",\n    FOREIGN KEY (org_id,book_code,period_id) REFERENCES fin_period_lock(org_id,book_code,period_id),\n    CHECK ((close_run_id IS NULL AND length(trim(override_reason))>0 AND override_reason IS NOT NULL) OR (close_run_id IS NOT NULL AND override_reason IS NULL))"
        }
        "fin_group_anchor" => {
            ",\n    FOREIGN KEY (org_id,posting_group_id) REFERENCES fin_posting_group(org_id,id),\n    FOREIGN KEY (org_id,entry_id,posting_group_id) REFERENCES fin_journal_entry(org_id,id,posting_group_id) DEFERRABLE INITIALLY DEFERRED"
        }
        "fin_journal_corr_pair" => {
            ",\n    FOREIGN KEY (org_id,entry_id,debit_line_no) REFERENCES fin_journal_line(org_id,entry_id,line_no),\n    FOREIGN KEY (org_id,entry_id,credit_line_no) REFERENCES fin_journal_line(org_id,entry_id,line_no)"
        }
        _ => "",
    }
}
