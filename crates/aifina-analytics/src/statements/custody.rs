use super::{Generate, digest, invalid};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CustodyBlobRef, CustodyHoldMode, FileCustodyPort};

pub(super) async fn attachments(
    port: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    req: &Generate,
) -> Result<(), ProblemDetails> {
    for sha in std::iter::once(&req.notes_sha256).chain(req.audit_sha256.iter()) {
        if sha.len() != 64
            || !sha
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("invalid attachment digest"));
        }
        let blob = CustodyBlobRef(format!("vault://sha256/{sha}"));
        if port
            .get_blob_stream(&ctx.org_id, &blob, Some(0), Some(4))
            .await?
            != b"%PDF-"
        {
            return Err(invalid("statement attachment must be a PDF"));
        }
        hold(port, ctx, sha).await?;
    }
    Ok(())
}

async fn hold(
    port: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    sha: &str,
) -> Result<(), ProblemDetails> {
    let blob = CustodyBlobRef(format!("vault://sha256/{sha}"));
    let verdict = port.verify_custody_integrity(&ctx.org_id, &blob).await?;
    if !verdict.intact || verdict.actual_sha256_hex != sha {
        return Err(invalid("custody digest mismatch"));
    }
    let receipt = port
        .apply_retention_hold(&ctx.org_id, &blob, CustodyHoldMode::LegalHold, 0)
        .await?;
    if receipt.mode != CustodyHoldMode::LegalHold
        || !receipt.locked_http_423
        || receipt.blob_ref != blob
    {
        return Err(invalid("missing indefinite legal hold"));
    }
    Ok(())
}

pub(super) async fn deposit(
    port: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    bytes: &[u8],
    mime: &str,
) -> Result<String, ProblemDetails> {
    let sha = digest(bytes);
    let receipt = port
        .put_immutable_blob(&ctx.org_id, bytes, mime, &sha)
        .await?;
    if receipt.sha256_hex != sha
        || receipt.size_bytes != u64::try_from(bytes.len()).map_err(invalid)?
    {
        return Err(invalid("unexpected custody receipt"));
    }
    hold(port, ctx, &sha).await?;
    Ok(sha)
}
