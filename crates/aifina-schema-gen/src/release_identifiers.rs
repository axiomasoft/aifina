//! Lexical ULID checks introduced by the SDK after the first SQLite releases.
use crate::SchemaGenError;

fn lexical(name: &str) -> String {
    format!(
        "length({name}) BETWEEN 30 AND 31 AND instr({name}, char(0)) = 0 AND ({name} GLOB '[a-z][a-z][a-z]_[0-7]*' OR {name} GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr({name}, -27, 1) = '_' AND substr({name}, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'"
    )
}

/// Reproduce length checks only for columns shipped before lexical validation.
/// The bank refresh, payment and acquiring additions already used the new SDK.
pub(crate) fn published(sql: &str, expected: usize) -> Result<String, SchemaGenError> {
    let mut table = "";
    let mut result = String::with_capacity(sql.len());
    let mut changed = 0;
    for line in sql.split_inclusive('\n') {
        if let Some((name, _)) = line
            .strip_prefix("CREATE TABLE IF NOT EXISTS ")
            .and_then(|s| s.split_once(' '))
        {
            table = name;
        }
        if let Some((name, _)) = line
            .strip_prefix("    ")
            .and_then(|s| s.split_once(" TEXT "))
            && line.contains(" BETWEEN 30 AND 31 AND instr(")
            && !matches!(
                table,
                "bnk_payment_order_58n"
                    | "bnk_acquiring_batch"
                    | "bnk_acquiring_receipt"
                    | "bnk_acquiring_slip"
            )
            && (table, name) != ("bnk_connection", "refresh_job_id")
        {
            let check = lexical(name);
            if line.contains(&check) {
                result.push_str(&line.replacen(
                    &check,
                    &format!("length({name}) BETWEEN 30 AND 31"),
                    1,
                ));
                changed += 1;
                continue;
            }
        }
        result.push_str(line);
    }
    if changed != expected {
        return Err(SchemaGenError::InvalidTableSpec {
            table: "SQLite release".into(),
            detail: format!("expected {expected} historical ULID checks, found {changed}"),
        });
    }
    Ok(result)
}

/// Build an expected test fixture, asserting the exact number of old checks.
#[cfg(any(test, feature = "test-hooks"))]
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
                result.push_str(&line.replacen(&old, &lexical(name), 1));
                changed += 1;
                continue;
            }
        }
        result.push_str(line);
    }
    assert_eq!(changed, expected, "unexpected historical ULID declarations");
    result
}
