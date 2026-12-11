//! External payroll attendance revision evidence and personal attendance facts.
use super::*;

fn unique(name: &'static str, columns: Vec<&'static str>) -> IndexSpec {
    IndexSpec {
        name,
        columns,
        unique: true,
        where_clause: None,
    }
}

pub(super) fn tables() -> [TableSpec; 3] {
    let tenant = RlsConfig::tenant();
    let personal = RlsConfig {
        direction_column: Some("direction_id"),
        sensitive_column: Some("is_sensitive"),
        ..tenant
    };
    let inbox = TableSpec {
        schema: "public",
        name: "seam_attendance_inbox",
        columns: vec![
            col("org_id", Id),
            col("id", Id),
            col("external_batch_uuid", Text),
            col("period_month", Text).with_check("length(period_month) = 7"),
            col("half_month_scope", Text)
                .with_check("half_month_scope IN ('FIRST_HALF_1_15','FULL_MONTH')"),
            col("revision_no", Int).with_check("revision_no >= 1"),
            col("mode", Text).with_check("mode IN ('RAW_TIMESHEET_T13','SUMMARY_GL_POSTINGS')"),
            col("digest_sha256_hex", Text).with_check("length(digest_sha256_hex) = 64"),
            col("outcome", Text).with_check("outcome IN ('APPLIED','QUEUED_RETRO')"),
            opt("posting_entry_id", Id),
            opt("obligation_id", Id),
            col("received_at_utc_ms", Int),
        ],
        primary_key: vec!["org_id", "id"],
        rls: tenant,
        mutability: Policy::AppendOnlyWorm,
        indexes: vec![
            unique(
                "seam_attendance_uuid_uq",
                vec!["org_id", "external_batch_uuid"],
            ),
            unique(
                "seam_attendance_revision_uq",
                vec!["org_id", "period_month", "half_month_scope", "revision_no"],
            ),
        ],
        sync_class: crate::SyncClass::ClassALedgerWorm,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };
    let personal_columns = || {
        vec![
            col("org_id", Id),
            col("id", Id),
            col("inbox_id", Id),
            col("employment_id", Id),
            col("direction_id", Id),
            col("is_sensitive", Bool),
        ]
    };
    let mut shifts = personal_columns();
    shifts.extend([
        col("work_date", Date),
        col("revision_no", Int).with_check("revision_no >= 1"),
        col("code", Text).with_check("code IN ('Я','Н','РВ','С','ОТ','Б','К','ДО','В')"),
        col("hours_scaled_2", Int).with_check("hours_scaled_2 >= 0"),
    ]);
    let mut retro = personal_columns();
    retro.extend([
        col("affected_period_month", Text).with_check("length(affected_period_month) = 7"),
        col("trigger_revision_no", Int).with_check("trigger_revision_no >= 1"),
        col("corrected_shifts_jcs", Jcs),
        col("status", Text)
            .with_default("'PENDING_ZUP_RETRO'", "'PENDING_ZUP_RETRO'")
            .with_check("status IN ('PENDING_ZUP_RETRO','PROCESSED_IN_OPEN_PERIOD')"),
        col("created_at_utc_ms", Int),
    ]);
    [
        inbox,
        TableSpec {
            schema: "public",
            name: "pay_timesheet_t13",
            columns: shifts,
            primary_key: vec!["org_id", "id"],
            rls: personal,
            mutability: Policy::AppendOnlyWorm,
            indexes: vec![unique(
                "pay_timesheet_shift_uq",
                vec!["org_id", "employment_id", "work_date", "revision_no"],
            )],
            sync_class: crate::SyncClass::ClassALedgerWorm,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        },
        TableSpec {
            schema: "public",
            name: "pay_retro_recalc_queue",
            columns: retro,
            primary_key: vec!["org_id", "id"],
            rls: personal,
            mutability: Policy::MutableTenant {
                allow_delete: false,
            },
            indexes: vec![unique(
                "pay_retro_employee_uq",
                vec!["org_id", "inbox_id", "employment_id"],
            )],
            sync_class: crate::SyncClass::ClassBDocuments,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        },
    ]
}

pub(super) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "seam_attendance_inbox" => concat!(
            ",\n    FOREIGN KEY (org_id, posting_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, obligation_id) REFERENCES tax_obligation (org_id, id) ON DELETE RESTRICT"
        ),
        "pay_timesheet_t13" | "pay_retro_recalc_queue" => concat!(
            ",\n    FOREIGN KEY (org_id, inbox_id) REFERENCES seam_attendance_inbox (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT"
        ),
        _ => "",
    }
}
