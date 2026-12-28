//! WB reward netting period register shared by SQLite STRICT and PG 19 FORCE RLS.
use crate::{
    LogicalType::{
        CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id, SignedJcsText as Jcs,
    },
    MutabilityPolicy::MutableTenant,
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

/// Table name for cabinet-scoped reward netting period state and closing UPD true-up.
pub const TABLE: &str = "mkt_reward_netting_period";

pub(super) fn table() -> TableSpec {
    let zero_nonneg = |name: &'static str| {
        req(name, Minor)
            .with_default("0", "0")
            .with_check(match name {
                "comp_gross_minor" => "comp_gross_minor >= 0",
                "comp_vat_minor" => "comp_vat_minor >= 0",
                "comp_net_income_minor" => "comp_net_income_minor >= 0",
                _ => "upd_expense_minor >= 0",
            })
    };
    tbl(
        TABLE,
        vec![
            req("seller_cabinet_id", Id),
            req("netting_mode", Text)
                .with_check("netting_mode IN ('REPORT_WEEKLY','MONTHLY_UPD_TRUEUP')"),
            req("upd_period_key", Text).with_check("length(trim(upd_period_key)) > 0"),
            req("currency", Text).with_check("length(currency) = 3"),
            req("vat_rate_code", Text).with_check("length(trim(vat_rate_code)) > 0"),
            req("commissions_minor", Minor).with_check("commissions_minor >= 0"),
            req("supplements_minor", Minor).with_check("supplements_minor >= 0"),
            req("net_reward_minor", Minor),
            zero_nonneg("comp_gross_minor"),
            zero_nonneg("comp_vat_minor"),
            zero_nonneg("comp_net_income_minor"),
            zero_nonneg("upd_expense_minor"),
            req("treatment", Text).with_check(
                "treatment IN ('PROVISIONAL_COMP','SETTLED_COMP','UPD_EXPENSE','SETTLED_ZERO')",
            ),
            opt("closing_upd_ref", Text),
            opt("journal_entry_id", Id),
            opt("trueup_journal_entry_id", Id),
            opt("tax_event_id", Id),
            req("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
            req("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash) = 64"),
            req("posted_report_ids_jcs", Jcs).with_default("'[]'", "'[]'"),
        ],
        MutableTenant {
            allow_delete: false,
        },
        vec![uq(
            "mkt_reward_period_uq",
            vec![
                "org_id",
                "seller_cabinet_id",
                "upd_period_key",
                "vat_rate_code",
            ],
        )],
    )
}

pub(super) fn append_constraints(ddl: &mut String) {
    ddl.push_str(
        ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),
    FOREIGN KEY (org_id, seller_cabinet_id) REFERENCES mkt_seller_account (org_id, id),
    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id),
    FOREIGN KEY (org_id, trueup_journal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id),
    FOREIGN KEY (org_id, tax_event_id) REFERENCES tax_event (org_id, id),
    CHECK (net_reward_minor = commissions_minor - supplements_minor),
    CHECK (comp_gross_minor = comp_vat_minor + comp_net_income_minor),
    CHECK (netting_mode <> 'MONTHLY_UPD_TRUEUP' OR length(upd_period_key) = 7),
    CHECK (treatment <> 'UPD_EXPENSE' OR net_reward_minor >= 0),
    CHECK (treatment <> 'SETTLED_ZERO' OR (comp_gross_minor = 0 AND upd_expense_minor = 0)),
    CHECK (closing_upd_ref IS NULL OR length(trim(closing_upd_ref)) > 0)",
    );
}
