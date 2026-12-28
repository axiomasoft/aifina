use super::{retro::table, *};
#[cfg(test)]
mod smoke;

pub(super) const NAMES: [&str; 5] = [
    "hr_leave_working_year_ledger",
    "pay_sedo_eln_case",
    "pay_sedo_message_log",
    "pay_vacation_reserve_9601_snap",
    "pay_earnings_posting",
];

pub(super) fn tables() -> [TableSpec; 5] {
    let person = || col("person_id", Id);
    let source = || col("source_id", Id);
    let by_year = vec!["org_id", "employment_id", "year_start", "source_id"];
    let by_revision = vec!["org_id", "employment_id", "period_month", "revision"];
    let year = table(
        NAMES[0],
        vec![
            person(),
            source(),
            col("year_start", Date),
            col("year_end", Date).with_check("year_end > year_start"),
            col("earned_days_milli", Int),
            col("used_days_milli", Int),
        ],
        false,
        Some(("hr_leave_working_year_source_uq", by_year)),
    );
    let external = |name| vec!["org_id", name];
    let mut case = table(
        NAMES[1],
        vec![
            person(),
            col("external_eln_id", Text),
            col("status", Text),
            col("certified", Bool),
            col("awaiting_earnings", Bool),
            col("revision", Int).with_check("revision > 0"),
            opt("deadline", Date),
        ],
        true,
        Some(("pay_eln_external_uq", external("external_eln_id"))),
    );
    case.indexes.push(IndexSpec {
        name: "pay_sedo_case_scope_uq",
        columns: vec!["org_id", "id", "employment_id", "direction_id"],
        unique: true,
        where_clause: None,
    });
    let log = table(
        NAMES[2],
        vec![
            col("case_id", Id),
            col("external_message_id", Text),
            col("message_type", Text),
            col("digest", Text).with_check("length(digest)=64"),
            col("received_at", Int),
            col("custody_ref", Text),
            opt("effect_key", Id),
        ],
        false,
        Some(("pay_message_uq", external("external_message_id"))),
    );
    let reserve = table(
        NAMES[3],
        vec![
            person(),
            source(),
            col("period_month", Text).with_check("length(period_month)=7"),
            col("revision", Int).with_check("revision > 0"),
            col("currency", Text).with_check("length(currency)=3"),
            col("current_bu_minor", Minor),
            col("current_nu_minor", Minor),
            col("target_bu_minor", Minor),
            col("target_nu_minor", Minor),
            col("pack_sha256", Text).with_check("length(pack_sha256)=64"),
        ],
        false,
        Some(("pay_reserve_revision_uq", by_revision)),
    );
    // The source is the primary key, independent of transport receipt lifetime.
    let posting = table(
        NAMES[4],
        vec![
            person(),
            col("source_sha256", Text).with_check("length(source_sha256)=64"),
            col("result_jcs", Jcs),
        ],
        false,
        None,
    );
    [year, case, log, reserve, posting]
}

pub(super) fn foreign_keys(name: &str) -> &'static str {
    if name == NAMES[2] {
        ",\n    FOREIGN KEY (org_id, case_id, employment_id, direction_id) REFERENCES pay_sedo_eln_case (org_id, id, employment_id, direction_id)"
    } else {
        concat!(
            ",\n    FOREIGN KEY (org_id, employment_id, person_id) REFERENCES hr_employment (org_id, id, person_id)",
            ",\n    FOREIGN KEY (org_id, direction_id) REFERENCES ref_direction (org_id, id)"
        )
    }
}
