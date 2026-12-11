//! Seller cabinets, settlement reports and their bank evidence on both production backends.
pub mod eaeu;
pub mod reward_period;
use crate::{
    LogicalType::{
        BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
        PrefixedUlid as Id, QtyMicroI64 as Qty, SignedJcsText as Jcs, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl, uq},
};

const ACCOUNT: &str = "mkt_seller_account";
const REPORT: &str = "mkt_seller_report";
const LINE: &str = "mkt_seller_report_line";
const PAYOUT: &str = "mkt_payout_reconciliation";

/// Dependency-ordered seller registers shared by the baseline and forward migrations.
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let cabinet = req("seller_cabinet_id", Id);
    let account = tbl(
        ACCOUNT,
        vec![
            req("profile", Text),
            req("external_cabinet_id", Text),
            req("credential_ref", Text),
            req("source_verifying_key", Text),
            req("contract_id", Id),
            req("payer_identifier", Text).with_check("length(trim(payer_identifier)) > 0"),
            opt("fbo_warehouse_id", Id),
            opt("fbs_warehouse_id", Id),
            req("calendar_jcs", Jcs).with_default("'{}'", "'{}'"),
        ],
        mutable,
        vec![
            uq(
                "mkt_cabinet_external_uq",
                vec!["org_id", "profile", "external_cabinet_id"],
            ),
            uq("mkt_cabinet_contract_uq", vec!["org_id", "contract_id"]),
        ],
    );
    let scoped_id = vec!["org_id", "seller_cabinet_id", "id"];
    let report = tbl(
        REPORT,
        vec![
            cabinet.clone(),
            req("external_report_id", Text),
            req("document_id", Id),
            req("period_start", Date),
            req("period_end", Date).with_check("period_end >= period_start"),
            req("payout_due_on", Date),
            req("currency", Text).with_check("length(currency) = 3"),
            req("control_for_pay_minor", Minor),
            req("bank_payout_minor", Minor),
            req("calculated_lines_net_minor", Minor),
            req("reconciliation_delta_minor", Minor),
            req("posting_status", Text)
                .with_check("posting_status IN ('INGESTED','POSTED','BLOCKED_DELTA_MISMATCH')"),
            opt("diagnostic_jcs", Jcs),
            req("custody_ref", Text),
            req("page_cursor", Text),
            req("batch_index", Int),
            opt("next_cursor", Text),
            req("page_acknowledged", Bool),
            req("complete", Bool),
            opt("journal_entry_id", Id),
        ],
        mutable,
        vec![
            uq(
                "mkt_report_external_uq",
                vec!["org_id", "seller_cabinet_id", "external_report_id"],
            ),
            uq("mkt_report_document_uq", vec!["org_id", "document_id"]),
            uq("mkt_report_cabinet_uq", scoped_id),
        ],
    );
    let line = tbl(
        LINE,
        vec![
            cabinet.clone(),
            req("report_id", Id),
            req("line_fingerprint_blake3", Text).with_check("length(line_fingerprint_blake3) = 64"),
            req("op_kind", Text),
            req("qty_micro", Qty),
            req("net_for_pay_minor", Minor),
            opt("origin_line_id", Id),
            opt("origin_missing_reason", Text),
            opt("buyer_segment", Text),
            opt("economic_date", Date),
            opt("redemption_date", Date),
            opt("buyer_paid_minor", Minor),
            opt("vat_rate_code", Text),
            opt("buyer_tax_id", Text),
            opt("marketplace_buyout", Bool),
            opt("reward_minor", Minor),
            opt("services_before_discount_minor", Minor),
            opt("services_after_discount_minor", Minor),
            opt("redeemed_points_minor", Minor),
            opt("document_ref", Text),
            opt("origin_consumption_id", Id),
            req("economic_facts_jcs", Jcs),
            opt("payment_status", Text),
            opt("bank_order_date", Date),
        ],
        mutable,
        vec![
            uq(
                "mkt_line_identity_uq",
                vec!["org_id", "seller_cabinet_id", "line_fingerprint_blake3"],
            ),
            // Per-report reads (staging, reconciliation, EAEU routing/projection) filter by
            // `report_id` without the cabinet and order by fingerprint.
            ix(
                "mkt_line_report_idx",
                vec!["org_id", "report_id", "line_fingerprint_blake3"],
            ),
        ],
    );
    let payout = tbl(
        PAYOUT,
        vec![
            cabinet,
            req("report_id", Id),
            req("bank_statement_row_id", Id),
            req("journal_entry_id", Id),
            req("amount_minor", Minor).with_check("amount_minor > 0"),
        ],
        AppendOnlyWorm,
        vec![
            uq("mkt_payout_row_uq", vec!["org_id", "bank_statement_row_id"]),
            uq("mkt_payout_journal_uq", vec!["org_id", "journal_entry_id"]),
        ],
    );
    let mut out = vec![account, report, line, payout, reward_period::table()];
    out.extend(eaeu::tables());
    out
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) {
    match name {
        ACCOUNT => ddl.push_str(",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),
    FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id),
    FOREIGN KEY (org_id, fbo_warehouse_id) REFERENCES cst_record (org_id, id),
    FOREIGN KEY (org_id, fbs_warehouse_id) REFERENCES cst_record (org_id, id)"),
        REPORT => ddl.push_str(",\n    FOREIGN KEY (org_id, seller_cabinet_id) REFERENCES mkt_seller_account (org_id, id),
    FOREIGN KEY (org_id, document_id) REFERENCES doc_header (org_id, id),
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id),
    CHECK (reconciliation_delta_minor = control_for_pay_minor - calculated_lines_net_minor),
    CHECK (posting_status <> 'POSTED' OR reconciliation_delta_minor = 0),
    CHECK ((posting_status = 'POSTED') = (journal_entry_id IS NOT NULL)),
    CHECK (posting_status <> 'POSTED' OR complete)"),
        LINE | PAYOUT => {
            ddl.push_str(",\n    FOREIGN KEY (org_id, seller_cabinet_id, report_id) REFERENCES mkt_seller_report (org_id, seller_cabinet_id, id)");
            if name == LINE {
                // The self-referencing return FK needs its parent key declared inline: PostgreSQL
                // validates the referenced UNIQUE at CREATE TABLE, before any later index exists.
                ddl.push_str(",\n    UNIQUE (org_id, seller_cabinet_id, id),
    FOREIGN KEY (org_id, seller_cabinet_id, origin_line_id) REFERENCES mkt_seller_report_line (org_id, seller_cabinet_id, id),
    FOREIGN KEY (org_id, origin_consumption_id) REFERENCES inv_cost_consumption (org_id, id),
    CHECK (op_kind <> 'RETURN' OR origin_line_id IS NOT NULL OR length(trim(coalesce(origin_missing_reason, ''))) > 0)");
            } else {
                ddl.push_str(",\n    FOREIGN KEY (org_id, bank_statement_row_id) REFERENCES bnk_statement_tx (org_id, id),
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id)");
            }
        }
        reward_period::TABLE => reward_period::append_constraints(ddl),
        eaeu::QUEUE_TABLE | eaeu::STATEMENT_TABLE => eaeu::append_constraints(name, ddl),
        _ => (),
    }
}

#[cfg(test)]
mod eaeu_tests;
#[cfg(test)]
mod tests;
