//! Immutable approvals and tax deltas retained across book reopenings.
use crate::{ColumnSpec as C, LogicalType as T, MutabilityPolicy, RlsConfig, TableSpec};
use T::{CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id, UnixEpochMsI64 as Int};

/// Period evidence tables in foreign-key order.
pub fn new_tables() -> Vec<TableSpec> {
    let col = C::not_null;
    let table = |name, columns| TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: vec!["org_id", "id"],
        mutability: MutabilityPolicy::AppendOnlyWorm,
        rls: RlsConfig::tenant(),
        indexes: vec![],
    };
    vec![
        table(
            "fin_period_reopen_approval",
            vec![
                col("org_id", Id),
                col("id", Id),
                col("book_code", Text),
                col("period_id", Text),
                col("lock_epoch", Int).with_check("lock_epoch>=1"),
                col("requester_id", Id),
                col("approver_id", Id),
                col("reason", Text).with_check("length(trim(reason))>0"),
                col("created_at_ms", Int),
            ],
        ),
        table(
            "fin_tax_amended_delta",
            vec![
                col("org_id", Id),
                col("id", Id),
                col("source_document_id", Id),
                col("source_entry_id", Id),
                col("err_fiscal_year", Int),
                col("detected_posting_period", Text),
                col("tax_code", Text),
                col("currency", Text).with_check("length(currency)=3"),
                col("base_delta_minor", Minor),
                col("err_year_rate_num", Int).with_check("err_year_rate_num>=0"),
                col("err_year_rate_den", Int).with_check("err_year_rate_den>0"),
                col("err_year_tax_rate_bps", Int),
                col("tax_delta_minor", Minor),
                col("amended_status", Text).with_check(
                    "amended_status IN ('PENDING_AMENDED_RETURN','INCLUDED_IN_SNAPSHOT')",
                ),
                C::nullable("retro_bfo_restatement_year", Int),
                col("created_at_ms", Int),
            ],
        ),
    ]
}
pub(crate) fn constraints(name: &str) -> &'static str {
    match name {
        "fin_period_reopen_approval" => {
            ",\n    FOREIGN KEY (org_id,book_code,period_id) REFERENCES fin_period_lock(org_id,book_code,period_id),\n    CHECK (requester_id<>approver_id),\n    UNIQUE (org_id,book_code,period_id,lock_epoch)"
        }
        "fin_tax_amended_delta" => {
            ",\n    FOREIGN KEY (org_id,source_document_id) REFERENCES doc_header(org_id,id),\n    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id),\n    UNIQUE (org_id,source_document_id,source_entry_id,tax_code)"
        }
        _ => "",
    }
}
