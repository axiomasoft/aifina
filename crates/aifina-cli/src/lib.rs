//! Local developer command entrypoints.
#![forbid(unsafe_code)]
mod commands;
mod dev_mcp;
mod docs_resource;
mod project;
mod tools;
use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use serde_json::Value;
type Result<T> = std::result::Result<T, ProblemDetails>;
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload",e.to_string()).with_status(422).with_hint("Inspect the tool input schema and the project files, correct the reported field, and retry.")
}
/// Execute one SDK invocation from the extension project directory.
pub async fn run(argv: Vec<String>) -> Result<()> {
    if argv == ["mcp", "dev"] {
        return dev_mcp::serve().await;
    }
    let report = project::command(&argv).await?;
    println!("{}", canonicalize_jcs_string(&report).map_err(invalid)?);
    Ok(())
}
fn parse(raw: &str) -> Result<Value> {
    aifina_core::scan_json_strict(raw.as_bytes()).map_err(invalid)?;
    serde_json::from_str(raw).map_err(invalid)
}
