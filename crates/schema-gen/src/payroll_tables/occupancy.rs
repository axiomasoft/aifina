use super::*;

pub(super) fn table(rls: RlsConfig) -> TableSpec {
    TableSpec {
        schema: "public",
        name: "hr_position_occupancy",
        columns: vec![
            col("org_id", Id),
            col("id", Id).with_check("substr(id, 1, 4) = 'occ_'"),
            col("employment_id", Id),
            col("staffing_slot_id", Id),
            col("direction_id", Id),
            col("valid_from", Date),
            opt("valid_to", Date),
            col("fte_fraction_bps", Int).with_check("fte_fraction_bps BETWEEN 0 AND 10000"),
            col("recorded_at", Int),
            opt("superseded_by_id", Id),
            opt("superseded_at", Int),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::TemporalSupersedeOnly {
            scope_key_col: "employment_id,staffing_slot_id",
            valid_from_col: "valid_from",
            valid_to_col: "valid_to",
        },
        rls,
        indexes: vec![
            IndexSpec {
                name: "hr_occupancy_employment_idx",
                columns: vec!["org_id", "employment_id"],
                unique: false,
                where_clause: None,
            },
            IndexSpec {
                name: "hr_occupancy_slot_start_idx",
                columns: vec!["org_id", "staffing_slot_id", "valid_from"],
                unique: false,
                where_clause: Some("superseded_by_id IS NULL"),
            },
        ],
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

pub(super) const FOREIGN_KEYS: &str = concat!(
    ",\n    FOREIGN KEY (org_id, employment_id) REFERENCES hr_employment (org_id, id)",
    ",\n    FOREIGN KEY (org_id, staffing_slot_id) REFERENCES hr_staffing_slot (org_id, id)",
);
