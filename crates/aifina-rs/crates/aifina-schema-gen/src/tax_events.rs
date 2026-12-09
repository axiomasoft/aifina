//! Column and index declarations for tax events.
use super::*;
pub(super) fn tax_period_lock() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("org_id", Id),
            req("filing_unit_id", Id),
            req("reporting_period", Text),
            req("period_start", Date),
            req("period_end", Date),
            req("lock_status", Text)
                .with_check("lock_status IN ('OPEN','SOFT_CLOSED','FILED_LOCKED','AMENDED')"),
            req("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
            req("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash) = 64"),
            opt("filing_hash_sha256", Text).with_check("length(filing_hash_sha256) = 64"),
            opt("declaration_ref", Text),
            opt("locked_at_ms", Int),
            opt("locked_by", Id),
        ],
        vec![index(
            "uq_tax_period_lock",
            vec!["org_id", "filing_unit_id", "reporting_period"],
            true,
            None,
        )],
    )
}
pub(super) fn tax_event() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("tenant_id", Id),
            req("org_id", Id),
            req("filing_unit_id", Id),
            req("idempotency_key", Text),
            req("source_doc_type", Text),
            req("source_doc_id", Id),
            req("event_status", Text)
                .with_check("event_status IN ('QUOTED','COMMITTED','REVERSED','ADJUSTED')"),
            opt("reverses_event_id", Id),
            req("economic_date", Date),
            req("tax_point_date", Date),
            req("reporting_period", Text),
            req("recorded_at_ms", Int),
            req("pack_semver", Text),
            req("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
            req("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash) = 64"),
            req("currency_code", Text).with_check("length(currency_code) = 3"),
            req("currency_exponent", Int).with_check("currency_exponent BETWEEN 0 AND 6"),
            req("fx_rate_num", Int),
            req("fx_rate_den", Int).with_check("fx_rate_den > 0"),
            opt("supply_jurisdiction_id", Id),
            req("taxability_reason", Text),
            req("reporting_basis_minor", Minor),
            req("context_snapshot_jcs", Jcs),
        ],
        vec![
            index(
                "uq_tax_event",
                vec!["org_id", "idempotency_key"],
                true,
                None,
            ),
            index(
                "tax_reversal_uq",
                vec!["org_id", "reverses_event_id"],
                true,
                Some("reverses_event_id IS NOT NULL"),
            ),
        ],
    )
}
pub(super) fn tax_ledger_entry() -> (Vec<C>, Vec<IndexSpec>) {
    let columns = vec![
req("id", Id),
req("org_id", Id),
req("event_id", Id),
req("filing_unit_id", Id),
req("jurisdiction_id", Id),
opt("rule_id", Id),
req("entry_kind", Text).with_check("entry_kind IN ( 'TAX_BASE','TAX_OUTPUT','TAX_INPUT','TAX_ADVANCE', 'TAX_REVERSE_CHARGE','TAX_WITHHELD', 'BOOK_TAX_DIFF_TEMP','BOOK_TAX_DIFF_PERM','LOSS_CARRYFORWARD', 'TREASURY_LIABILITY','TREASURY_PAYMENT','PENALTY_ACCRUAL','TURNOVER_BASIS' )"),
req("sign", Int).with_check("sign IN (-1, 1)"),
req("base_amount_minor", Minor).with_check("base_amount_minor BETWEEN -999999999999999 AND 999999999999999"),
req("tax_amount_minor", Minor).with_check("tax_amount_minor BETWEEN -999999999999999 AND 999999999999999"),
req("reporting_base_minor", Minor).with_check("reporting_base_minor BETWEEN -999999999999999 AND 999999999999999"),
req("reporting_tax_minor", Minor).with_check("reporting_tax_minor BETWEEN -999999999999999 AND 999999999999999"),
req("currency_code", Text).with_check("length(currency_code) = 3"),
req("reporting_currency", Text).with_check("length(reporting_currency) = 3"),
opt("gl_account_code", Text),
req("tax_point_date", Date),
req("reporting_period", Text),
req("recorded_at_ms", Int),
req("metadata_json", Json),
    ];
    (
        columns,
        vec![
            index(
                "idx_tax_ledger_period",
                vec!["org_id", "filing_unit_id", "reporting_period", "entry_kind"],
                false,
                None,
            ),
            index(
                "idx_tax_ledger_event",
                vec!["org_id", "event_id"],
                false,
                None,
            ),
        ],
    )
}
pub(super) fn tax_entry_tag() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("org_id", Id),
            req("ledger_entry_id", Id),
            req("tag_code", Text),
            req("tag_sign", Int).with_check("tag_sign IN (-1, 1)"),
        ],
        vec![index(
            "idx_tax_tag_agg",
            vec!["org_id", "tag_code", "ledger_entry_id"],
            false,
            None,
        )],
    )
}
pub(super) fn tax_threshold_state() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("org_id", Id),
            req("filing_unit_id", Id),
            req("jurisdiction_id", Id),
            req("rule_id", Id),
            req("window_key", Text),
            req("gross_amount_minor", Minor),
            req("tx_count", Int),
            req("threshold_minor", Minor),
            opt("threshold_tx_count", Int),
            req("status", Text).with_check("status IN ('BELOW','WARNING','BREACHED','REGISTERED')"),
            opt("breached_at_ms", Int),
            req("updated_at_ms", Int),
        ],
        vec![index(
            "uq_tax_threshold_state",
            vec![
                "org_id",
                "filing_unit_id",
                "jurisdiction_id",
                "rule_id",
                "window_key",
            ],
            true,
            None,
        )],
    )
}
