//! Immutable approvals, tax deltas, VAT registers and lot lineage retained across reopenings.
use crate::{ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy, RlsConfig, TableSpec};
use T::{
    BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
    QtyMicroI64 as Qty, UnixEpochMsI64 as Int,
};

/// Period evidence tables in foreign-key order.
pub fn new_tables() -> Vec<TableSpec> {
    let col = C::not_null;
    let opt = C::nullable;
    let table = |name, columns| TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: vec!["org_id", "id"],
        mutability: MutabilityPolicy::AppendOnlyWorm,
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };
    vec![
        TableSpec {
            indexes: vec![IndexSpec {
                name: "fin_statutory_policy_slice_idx",
                columns: vec!["org_id", "valid_from", "recorded_at", "id"],
                unique: false,
                where_clause: None,
            }],
            ..table(
                "fin_statutory_policy_version",
                vec![
                    col("org_id", Id),
                    col("id", Id),
                    col("valid_from", Date),
                    col("recorded_at", Int),
                    col("policy_jcs", T::SignedJcsText),
                ],
            )
        },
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
                col("source_line_no", Int).with_check("source_line_no BETWEEN 1 AND 65535"),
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
                opt("retro_bfo_restatement_year", Int),
                col("pack_sha256", Text).with_check("length(pack_sha256)=64"),
                col("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash)=64"),
                col("created_at_ms", Int),
            ],
        ),
        table(
            "fin_tax_amended_snapshot_link",
            vec![
                col("org_id", Id),
                col("id", Id),
                col("amended_delta_id", Id),
                col("filing_unit_id", Id),
                col("pack_sha256", Text).with_check("length(pack_sha256)=64"),
                col("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash)=64"),
                col("linked_at_ms", Int),
            ],
        ),
        table(
            "fin_vat_buyer_consent",
            vec![
                col("org_id", Id),
                col("id", Id),
                col("original_document_id", Id),
                col("adjustment_document_id", Id),
                col("party_id", Id),
                col("consent_date", Date),
                col("evidence_ref", Text).with_check("length(trim(evidence_ref))>0"),
                col("created_at_ms", Int),
            ],
        ),
        TableSpec {
            // Keyset order of `fin.vat_register` for one quarter, without a sort.
            indexes: vec![IndexSpec {
                name: "fin_vat_register_period_idx",
                columns: vec!["org_id", "vat_period", "created_at_ms", "id"],
                unique: false,
                where_clause: None,
            }],
            ..table(
                "fin_vat_register_entry",
                vec![
                    col("org_id", Id),
                    col("id", Id),
                    col("source_document_id", Id),
                    opt("original_entry_id", Id),
                    opt("source_entry_id", Id),
                    col("adjustment_kind", Text).with_check(
                        "adjustment_kind IN ('primary','agreed_change_ukd','error_correction_isf')",
                    ),
                    col("entry_role", Text).with_check(
                        "entry_role IN ('primary','agreed_change','cancellation','replacement')",
                    ),
                    col("party_role", Text).with_check("party_role IN ('seller','buyer')"),
                    col("vat_period", Text),
                    col("vat_sheet_kind", Text)
                        .with_check("vat_sheet_kind IN ('main','additional_sheet')"),
                    col("currency", Text).with_check("length(currency)=3"),
                    col("vat_amount_minor", Minor),
                    opt("tax_point_date_override", Date),
                    col("applied_rate_num", Int).with_check("applied_rate_num>=0"),
                    col("applied_rate_den", Int).with_check("applied_rate_den>0"),
                    col("applied_rule_version_id", Id),
                    opt("buyer_consent_id", Id),
                    opt("cancels_register_entry_id", Id),
                    opt("snapshot_filing_unit_id", Id),
                    col("pack_sha256", Text).with_check("length(pack_sha256)=64"),
                    col("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash)=64"),
                    col("created_at_ms", Int),
                ],
            )
        },
        table(
            "fin_lot_lineage_edge",
            vec![
                col("org_id", Id),
                col("id", Id),
                col("lot_id", Id),
                col("edge_kind", Text).with_check("edge_kind IN ('initial','transfer','retained')"),
                col("from_node", Text).with_check("length(trim(from_node))>0"),
                col("to_node", Text).with_check("length(trim(to_node))>0"),
                col("qty_micro", Qty).with_check("qty_micro>0"),
                opt("account_code", Text),
                opt("mgmt_account_code", Text),
                opt("target_economic_date", Date),
                opt("source_entry_id", Id),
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
            ",\n    FOREIGN KEY (org_id,source_document_id) REFERENCES doc_header(org_id,id),\n    FOREIGN KEY (org_id,source_entry_id,source_line_no) REFERENCES fin_journal_line(org_id,entry_id,line_no),\n    UNIQUE (org_id,source_document_id,source_entry_id,source_line_no,tax_code)"
        }
        "fin_tax_amended_snapshot_link" => {
            ",\n    FOREIGN KEY (org_id,amended_delta_id) REFERENCES fin_tax_amended_delta(org_id,id),\n    UNIQUE (org_id,amended_delta_id,filing_unit_id)"
        }
        "fin_vat_buyer_consent" => {
            ",\n    FOREIGN KEY (org_id,original_document_id) REFERENCES doc_header(org_id,id),\n    FOREIGN KEY (org_id,adjustment_document_id) REFERENCES doc_header(org_id,id),\n    FOREIGN KEY (org_id,party_id) REFERENCES party_party(org_id,id),\n    UNIQUE (org_id,original_document_id,adjustment_document_id)"
        }
        "fin_vat_register_entry" => {
            ",\n    FOREIGN KEY (org_id,source_document_id) REFERENCES doc_header(org_id,id),\n    FOREIGN KEY (org_id,original_entry_id) REFERENCES fin_journal_entry(org_id,id),\n    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id),\n    FOREIGN KEY (org_id,buyer_consent_id) REFERENCES fin_vat_buyer_consent(org_id,id),\n    FOREIGN KEY (org_id,cancels_register_entry_id) REFERENCES fin_vat_register_entry(org_id,id),\n    CHECK (adjustment_kind<>'agreed_change_ukd' OR (vat_sheet_kind='main' AND tax_point_date_override IS NOT NULL AND buyer_consent_id IS NOT NULL)),\n    UNIQUE (org_id,source_document_id,party_role,adjustment_kind,entry_role)"
        }
        "fin_lot_lineage_edge" => {
            ",\n    FOREIGN KEY (org_id,source_entry_id) REFERENCES fin_journal_entry(org_id,id),\n    CHECK (edge_kind<>'retained' OR (account_code IS NOT NULL AND mgmt_account_code IS NOT NULL AND target_economic_date IS NOT NULL)),\n    UNIQUE (org_id,lot_id,edge_kind,from_node,to_node)"
        }
        _ => "",
    }
}
