//! Offline structural validation. Distribution provenance is a separate qualification.
use super::{CiError, Path, fail};
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::XsdValidator;

/// Check one filing against an exact, pinned mirror filename including its suffix.
pub fn validate_filing(harness: &Path, file: &str, xml: &[u8]) -> Result<(), CiError> {
    let names = crate::statutory_vector::mirror(harness)?;
    if !names.contains(file) {
        return Err(fail("unlisted filing schema"));
    }
    let stem = file
        .strip_suffix(".xsd")
        .ok_or_else(|| fail("invalid schema suffix"))?;
    let worker =
        resolve_parser_worker_binary().ok_or_else(|| fail("aifina.parser.worker_unavailable"))?;
    let host = SandboxedParserHost::new(worker, Some(harness.join("xsd_mirror")));
    check(&host, stem, xml)
}
fn check(host: &SandboxedParserHost, stem: &str, xml: &[u8]) -> Result<(), CiError> {
    for (needle, reason) in [
        ("<!DOCTYPE", "aifina.parser.doctype_forbidden"),
        ("<!ENTITY", "aifina.parser.doctype_forbidden"),
        ("schemaLocation", "external schema reference"),
        ("SchemaLocation", "external schema reference"),
    ] {
        if xml.windows(needle.len()).any(|w| w == needle.as_bytes()) {
            return Err(fail(reason));
        }
    }
    let report = host
        .validate(xml, stem)
        .map_err(|p| fail(format!("{} {}", p.code, p.detail)))?;
    if report.schema_id != stem || report.engine != "libxml2-2.15.4-patched" {
        return Err(fail("unexpected XSD worker identity"));
    }
    if !report.valid && !report.violations.is_empty() {
        return Err(fail(format!("schema violation for {stem}")));
    }
    if !report.valid || !report.violations.is_empty() {
        return Err(fail("inconsistent validation report"));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unavailable_worker_cannot_supply_a_validation_result() {
        let host = SandboxedParserHost::new("/nonexistent/aifina-parser-worker".into(), None);
        let err = check(&host, "test", b"<root/>").expect_err("worker must exist");
        assert!(
            matches!(&err,CiError::Gate(msg) if msg.split_whitespace().next()==Some("aifina.parser.sandbox_timeout_or_killed")),
            "{err}"
        );
    }
}
