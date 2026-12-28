use super::*;

#[cfg(test)]
mod smoke;

pub(super) const NAMES: [&str; 3] = [
    "pay_ndfl_ledger",
    "pay_pit_deduction_ledger",
    "pay_contrib_rsv_buckets_ledger",
];

fn movement(
    name: &'static str,
    index: &'static str,
    key: &[&'static str],
    fields: Vec<C>,
) -> TableSpec {
    let mut columns = vec![
        col("org_id", Id),
        col("id", Id),
        col("person_id", Id),
        col("source_id", Id),
        col("movement_kind", Text),
        col("direction_id", Id),
        col("is_sensitive", Bool)
            .with_default("TRUE", "1")
            .with_check("is_sensitive"),
        col("currency", Text).with_check("length(currency) = 3"),
        col("delta_minor", Minor),
        col("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
    ];
    columns.extend(fields);
    let mut identity = vec!["org_id", "source_id", "movement_kind"];
    identity.extend_from_slice(key);
    TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: vec!["org_id", "id"],
        mutability: Policy::AppendOnlyWorm,
        rls: RlsConfig {
            direction_column: Some("direction_id"),
            sensitive_column: Some("is_sensitive"),
            ..RlsConfig::tenant()
        },
        indexes: vec![IndexSpec {
            name: index,
            columns: identity,
            unique: true,
            where_clause: None,
        }],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

pub(super) fn tables() -> [TableSpec; 3] {
    let kbk = || col("kbk", Text).with_check("length(kbk) = 20");
    let mut contributions = movement(
        NAMES[2],
        "pay_contrib_bucket_source_uq",
        &["bucket"],
        vec![
            col("for_period_month", Text).with_check("length(for_period_month) = 7"),
            col("bucket", Text),
            col("base_01_in_minor", Minor),
            col("base_01_over_minor", Minor),
            col("base_32_in_minor", Minor),
            col("base_32_over_minor", Minor),
            col("amount_01_in_minor", Minor),
            col("amount_01_over_minor", Minor),
            col("amount_32_in_minor", Minor),
            col("amount_32_over_minor", Minor),
            col("injury_base_minor", Minor),
            col("injury_minor", Minor),
            col("deficit_minor", Minor),
        ],
    );
    // The monthly contribution run reads each person's prior buckets for the month; without this
    // index every read scans the organization's whole contribution history.
    contributions.indexes.push(ix(
        "pay_contrib_period_person_idx",
        vec!["org_id", "for_period_month", "person_id"],
    ));
    [
        movement(
            NAMES[0],
            "pay_ndfl_source_uq",
            &["kbk"],
            vec![
                kbk(),
                col("cash_date", Date),
                col("gross_base_minor", Minor),
                col("net_base_minor", Minor),
                col("calculated_minor", Minor),
                col("withheld_minor", Minor).with_check("withheld_minor >= 0"),
                col("credit_minor", Minor).with_check("credit_minor >= 0"),
                col("ens_window", Text),
                col("notification_due", Date),
                col("payment_due", Date),
            ],
        ),
        movement(
            NAMES[1],
            "pay_pit_deduction_source_uq",
            &["kbk", "entitlement_month", "base_group"],
            vec![
                kbk(),
                col("cash_date", Date),
                col("entitlement_month", Text).with_check("length(entitlement_month) = 7"),
                col("base_group", Text),
            ],
        ),
        contributions,
    ]
}

pub(super) fn foreign_keys(name: &str) -> &'static str {
    // A cash source is the persisted tranche. A contribution source is a person/month settlement.
    if name == NAMES[2] {
        SCOPE
    } else {
        concat!(
            ",\n    FOREIGN KEY (org_id, source_id) REFERENCES hr_pay_period_tranche (org_id, id)",
            ",\n    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id)",
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id)"
        )
    }
}
const SCOPE: &str = concat!(
    ",\n    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id)",
    ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id)"
);
