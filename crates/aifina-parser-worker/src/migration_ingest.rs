//! Host-side intake. The transport carries only references to org-owned immutable originals.
use crate::{NORMALIZE_MIGRATION, NormalizeMigration};
use aifina_core::{OrgId, ProblemDetails, TenantCtx};
use aifina_migration::ingest::staging::{Document, Intake, Prepared, Projection, Source};
use aifina_parser_sandbox::{
    MAX_IPC_FRAME_BYTES, SandboxedParserHost, WorkerRequest, extract_worker_payload,
    resolve_parser_worker_binary,
};
use aifina_ports::{CustodyBlobRef, FileCustodyPort, SandboxQuota};
use sha2::{Digest, Sha256};

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

async fn original(
    custody: &dyn FileCustodyPort,
    org: &OrgId,
    blob: &CustodyBlobRef,
    limit: usize,
) -> Result<Vec<u8>, ProblemDetails> {
    let digest = blob
        .0
        .strip_prefix("vault://sha256/")
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
        .ok_or_else(|| invalid("invalid custody reference"))?;
    let bytes = custody
        .get_blob_stream(org, blob, Some(0), Some(limit as u64))
        .await?;
    if bytes.is_empty() || bytes.len() > limit || hex::encode(Sha256::digest(&bytes)) != digest {
        return Err(invalid("invalid size or digest of custody original"));
    }
    Ok(bytes)
}

/// Reads verified custody bytes before starting a fresh worker. Fails before staging on either error.
pub async fn prepare(
    custody: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    payload: &str,
) -> Result<Prepared, ProblemDetails> {
    let intake: Intake = serde_json::from_str(payload).map_err(invalid)?;
    if intake.workbook_ref.is_some() && intake.source != Source::ZeroEpf {
        return Err(invalid("separate workbook requires zero_epf"));
    }
    let bytes = original(custody, &ctx.org_id, &intake.blob_ref, MAX_IPC_FRAME_BYTES).await?;
    let workbook = match &intake.workbook_ref {
        Some(blob) => Some(original(custody, &ctx.org_id, blob, MAX_IPC_FRAME_BYTES).await?),
        None => None,
    };
    let worker = resolve_parser_worker_binary().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "parser worker unavailable",
        )
        .with_status(503)
    })?;
    let org = ctx.org_id.as_prefixed().clone();
    let topology = intake.topology;
    let host = SandboxedParserHost::new(worker, None);
    let source = intake.source;
    let projection = tokio::task::spawn_blocking(move || {
        let run = |document, body: &[u8]| -> Result<Projection, ProblemDetails> {
            let params = NormalizeMigration {
                org: org.clone(),
                document,
                topology,
            };
            let request = WorkerRequest::Extension {
                kind: NORMALIZE_MIGRATION.to_owned(),
                params: serde_json::to_value(params).map_err(invalid)?,
            };
            let outcome = host.execute_raw(&SandboxQuota::default_afmig(), &request, body)?;
            serde_json::from_value(extract_worker_payload(outcome)?).map_err(invalid)
        };
        if let Some(sheet) = workbook {
            let mut projection = run(Document::Source(Source::EnterpriseData), &bytes)?;
            projection.append(run(Document::Workbook, &sheet)?);
            Ok(projection)
        } else {
            run(Document::Source(source), &bytes)
        }
    })
    .await
    .map_err(|_| invalid("worker interrupted"))??;
    Ok(Prepared { intake, projection })
}
