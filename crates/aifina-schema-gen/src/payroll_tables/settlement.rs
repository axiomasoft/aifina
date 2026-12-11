//! Dual-DB payroll settlement tables: subledger link, garnishment orders, FSSP log, bank registry.

use super::*;

#[cfg(test)]
mod smoke;

pub(super) const NAMES: [&str; 4] = [
    "pay_gl_subledger_link",
    "pay_garnishment_order",
    "pay_fssp_withholding_log",
    "pay_bank_salary_registry",
];

fn idx(name: &'static str, columns: Vec<&'static str>, unique: bool) -> IndexSpec {
    IndexSpec {
        name,
        columns,
        unique,
        where_clause: None,
    }
}

fn scoped(
    name: &'static str,
    extra: Vec<C>,
    mutability: Policy,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut columns = vec![
        col("org_id", Id),
        col("id", Id),
        col("person_id", Id),
        col("direction_id", Id),
        col("is_sensitive", Bool)
            .with_default("TRUE", "1")
            .with_check("is_sensitive"),
    ];
    columns.extend(extra);
    TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: vec!["org_id", "id"],
        mutability,
        indexes,
        rls: RlsConfig {
            direction_column: Some("direction_id"),
            sensitive_column: Some("is_sensitive"),
            ..RlsConfig::tenant()
        },
        sync_class: crate::SyncClass::infer_for_baseline(name, mutability, RlsConfig::tenant()),
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

pub(super) fn tables() -> [TableSpec; 4] {
    let mut_no_del = Policy::MutableTenant {
        allow_delete: false,
    };
    let ccy = || col("currency", Text).with_check("length(currency) = 3");
    let digest = || col("pack_sha256", Text).with_check("length(pack_sha256) = 64");
    [
        scoped(
            NAMES[0],
            vec![
                col("register_id", Id),
                col("leg_kind", Text).with_check("length(trim(leg_kind)) > 0"),
                col("journal_entry_id", Id),
                ccy(),
                col("amount_minor", Minor),
                col("created_at", Int),
            ],
            Policy::AppendOnlyWorm,
            vec![
                idx(
                    "pay_gl_subledger_link_reg_leg_uq",
                    vec!["org_id", "register_id", "leg_kind"],
                    true,
                ),
                idx(
                    "pay_gl_subledger_link_entry_idx",
                    vec!["org_id", "journal_entry_id"],
                    false,
                ),
            ],
        ),
        scoped(
            NAMES[1],
            vec![
                col("writ_number", Text).with_check("length(trim(writ_number)) > 0"),
                col("basis_ref", Text).with_check("length(trim(basis_ref)) > 0"),
                col("recipient_party_id", Id),
                col("claim_kind", Text).with_check("length(trim(claim_kind)) > 0"),
                col("priority_queue", Int).with_check("priority_queue BETWEEN 1 AND 4"),
                col("preserve_subsistence_pm", Bool).with_default("FALSE", "0"),
                opt("share_bps", Int)
                    .with_check("share_bps IS NULL OR share_bps BETWEEN 1 AND 7000"),
                opt("fixed_pm_multiple_nano", Int)
                    .with_check("fixed_pm_multiple_nano IS NULL OR fixed_pm_multiple_nano > 0"),
                ccy(),
                opt("initial_debt_minor", Minor)
                    .with_check("initial_debt_minor IS NULL OR initial_debt_minor > 0"),
                opt("remaining_debt_minor", Minor)
                    .with_check("remaining_debt_minor IS NULL OR remaining_debt_minor >= 0"),
                col("status", Text)
                    .with_default("'ACTIVE'", "'ACTIVE'")
                    .with_check("status IN ('ACTIVE','COMPLETED','REVOKED')"),
                col("created_at", Int),
                col("updated_at", Int),
            ],
            mut_no_del,
            vec![idx(
                "pay_garnishment_order_writ_uq",
                vec!["org_id", "person_id", "writ_number"],
                true,
            )],
        ),
        scoped(
            NAMES[2],
            vec![
                col("garnishment_order_id", Id),
                col("tranche_id", Id),
                col("calendar_month", Text).with_check("length(calendar_month) = 7"),
                col("income_code", Text).with_check("income_code IN ('1','2','3','4','5')"),
                ccy(),
                col("withheld_minor", Minor).with_check("withheld_minor >= 0"),
                col("over_withheld_carry_minor", Minor)
                    .with_default("0", "0")
                    .with_check("over_withheld_carry_minor >= 0"),
                digest(),
                col("basis_ref", Text).with_check("length(trim(basis_ref)) > 0"),
                col("created_at", Int),
            ],
            Policy::AppendOnlyWorm,
            vec![
                idx(
                    "pay_fssp_log_order_tranche_uq",
                    vec!["org_id", "garnishment_order_id", "tranche_id"],
                    true,
                ),
                idx(
                    "pay_fssp_log_person_month_idx",
                    vec!["org_id", "person_id", "calendar_month"],
                    false,
                ),
            ],
        ),
        scoped(
            NAMES[3],
            vec![
                col("tranche_id", Id),
                col("income_code_20", Text).with_check("income_code_20 IN ('1','2','3','4','5')"),
                ccy(),
                col("payable_minor", Minor).with_check("payable_minor >= 0"),
                col("withheld_minor", Minor)
                    .with_default("0", "0")
                    .with_check("withheld_minor >= 0"),
                opt("field_24_vzs", Text),
                opt("draft_payment_order_id", Id),
                opt("remitted_payment_order_id", Id),
                opt("remitted_on", Date),
                digest(),
                col("created_at", Int),
                col("updated_at", Int),
            ],
            mut_no_del,
            vec![idx(
                "pay_bank_salary_reg_tranche_code_uq",
                vec!["org_id", "tranche_id", "income_code_20"],
                true,
            )],
        ),
    ]
}

pub(super) fn foreign_keys(name: &str) -> &'static str {
    macro_rules! fks {
        ($($tail:literal),*) => {
            concat!(
                ",\n    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id) ON DELETE RESTRICT",
                ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT",
                $($tail),*
            )
        };
    }
    match name {
        "pay_gl_subledger_link" => fks!(
            ",\n    FOREIGN KEY (org_id, register_id) REFERENCES pay_calc_register (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, journal_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT"
        ),
        "pay_garnishment_order" => fks!(
            ",\n    FOREIGN KEY (org_id, recipient_party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT"
        ),
        "pay_fssp_withholding_log" => fks!(
            ",\n    FOREIGN KEY (org_id, garnishment_order_id) REFERENCES pay_garnishment_order (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, tranche_id) REFERENCES hr_pay_period_tranche (org_id, id) ON DELETE RESTRICT"
        ),
        "pay_bank_salary_registry" => fks!(
            ",\n    FOREIGN KEY (org_id, tranche_id) REFERENCES hr_pay_period_tranche (org_id, id) ON DELETE RESTRICT"
        ),
        _ => "",
    }
}

pub(super) fn table_checks(name: &str) -> &'static str {
    match name {
        "pay_garnishment_order" => concat!(
            ",\n    CHECK ((share_bps IS NULL) <> (fixed_pm_multiple_nano IS NULL))",
            ",\n    CHECK (priority_queue > 1 OR NOT preserve_subsistence_pm)",
            ",\n    CHECK ((initial_debt_minor IS NULL) = (remaining_debt_minor IS NULL))",
            ",\n    CHECK (remaining_debt_minor IS NULL OR (initial_debt_minor IS NOT NULL AND remaining_debt_minor <= initial_debt_minor))",
            ",\n    CHECK (status <> 'COMPLETED' OR (remaining_debt_minor IS NOT NULL AND remaining_debt_minor = 0))"
        ),
        "pay_bank_salary_registry" => concat!(
            ",\n    CHECK ((withheld_minor = 0 AND field_24_vzs IS NULL) OR (withheld_minor > 0 AND field_24_vzs IS NOT NULL))",
            ",\n    CHECK ((remitted_payment_order_id IS NULL) = (remitted_on IS NULL))"
        ),
        _ => "",
    }
}
