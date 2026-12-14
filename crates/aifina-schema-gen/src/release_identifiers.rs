//! Translate only historical length-only ULID declarations. Keep every other byte,
//! including additional prefix checks and any already strict declaration.
/// Build an expected test fixture, asserting the exact number of old checks.
pub fn strict(sql: &str, expected: usize) -> String {
    let mut result = String::with_capacity(sql.len());
    let mut changed = 0;
    for line in sql.split_inclusive('\n') {
        if let Some((name, _)) = line
            .strip_prefix("    ")
            .and_then(|l| l.split_once(" TEXT "))
            && line.contains(" BETWEEN 30 AND 31")
        {
            let old = format!("length({name}) BETWEEN 30 AND 31");
            if line.contains(&old) && !line.contains(&format!("{old} AND instr(")) {
                let current = format!(
                    "{old} AND instr({name}, char(0)) = 0 AND ({name} GLOB '[a-z][a-z][a-z]_[0-7]*' OR {name} GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr({name}, -27, 1) = '_' AND substr({name}, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'"
                );
                result.push_str(&line.replacen(&old, &current, 1));
                changed += 1;
                continue;
            }
        }
        result.push_str(line);
    }
    assert_eq!(changed, expected, "unexpected historical ULID declarations");
    result
}
