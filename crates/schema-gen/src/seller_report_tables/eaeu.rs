//! Dual-DB EAEU customs statform queue and Art. 165 NK 0% VAT 180-day tracker tables.
use crate::{
    LogicalType::{
        BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        UnixEpochMsI64 as Int,
    },
    MutabilityPolicy::MutableTenant,
    TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl, uq},
};

/// Table name for EAEU dual-track customs statform and buyout exemption queue.
pub const QUEUE_TABLE: &str = "mkt_eaeu_customs_stat_queue";
/// Table name for 180-day Art. 165 NK 0% VAT documentary confirmation trackers.
pub const STATEMENT_TABLE: &str = "mkt_eaeu_import_statement_165nk";

pub(super) fn tables() -> [TableSpec; 2] {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let queue = tbl(
        QUEUE_TABLE,
        vec![
            req("report_line_id", Id),
            req("eaeu_country_code", Text)
                .with_check("eaeu_country_code IN ('BY','KZ','AM','KG')"),
            req("compliance_track", Text).with_check(
                "compliance_track IN ('MP_BUYOUT_DOMESTIC_UPD','DIRECT_EXPORT_FTS_STATFORM_0VAT','DIRECT_EXPORT_B2C_ART147','EAEU_IMPORT_INDIRECT_TAX_1151088')",
            ),
            opt("tnved_10_code", Text),
            opt("gross_weight_mg", Int),
            opt("notification_date", Date),
            opt("upd_7d_due_on", Date),
            opt("fts_statform_10wd_due_on", Date),
            opt("knd1151088_due_on", Date),
            req("sla_due_on", Date),
            opt("vat_0pct_180d_confirm_due", Date),
            opt("fts_reg_number", Text),
            opt("supersedes_fts_reg_no", Text),
            req("status", Text).with_check(
                "status IN ('PENDING','EXEMPT_FILED_BY_MP','SUBMITTED','CONFIRMED_0VAT','PENDING_CANCELLATION_ON_RETURN','EXPIRED_RECALC_22VAT')",
            ),
            req("created_at", Int),
        ],
        mutable,
        vec![
            uq("mkt_eaeu_queue_line_uq", vec!["org_id", "report_line_id"]),
            ix(
                "mkt_eaeu_queue_sla_idx",
                vec!["org_id", "status", "sla_due_on"],
            ),
        ],
    );
    let statement = tbl(
        STATEMENT_TABLE,
        vec![
            req("queue_id", Id),
            req("report_line_id", Id),
            req("shipment_date", Date),
            req("confirm_due_on", Date),
            req("seller_tax_regime", Text).with_check("length(trim(seller_tax_regime)) > 0"),
            req("fallback_vat_rate_code", Text)
                .with_check("length(trim(fallback_vat_rate_code)) > 0"),
            req("export_base_minor", Minor).with_check("export_base_minor > 0"),
            req("currency", Text).with_check("length(currency) = 3"),
            req("status", Text)
                .with_check("status IN ('PENDING_180D','CONFIRMED_0VAT','EXPIRED_RECALC_22VAT')"),
            opt("fns_statement_list_ref", Text),
            opt("confirmed_on", Date),
            opt("vat_section4_quarter", Text),
            opt("recalc_vat_minor", Minor),
            opt("recalc_penalty_minor", Minor),
            opt("recalc_account_code", Text),
            opt("radar_signal_event_id", Id),
            req("created_at", Int),
        ],
        mutable,
        vec![
            uq("mkt_eaeu_165nk_queue_uq", vec!["org_id", "queue_id"]),
            uq("mkt_eaeu_165nk_line_uq", vec!["org_id", "report_line_id"]),
        ],
    );
    [queue, statement]
}

pub(super) fn append_constraints(name: &str, ddl: &mut String) {
    match name {
        QUEUE_TABLE => ddl.push_str(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),
    FOREIGN KEY (org_id, report_line_id) REFERENCES mkt_seller_report_line (org_id, id),
    CHECK (compliance_track <> 'MP_BUYOUT_DOMESTIC_UPD' OR (status = 'EXEMPT_FILED_BY_MP' AND fts_statform_10wd_due_on IS NULL AND upd_7d_due_on IS NOT NULL AND knd1151088_due_on IS NULL AND vat_0pct_180d_confirm_due IS NULL)),
    CHECK (compliance_track <> 'DIRECT_EXPORT_FTS_STATFORM_0VAT' OR (fts_statform_10wd_due_on IS NOT NULL AND vat_0pct_180d_confirm_due IS NOT NULL AND upd_7d_due_on IS NULL AND knd1151088_due_on IS NULL AND status <> 'EXEMPT_FILED_BY_MP')),
    CHECK (compliance_track <> 'DIRECT_EXPORT_B2C_ART147' OR (fts_statform_10wd_due_on IS NOT NULL AND upd_7d_due_on IS NULL AND knd1151088_due_on IS NULL AND vat_0pct_180d_confirm_due IS NULL AND status <> 'EXEMPT_FILED_BY_MP')),
    CHECK (compliance_track <> 'EAEU_IMPORT_INDIRECT_TAX_1151088' OR (knd1151088_due_on IS NOT NULL AND fts_statform_10wd_due_on IS NOT NULL AND upd_7d_due_on IS NULL AND vat_0pct_180d_confirm_due IS NULL AND status <> 'EXEMPT_FILED_BY_MP')),
    CHECK (compliance_track = 'MP_BUYOUT_DOMESTIC_UPD' OR (tnved_10_code IS NOT NULL AND length(tnved_10_code) = 10 AND gross_weight_mg IS NOT NULL AND gross_weight_mg > 0)),
    CHECK (status <> 'PENDING_CANCELLATION_ON_RETURN' OR length(trim(coalesce(supersedes_fts_reg_no, ''))) > 0)",
        ),
        STATEMENT_TABLE => ddl.push_str(
            ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),
    FOREIGN KEY (org_id, queue_id) REFERENCES mkt_eaeu_customs_stat_queue (org_id, id),
    FOREIGN KEY (org_id, report_line_id) REFERENCES mkt_seller_report_line (org_id, id),
    CHECK (confirm_due_on > shipment_date),
    CHECK (status <> 'CONFIRMED_0VAT' OR (fns_statement_list_ref IS NOT NULL AND length(trim(fns_statement_list_ref)) > 0 AND confirmed_on IS NOT NULL AND confirmed_on >= shipment_date AND confirmed_on <= confirm_due_on AND vat_section4_quarter IS NOT NULL AND length(trim(vat_section4_quarter)) > 0)),
    CHECK (status <> 'EXPIRED_RECALC_22VAT' OR (recalc_vat_minor IS NOT NULL AND recalc_vat_minor >= 0 AND recalc_penalty_minor IS NOT NULL AND recalc_penalty_minor >= 0 AND recalc_account_code IS NOT NULL AND length(trim(recalc_account_code)) > 0 AND radar_signal_event_id IS NOT NULL))",
        ),
        _ => (),
    }
}
