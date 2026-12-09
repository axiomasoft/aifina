//! One isolated Studio SDK check, shared by both qualification commands.
use super::{Result, TASK_ID, digest, execute, invalid, parse_json};
use aifina_ci::CiError;
use aifina_studio::adapters::yaml_loader;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const FIXTURES: &str = "crates/aifina-rs/crates/aifina-qualification/fixtures";
const FORM: &str = "studio/page.aifina.yaml";
const FORM_HASH: &str = "d65ebccd013669435b935a0b31de02d200fe71418b72d875236e2f7bf777e8a7";
const REVISION: &str = "cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N8";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SdkCheck {
    files: BTreeMap<String, String>,
    digest: String,
}

#[derive(Serialize)]
pub(crate) struct Report {
    task_id: &'static str,
    attempt_count: u32,
    result: SdkCheck,
    schema_id: String,
    revision_id: String,
    component: String,
    bind: String,
}

pub(crate) fn run(root: &Path) -> Result<Report> {
    let project = tempfile::tempdir()?;
    let form = project.path().join(FORM);
    fs::create_dir(project.path().join("studio"))?;
    fs::copy(root.join(FIXTURES).join(FORM), &form)?;
    let output = execute(
        Command::new("aifina")
            .args(["check", "--json"])
            .current_dir(project.path()),
        CiError::Gate,
    )?;
    check(&form, &output)
}

fn check(form: &Path, output: &[u8]) -> Result<Report> {
    let result: SdkCheck = parse_json(output)?;
    let expected = BTreeMap::from([(FORM.to_owned(), FORM_HASH.to_owned())]);
    if result.files != expected || result.digest != digest(&expected)? {
        return Err(invalid(
            "aifina check returned the wrong file map or digest",
        ));
    }
    let rendered = yaml_loader::load_file(form).map_err(invalid)?;
    let page: Value = parse_json(&rendered.jcs)?;
    let field = &page["root"]["children"][0]["children"][0];
    let required = |value: &Value, key: &str, expected: &str| {
        value[key]
            .as_str()
            .filter(|s| *s == expected)
            .map(str::to_owned)
            .ok_or_else(|| invalid(format!("Studio smoke requires {key}={expected}")))
    };
    Ok(Report {
        task_id: TASK_ID,
        attempt_count: 1,
        result,
        schema_id: required(&page, "schemaId", "extension.page")?,
        revision_id: required(&page, "revisionId", REVISION)?,
        component: required(field, "component", "AfField")?,
        bind: required(field, "bind", "/name")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::canonicalize_jcs_bytes;
    use serde_json::json;

    fn sdk_output() -> Result<Vec<u8>> {
        let files = BTreeMap::from([(FORM, FORM_HASH)]);
        canonicalize_jcs_bytes(&json!({"files":files,"digest":digest(&files)?})).map_err(invalid)
    }

    #[test]
    fn studio_result_round_trips_as_canonical_evidence() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(FORM);
        let report = check(&path, &sdk_output()?)?;
        let bytes = canonicalize_jcs_bytes(&report).map_err(invalid)?;
        let parsed: Value = parse_json(&bytes)?;
        assert_eq!(parsed["result"]["files"][FORM], FORM_HASH);
        assert_eq!(parsed["bind"], "/name");
        assert_eq!(parsed["attempt_count"], 1);
        assert_eq!(bytes, canonicalize_jcs_bytes(&parsed).map_err(invalid)?);
        assert_eq!(digest(&parsed)?, digest(&report)?);
        Ok(())
    }

    #[test]
    fn rejects_wrong_or_missing_sdk_observations() -> Result<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(FORM);
        for bytes in [
            b"".as_slice(),
            br#"{}"#,
            br#"{"digest":"a","digest":"b","files":{}}"#,
        ] {
            assert!(check(&path, bytes).is_err());
        }
        let source: Value = parse_json(&sdk_output()?)?;
        for (key, wrong) in [
            ("files", json!({})),
            ("files", json!({"page.aifina.yaml":FORM_HASH})),
            ("files", json!({FORM:"wrong"})),
            ("files", json!({FORM:FORM_HASH,"extra":"entry"})),
            ("digest", json!("wrong")),
        ] {
            let mut input = source.clone();
            input[key] = wrong;
            assert!(check(&path, &canonicalize_jcs_bytes(&input).map_err(invalid)?).is_err());
        }
        Ok(())
    }

    #[test]
    fn rejects_changed_schema_revision_and_field_binding() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(FORM);
        fs::create_dir(dir.path().join("studio"))?;
        let source = include_str!("../fixtures/studio/page.aifina.yaml");
        for (from, to) in [
            ("extension.page", "other.page"),
            (REVISION, "invalid"),
            ("/name", "/other"),
        ] {
            fs::write(&path, source.replace(from, to))?;
            assert!(check(&path, &sdk_output()?).is_err());
        }
        Ok(())
    }
}
