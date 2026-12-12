//! Self-contained air-gap evidence. The target supplies all trusted keys and thresholds.
use super::{Approvals, FileCustodyPort, Result, Statement, canonicalize_jcs_bytes, hash};
use base64::{Engine as _, engine::general_purpose::STANDARD};

pub(super) async fn export(
    cas: &impl FileCustodyPort,
    statement: &Statement<'_>,
    approvals: &Approvals,
    raw: &[u8],
    candidate: &[u8],
    report: &[u8],
) -> Result<impl serde::Serialize> {
    let bytes = canonicalize_jcs_bytes(&serde_json::json!({
        "statement":statement, "approvals":approvals,
        "sourceBase64":STANDARD.encode(raw),
        "candidateJcs":std::str::from_utf8(candidate)?,
        "reportJcs":std::str::from_utf8(report)?,
    }))?;
    Ok(cas
        .put_immutable_blob(statement.org, &bytes, "application/json", &hash(&bytes))
        .await?)
}
