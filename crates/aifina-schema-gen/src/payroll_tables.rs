//! Single-source PG 19 & SQLite STRICT table definitions for `M1 HR Lite` (`configs/payroll`)
//! designed for zero `ALTER TABLE` upgrades when activating full ZUP in Phase 11 (`DDL 04 §5`).

use crate::{
    ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy as Policy, RlsConfig, TableSpec,
    dual_db_ddl_generator::{ix, opt, req as col},
};
use T::{
    BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, DigestBlob as Blob,
    MoneyMinorI64 as Minor, PrefixedUlid as Id, SignedJcsText as Jcs, UnixEpochMsI64 as Int,
};

mod attendance;
#[cfg(test)]
mod attendance_smoke;
mod benefits;
mod evidence;
mod occupancy;
#[cfg(test)]
mod occupancy_smoke;
mod reporting;
mod retro;
#[cfg(test)]
mod retro_smoke;
mod settlement;
mod statutory;

/// Returns the HR and payroll tables in FK topological order.
#[must_use]
pub fn new_tables() -> Vec<TableSpec> {
    let mut_no_del = Policy::MutableTenant {
        allow_delete: false,
    };

    let pii_vault = TableSpec {
        schema: "public",
        name: "hr_pii_vault",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("subject_id", Id),
            col("snils_hmac_sha256_hex", Text).with_check("length(snils_hmac_sha256_hex) = 64"),
            opt("inn_hmac_sha256_hex", Text)
                .with_check("inn_hmac_sha256_hex IS NULL OR length(inn_hmac_sha256_hex) = 64"),
            opt("operational_pii_ciphertext", Blob),
            col("statutory_archive_ciphertext", Blob),
            col("archive_lock_state", Text)
                .with_default("'ACTIVE_HR'", "'ACTIVE_HR'")
                .with_check(
                    "archive_lock_state IN ('ACTIVE_HR','ARCHIVED_LOCKED_125FZ_50Y','ARCHIVED_LOCKED_125FZ_75Y')",
                ),
            col("updated_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: mut_no_del,
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "hr_pii_vault_snils_uq",
            columns: vec!["org_id", "snils_hmac_sha256_hex"],
            unique: true,
            where_clause: None,
        }],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let person = TableSpec {
        schema: "public",
        name: "hr_person",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("hr_pii_vault_id", Id),
            col("snils_blind_idx", Text).with_check("length(snils_blind_idx) = 64"),
            opt("inn_blind_idx", Text)
                .with_check("inn_blind_idx IS NULL OR length(inn_blind_idx) = 64"),
            col("tax_residency_kind", Text)
                .with_default("'RESIDENT_RF'", "'RESIDENT_RF'")
                .with_check(
                    "tax_residency_kind IN ('RESIDENT_RF','NONRES_EAEU_PRIV','NONRES_REMOTE_TD','NONRES_VKS','NONRES_FLAT30','FOREIGN_AGENT_30')",
                ),
            col("is_eio_director", Bool).with_default("FALSE", "0"),
            col("children_deduction_spec_jcs", Jcs).with_default("'[]'", "'[]'"),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: mut_no_del,
        rls: RlsConfig::tenant(),
        indexes: vec![
            IndexSpec {
                name: "hr_person_vault_uq",
                columns: vec!["org_id", "hr_pii_vault_id"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "hr_person_snils_uq",
                columns: vec!["org_id", "snils_blind_idx"],
                unique: true,
                where_clause: None,
            },
            IndexSpec {
                name: "hr_person_inn_dedup_uq",
                columns: vec!["org_id", "inn_blind_idx"],
                unique: true,
                where_clause: Some("inn_blind_idx IS NOT NULL"),
            },
            ix("hr_person_created_idx", vec!["org_id", "created_at", "id"]),
        ],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let mut dir_rls = RlsConfig::tenant();
    dir_rls.direction_column = Some("direction_id");

    let slot = TableSpec {
        schema: "public",
        name: "hr_staffing_slot",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("direction_id", Id),
            col("position_title", Text).with_check("length(trim(position_title)) > 0"),
            col("okz_code_5", Text).with_check("length(okz_code_5) = 5"),
            col("sout_hazard_class", Text)
                .with_default("'CLASS_2_PERMISSIBLE'", "'CLASS_2_PERMISSIBLE'")
                .with_check(
                    "sout_hazard_class IN ('CLASS_1_OPTIMAL','CLASS_2_PERMISSIBLE','CLASS_3_1','CLASS_3_2','CLASS_3_3','CLASS_3_4','CLASS_4_DANGEROUS')",
                ),
            col("fte_limit_bps", Int).with_check("fte_limit_bps > 0"),
            col("base_salary_minor", Minor).with_check("base_salary_minor >= 0"),
            col("is_active", Bool).with_default("TRUE", "1"),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: mut_no_del,
        rls: dir_rls,
        indexes: vec![],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let employment = TableSpec {
        schema: "public",
        name: "hr_employment",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("person_id", Id),
            opt("staffing_slot_id", Id),
            col("direction_id", Id),
            col("employment_kind", Text).with_check(
                "employment_kind IN ('PRIMARY_TD','INTERNAL_CONCURRENT','EXTERNAL_CONCURRENT','GPH_SERVICE','NPD_SELF_EMPLOYED','EIO_NO_CONTRACT')",
            ),
            col("fte_fraction_bps", Int)
                .with_default("10000", "10000")
                .with_check("fte_fraction_bps BETWEEN 0 AND 10000"),
            col("rk_statutory_bps", Int).with_default("10000", "10000"),
            col("sn_statutory_bps", Int).with_default("0", "0"),
            col("is_executive_secret", Bool).with_default("FALSE", "0"),
            col("hired_on", Date),
            opt("terminated_on", Date),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: mut_no_del,
        rls: dir_rls,
        indexes: vec![
            IndexSpec {
                name: "hr_employment_org_id_person_uq",
                columns: vec!["org_id", "id", "person_id"],
                unique: true,
                where_clause: None,
            },
            ix("hr_employment_hired_idx", vec!["org_id", "hired_on", "id"]),
            ix(
                "hr_employment_person_hired_idx",
                vec!["org_id", "person_id", "hired_on", "id"],
            ),
        ],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let efs1 = TableSpec {
        schema: "public",
        name: "hr_efs1_outbox",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("employment_id", Id),
            col("signed_event_id", Text).with_check("length(trim(signed_event_id)) > 0"),
            col("event_code", Text).with_check(
                "event_code IN ('HIRE','TERMINATION','TRANSFER','SUSPEND','RESUME','GPH_START','GPH_END','ETK_CHOICE')",
            ),
            col("gph_trauma_insured", Bool).with_default("FALSE", "0"),
            col("event_date", Date),
            col("statutory_deadline_ts", Int),
            col("status", Text)
                .with_default("'QUEUED'", "'QUEUED'")
                .with_check("status IN ('QUEUED','SIGNED_SENT','ACCEPTED_SFR','REJECTED')"),
            opt("xml_vaulter_ref", Text),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: mut_no_del,
        rls: RlsConfig::tenant(),
        indexes: vec![
            IndexSpec {
                name: "hr_efs1_signed_event_uq",
                columns: vec!["org_id", "signed_event_id", "employment_id", "event_code"],
                unique: true,
                where_clause: None,
            },
            ix("hr_efs1_created_idx", vec!["org_id", "created_at", "id"]),
            ix(
                "hr_efs1_employment_created_idx",
                vec!["org_id", "employment_id", "created_at", "id"],
            ),
        ],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let mut pay_rls = RlsConfig::tenant();
    pay_rls.direction_column = Some("direction_id");
    pay_rls.sensitive_column = Some("is_sensitive_entry");

    let register = TableSpec {
        schema: "public",
        name: "pay_calc_register",
        columns: vec![
            col("id", Id),
            col("org_id", Id),
            col("person_id", Id),
            col("employment_id", Id),
            opt("direction_id", Id),
            col("in_period_month", Text).with_check("length(in_period_month) = 7"),
            col("for_period_month", Text).with_check("length(for_period_month) = 7"),
            col("for_start_date", Date),
            col("for_end_date", Date),
            col("component_class", Text)
                .with_default("'TIME_BASED'", "'TIME_BASED'")
                .with_check("component_class IN ('TIME_BASED','LUMP_SUM','DEDUCTION')"),
            col("component_code", Text),
            col("priority_band", Int),
            col("pit_income_code", Text),
            col("pit_base_group", Text).with_check(
                "pit_base_group IN ('RES_MAIN_5STEP','RES_RKSN_2STEP','RES_DIV_2STEP','NONRES_PRIV_5STEP','NONRES_30','EXEMPT')",
            ),
            col("is_retro_delta", Bool).with_default("FALSE", "0"),
            opt("retro_reason", Text).with_check(
                "retro_reason IS NULL OR retro_reason IN ('ERROR_CORRECTION','RECALC_CURRENT')",
            ),
            col("is_superseded", Bool).with_default("FALSE", "0"),
            opt("displaces_entry_id", Id),
            col("worked_days_milli", Int).with_default("0", "0"),
            col("amount_minor", Minor),
            col("is_sensitive_entry", Bool).with_default("TRUE", "1"),
            opt("source_import_key", Text),
            opt("source_import_digest", Text),
            opt("posted_entry_id", Id),
            col("created_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: mut_no_del,
        rls: pay_rls,
        indexes: vec![
            IndexSpec {
                name: "pay_calc_displace_uq",
                columns: vec!["org_id", "displaces_entry_id", "in_period_month"],
                unique: true,
                where_clause: Some("displaces_entry_id IS NOT NULL"),
            },
            IndexSpec {
                name: "pay_calc_import_key_uq",
                columns: vec!["org_id", "source_import_key"],
                unique: true,
                where_clause: Some("source_import_key IS NOT NULL"),
            },
            IndexSpec {
                name: "pay_calc_person_periods_idx",
                columns: vec!["org_id", "person_id", "in_period_month", "for_period_month"],
                unique: false,
                where_clause: None,
            },
            ix("pay_calc_created_idx", vec!["org_id", "created_at", "id"]),
            ix(
                "pay_calc_month_created_idx",
                vec!["org_id", "in_period_month", "created_at", "id"],
            ),
        ],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };

    let mut tables = vec![
        pii_vault,
        person,
        slot,
        employment,
        occupancy::table(dir_rls),
        efs1,
        register,
        evidence::delivery_claim(),
        evidence::npd_receipt(),
    ];
    tables.extend(attendance::tables());
    tables.extend(retro::tables());
    tables.extend(benefits::tables());
    tables.extend(statutory::tables());
    tables.extend(settlement::tables());
    tables.extend(reporting::tables());
    tables
}

pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    specs.extend(new_tables());
}

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "hr_person" => {
            ",\n    FOREIGN KEY (org_id, hr_pii_vault_id) REFERENCES hr_pii_vault (org_id, id) ON DELETE RESTRICT"
        }
        "hr_staffing_slot" => {
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT"
        }
        "hr_employment" => concat!(
            ",\n    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, staffing_slot_id) REFERENCES hr_staffing_slot (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id) ON DELETE RESTRICT"
        ),
        "hr_position_occupancy" => occupancy::FOREIGN_KEYS,
        "hr_efs1_outbox" => {
            ",\n    FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id) ON DELETE RESTRICT"
        }
        "hr_efs1_delivery_claim" => {
            ",\n    FOREIGN KEY (org_id, id) REFERENCES hr_efs1_outbox (org_id, id) ON DELETE RESTRICT"
        }
        "pay_npd_receipt" => {
            ",\n    FOREIGN KEY (org_id, consumed_by_register_id) REFERENCES pay_calc_register (org_id, id) ON DELETE RESTRICT"
        }
        "pay_calc_register" => concat!(
            ",\n    FOREIGN KEY (org_id, person_id) REFERENCES hr_person (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, employment_id, person_id) REFERENCES hr_employment (org_id, id, person_id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, displaces_entry_id) REFERENCES pay_calc_register (org_id, id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, posted_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT"
        ),
        name if reporting::NAMES.contains(&name) => reporting::foreign_keys(name),
        name if settlement::NAMES.contains(&name) => settlement::foreign_keys(name),
        name if statutory::NAMES.contains(&name) => statutory::foreign_keys(name),
        name if benefits::NAMES.contains(&name) => benefits::foreign_keys(name),
        name if retro::NAMES.contains(&name) => retro::foreign_keys(name),
        _ => attendance::foreign_keys(table),
    }
}

pub(crate) fn table_checks(table: &str) -> &'static str {
    match table {
        "pay_calc_register" => ",\n    CHECK (for_start_date <= for_end_date)",
        "seam_attendance_inbox" | "pay_retro_recalc_queue" => {
            ",\n    CHECK (substr(id, 1, 4) = 'ext_')"
        }
        name if reporting::NAMES.contains(&name) => reporting::table_checks(name),
        name if settlement::NAMES.contains(&name) => settlement::table_checks(name),
        _ => "",
    }
}

/// Ordered PostgreSQL 19 payroll guard SQL.
pub const PG_GUARDS: &str = concat!(
    include_str!("../sql/pg/payroll/employment_guards.sql"),
    "\n",
    include_str!("../sql/pg/payroll/register_guards.sql"),
    "\n",
);

/// Ordered SQLite STRICT payroll guard SQL.
pub const SQLITE_GUARDS: &str = concat!(
    include_str!("../sql/sqlite/payroll/employment_guards.sql"),
    "\n",
    include_str!("../sql/sqlite/payroll/register_guards.sql"),
    "\n",
);

/// Returns true iff `name` is an HR or payroll table.
#[must_use]
pub fn is_payroll_table(name: &str) -> bool {
    if retro::NAMES.contains(&name)
        || benefits::NAMES.contains(&name)
        || statutory::NAMES.contains(&name)
        || settlement::NAMES.contains(&name)
        || reporting::NAMES.contains(&name)
    {
        return true;
    }
    matches!(
        name,
        "hr_pii_vault"
            | "hr_person"
            | "hr_staffing_slot"
            | "hr_employment"
            | "hr_position_occupancy"
            | "hr_efs1_outbox"
            | "pay_calc_register"
            | "hr_efs1_delivery_claim"
            | "pay_npd_receipt"
            | "seam_attendance_inbox"
            | "pay_timesheet_t13"
            | "pay_retro_recalc_queue"
    )
}
