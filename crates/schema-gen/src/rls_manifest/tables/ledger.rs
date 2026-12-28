use super::*;

pub(in super::super) fn ledger_tables() -> Vec<TableSpec> {
    let mut_no_del = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let worm = MutabilityPolicy::AppendOnlyWorm;

    vec![
        // --- Ledger (`fin_*` + `T12` `fin_entry_seal` before `fin_journal_entry`) ---
        std_tenant(
            "fin_account",
            vec![
                col("code", LogicalType::CanonicalText),
                col("kind", LogicalType::CanonicalText),
                col("currency", LogicalType::CanonicalText),
                col("opened_on", LogicalType::BusinessDate),
                opt("closed_on", LogicalType::BusinessDate),
            ],
            mut_no_del,
            RlsConfig::tenant(),
            vec![IndexSpec {
                name: "fin_account_org_code_uq",
                columns: vec!["org_id", "code"],
                unique: true,
                where_clause: None,
            }],
        ),
        std_tenant(
            "fin_account_version",
            vec![
                col("account_id", LogicalType::PrefixedUlid),
                col("code", LogicalType::CanonicalText),
                col("account_class", LogicalType::CanonicalText)
                    .with_check("account_class IN ('balance', 'off_balance')"),
                col("account_kind", LogicalType::CanonicalText),
                col("is_postable", LogicalType::BoolFlag),
                col("name_i18n", LogicalType::SignedJcsText),
                col("parent_path", LogicalType::CanonicalText),
                col("valid_from", LogicalType::BusinessDate),
                opt("valid_to", LogicalType::BusinessDate),
                col("recorded_at", LogicalType::UnixEpochMsI64),
                opt("superseded_by_id", LogicalType::PrefixedUlid),
                opt("superseded_at", LogicalType::UnixEpochMsI64),
            ],
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col: "account_id",
                valid_from_col: "valid_from",
                valid_to_col: "valid_to",
            },
            RlsConfig::tenant(),
            vec![],
        ),
        TableSpec {
            schema: "public",
            name: "fin_entry_seal",
            columns: vec![
                col("org_id", LogicalType::PrefixedUlid),
                col("entry_id", LogicalType::PrefixedUlid),
                col("sealed_at", LogicalType::UnixEpochMsI64),
                col("sealed_by", LogicalType::CanonicalText),
            ],
            primary_key: vec!["org_id", "entry_id"],
            mutability: worm,
            rls: RlsConfig::tenant(),
            indexes: vec![],
            sync_class: crate::SyncClass::ClassALedgerWorm,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        },
        std_tenant(
            "fin_journal_entry",
            vec![
                col("seal_entry_id", LogicalType::PrefixedUlid),
                opt("document_id", LogicalType::PrefixedUlid),
                col("book_code", LogicalType::CanonicalText),
                col("occurred_on", LogicalType::BusinessDate),
                col("posting_period", LogicalType::CanonicalText),
                col("posted_at", LogicalType::UnixEpochMsI64),
                col("description", LogicalType::CanonicalText),
                opt("reversal_of_id", LogicalType::PrefixedUlid),
                col("entry_kind", LogicalType::CanonicalText),
                col("is_red_storno", LogicalType::BoolFlag),
                col("posted_by", LogicalType::CanonicalText),
                col("functional_currency", LogicalType::CanonicalText),
                opt("pinned_pack_sha256", LogicalType::CanonicalText)
                    .with_check("pinned_pack_sha256 IS NULL OR length(pinned_pack_sha256) = 64"),
                opt("calc_wasm_sha256", LogicalType::CanonicalText)
                    .with_check("calc_wasm_sha256 IS NULL OR length(calc_wasm_sha256) = 64"),
                opt("rule_trace_sha256", LogicalType::CanonicalText)
                    .with_check("rule_trace_sha256 IS NULL OR length(rule_trace_sha256) = 64"),
            ],
            MutabilityPolicy::fin_entry_seal_header(),
            RlsConfig::tenant(),
            vec![IndexSpec {
                name: "fin_journal_entry_org_period_idx",
                columns: vec!["org_id", "book_code", "posting_period", "id"],
                unique: false,
                where_clause: None,
            }],
        ),
        std_tenant(
            "fin_journal_line",
            vec![
                col("entry_id", LogicalType::PrefixedUlid),
                col("book_code", LogicalType::CanonicalText),
                col("line_no", LogicalType::UnixEpochMsI64)
                    .with_check("line_no BETWEEN 1 AND 9000"),
                col("side", LogicalType::CanonicalText).with_check("side IN ('debit', 'credit')"),
                col("account_version_id", LogicalType::PrefixedUlid),
                col("amount_minor", LogicalType::MoneyMinorI64)
                    .with_check("amount_minor BETWEEN -999999999999999 AND 999999999999999"),
                col("currency", LogicalType::CanonicalText),
                col("base_amount_minor", LogicalType::MoneyMinorI64)
                    .with_check("base_amount_minor BETWEEN -999999999999999 AND 999999999999999"),
                col("qty_micro", LogicalType::QtyMicroI64)
                    .with_check("qty_micro BETWEEN -999999999999999 AND 999999999999999"),
                opt("article_id", LogicalType::PrefixedUlid),
                opt("direction_id", LogicalType::PrefixedUlid),
                opt("party_id", LogicalType::PrefixedUlid),
                opt("storno_of_line_id", LogicalType::PrefixedUlid),
                col("is_red_storno", LogicalType::BoolFlag),
                col("is_sensitive_entry", LogicalType::BoolFlag),
            ],
            worm,
            RlsConfig {
                tenant_scoped: true,
                org_column: "org_id",
                direction_column: Some("direction_id"),
                sensitive_column: Some("is_sensitive_entry"),
                allow_in_sandbox: false,
                shared_nullable_org: false,
                tenant_account_scoped: false,
            },
            // `fin_line_number_uq` (universal journal) already covers (org_id, entry_id, line_no).
            vec![],
        ),
        std_tenant(
            "fin_posting_group",
            vec![
                col("entry_id", LogicalType::PrefixedUlid),
                col("sequence", LogicalType::UnixEpochMsI64),
                col("effective_date", LogicalType::BusinessDate),
                col("payload", LogicalType::SignedJcsText),
            ],
            worm,
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "fin_period_close",
            vec![
                col("period_end", LogicalType::BusinessDate),
                col("kind", LogicalType::CanonicalText),
                col("closed_by", LogicalType::CanonicalText),
                col("closed_at", LogicalType::UnixEpochMsI64),
                opt("reopened_by_id", LogicalType::PrefixedUlid),
            ],
            mut_no_del,
            RlsConfig::tenant(),
            vec![],
        ),
        TableSpec {
            schema: "public",
            name: "fin_period_lock",
            columns: vec![
                col("org_id", LogicalType::PrefixedUlid),
                col("book_code", LogicalType::CanonicalText),
                col("period_id", LogicalType::CanonicalText),
                col("lock_status", LogicalType::CanonicalText).with_check(
                    "lock_status IN ('OPEN', 'SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')",
                ),
                col("lock_epoch", LogicalType::UnixEpochMsI64).with_check("lock_epoch >= 1"),
                col("updated_by", LogicalType::CanonicalText),
                col("updated_at", LogicalType::UnixEpochMsI64),
            ],
            primary_key: vec!["org_id", "book_code", "period_id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant(),
            indexes: vec![],
            sync_class: crate::SyncClass::ClassBDocuments,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        },
        TableSpec {
            schema: "public",
            name: "fin_storno_ceiling",
            columns: vec![
                col("org_id", LogicalType::PrefixedUlid),
                col("orig_line_id", LogicalType::PrefixedUlid),
                col("book_code", LogicalType::CanonicalText),
                col("cum_amount_minor", LogicalType::MoneyMinorI64),
                col("cum_base_minor", LogicalType::MoneyMinorI64),
                col("cum_nu_minor", LogicalType::MoneyMinorI64),
                col("cum_qty_micro", LogicalType::QtyMicroI64),
                col("updated_at", LogicalType::UnixEpochMsI64),
            ],
            primary_key: vec!["org_id", "orig_line_id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant(),
            indexes: vec![],
            sync_class: crate::SyncClass::ClassBDocuments,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        },
    ]
}
