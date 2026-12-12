//! SQLite 0017 predates the SDK's strict ULID checks. Only these 13 declarations changed.
pub(super) fn current(pg: bool, artifact: &str) -> String {
    let mut expected = artifact.to_owned();
    if !pg {
        for (name, count) in [
            ("id", 4),
            ("org_id", 4),
            ("snapshot_id", 1),
            ("submission_id", 2),
            ("docflow_id", 1),
            ("demand_id", 1),
        ] {
            let old = format!("length({name}) BETWEEN 30 AND 31");
            assert_eq!(expected.matches(&old).count(), count);
            expected = expected.replace(&old, &format!(
                "{old} AND instr({name}, char(0)) = 0 AND ({name} GLOB '[a-z][a-z][a-z]_[0-7]*' OR {name} GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr({name}, -27, 1) = '_' AND substr({name}, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'"
            ));
        }
    }
    expected
}
