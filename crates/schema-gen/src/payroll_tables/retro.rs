use super::*;

pub(super) const NAMES: [&str; 5] = [
    "pay_revision_result",
    "pay_time_claim_day",
    "pay_retro_advance_balance",
    "pay_employee_kedo_consent",
    "hr_pay_period_tranche",
];

pub(super) fn table(
    name: &'static str,
    extra: Vec<C>,
    mutable: bool,
    key: Option<(&'static str, Vec<&'static str>)>,
) -> TableSpec {
    let mut columns = vec![
        col("org_id", Id),
        col("id", Id),
        col("employment_id", Id),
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
        mutability: if mutable {
            Policy::MutableTenant {
                allow_delete: false,
            }
        } else {
            Policy::AppendOnlyWorm
        },
        rls: RlsConfig {
            direction_column: Some("direction_id"),
            sensitive_column: Some("is_sensitive"),
            ..RlsConfig::tenant()
        },
        indexes: key
            .into_iter()
            .map(|(name, columns)| IndexSpec {
                name,
                columns,
                unique: true,
                where_clause: None,
            })
            .collect(),
        sync_class: if mutable {
            crate::SyncClass::ClassBDocuments
        } else {
            crate::SyncClass::ClassALedgerWorm
        },
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

pub(super) fn tables() -> [TableSpec; 5] {
    let digest = |name| {
        col(name, Text).with_check(if name == "pack_sha256" {
            "length(pack_sha256)=64"
        } else {
            "length(request_sha256)=64"
        })
    };
    [
        table(
            NAMES[0],
            vec![
                digest("request_sha256"),
                digest("pack_sha256"),
                col("result_jcs", Jcs),
            ],
            false,
            None,
        ),
        table(
            NAMES[1],
            vec![
                col("work_date", Date),
                col("revision_id", Id),
                col("intervals_jcs", Jcs),
            ],
            true,
            Some((
                "pay_claim_day_uq",
                vec!["org_id", "employment_id", "work_date"],
            )),
        ),
        table(
            NAMES[2],
            vec![
                col("ground_id", Id),
                col("currency", Text),
                col("balance_minor", Minor).with_check("balance_minor >= 0"),
            ],
            true,
            Some((
                "pay_retro_balance_uq",
                vec!["org_id", "employment_id", "ground_id", "currency"],
            )),
        ),
        table(
            NAMES[3],
            vec![
                col("person_id", Id),
                col("ground_id", Id),
                col("kind", Text),
                col("verified", Bool),
                col("revoked", Bool),
                col("valid_from", Date),
                col("valid_to", Date).with_check("valid_to >= valid_from"),
                col("currency", Text),
                col("authorized_minor", Minor),
                col("used_minor", Minor)
                    .with_default("0", "0")
                    .with_check("used_minor BETWEEN 0 AND authorized_minor"),
            ],
            true,
            None,
        ),
        table(
            NAMES[4],
            vec![
                col("kind", Text).with_check("kind IN ('ADVANCE_H1','FINAL_H2','INTER_CYCLE')"),
                col("accrual_month", Text),
                col("cash_date", Date),
                col("currency", Text),
                col("actual_minor", Minor),
                col("net_minor", Minor),
                col("offset_minor", Minor),
                opt("ground_id", Id),
                opt("consent_id", Id),
                opt("posted_entry_id", Id),
                col("cash_bases_jcs", Jcs),
                col("carry_jcs", Jcs),
                digest("request_sha256"),
                digest("pack_sha256"),
                col("result_jcs", Jcs),
                col("created_at", Int),
            ],
            false,
            None,
        ),
    ]
}

pub(super) fn foreign_keys(name: &str) -> &'static str {
    macro_rules! scoped {
        ($($tail:literal),*) => { concat!(
            ",\n    FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id)",
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id)", $($tail),*) }
    }
    match name {
        "pay_revision_result" => scoped!(
            ",\n    FOREIGN KEY (org_id, id) REFERENCES pay_retro_recalc_queue (org_id, id)"
        ),
        "pay_time_claim_day" => scoped!(
            ",\n    FOREIGN KEY (org_id, revision_id) REFERENCES pay_retro_recalc_queue (org_id, id)"
        ),
        "pay_retro_advance_balance" => scoped!(
            ",\n    FOREIGN KEY (org_id, ground_id) REFERENCES pay_retro_recalc_queue (org_id, id)"
        ),
        "pay_employee_kedo_consent" => scoped!(
            ",\n    FOREIGN KEY (org_id, employment_id, person_id) REFERENCES hr_employment (org_id, id, person_id)",
            ",\n    FOREIGN KEY (org_id, ground_id) REFERENCES pay_retro_recalc_queue (org_id, id)"
        ),
        "hr_pay_period_tranche" => scoped!(
            ",\n    FOREIGN KEY (org_id, ground_id) REFERENCES pay_retro_recalc_queue (org_id, id)",
            ",\n    FOREIGN KEY (org_id, consent_id) REFERENCES pay_employee_kedo_consent (org_id, id)",
            ",\n    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry (org_id, id)"
        ),
        _ => "",
    }
}
