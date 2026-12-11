//! Built-in air-gap exchange [`OfflineZipPlugin`] using atomic ZIP publication and an ordered
//! per-mailbox spool directory (`0` country tokens, `0` network dependencies).

use std::io::{Cursor, Read, Write};
use std::path::PathBuf;

use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, HumanActorProof};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::domain::{
    EdoCursor, EdoPullBatch, EnvelopeRef, EnvelopeState, MailboxId, OperatorCode,
    OperatorDispatchReceipt, OutboundDocumentPackage, PulledEnvelope, RoutingPreflight,
    TechAckKind, TechAckPayload, invalid, jcs, upstream,
};
use crate::ports::{EdoOperatorPlugin, EdoTransportCtx};

/// Maximum permitted raw ZIP file size in bytes (16 MiB).
pub const MAX_OFFLINE_ZIP_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum permitted `envelope.json` manifest size inside a ZIP (1 MiB).
pub const MAX_OFFLINE_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Universal air-gap EDO operator exchanging atomic ZIP packages over a local spool directory.
#[derive(Debug, Default, Clone, Copy)]
pub struct OfflineZipPlugin;

impl OfflineZipPlugin {
    /// Canonical lowercase operator code registered in [`crate::EdoOperatorRegistry`].
    pub const OPERATOR_CODE: &'static str = "offline_zip";

    fn spool_root(ctx: &EdoTransportCtx<'_>) -> Result<PathBuf, ProblemDetails> {
        let base = ctx
            .config
            .spool_dir
            .as_ref()
            .ok_or_else(|| invalid("missing offline spool_dir in MailboxConfig"))?;
        Ok(base
            .join(ctx.config.org_id.as_str())
            .join(hex::encode(ctx.config.mailbox.box_id.as_str().as_bytes())))
    }

    fn write_atomic_zip(
        ctx: &EdoTransportCtx<'_>,
        idempotency_id: &PrefixedUlid,
        package_value: &Value,
    ) -> Result<OperatorDispatchReceipt, ProblemDetails> {
        let out_dir = Self::spool_root(ctx)?.join("out");
        std::fs::create_dir_all(&out_dir).map_err(upstream)?;
        let temp = tempfile::NamedTempFile::new_in(&out_dir).map_err(upstream)?;
        let mut zip = ZipWriter::new(temp);
        zip.start_file("envelope.json", SimpleFileOptions::default())
            .map_err(upstream)?;
        let manifest = canonicalize_jcs_bytes(&json!({
            "sender": ctx.config.mailbox.box_id.as_str(),
            "operationId": idempotency_id.as_str(),
            "package": package_value
        }))
        .map_err(invalid)?;
        zip.write_all(&manifest).map_err(upstream)?;
        let file = zip.finish().map_err(upstream)?;
        file.as_file().sync_all().map_err(upstream)?;
        let target_path = out_dir.join(format!("{idempotency_id}.zip"));
        if let Err(err) = file.persist_noclobber(target_path)
            && err.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(upstream(err));
        }
        Ok(ctx.make_dispatch_receipt(idempotency_id.as_str(), idempotency_id.as_str(), false))
    }
}

fn read_bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>, ProblemDetails> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(upstream)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("offline ZIP artifact exceeds size limit"));
    }
    Ok(bytes)
}

fn required_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, ProblemDetails> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| upstream(format!("missing offline ZIP field `{key}`")))
}

impl EdoOperatorPlugin for OfflineZipPlugin {
    fn operator_code(&self) -> &str {
        Self::OPERATOR_CODE
    }

    fn preflight_routing<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        mailbox: &'a MailboxId,
        counterparty_participant_id: &'a str,
    ) -> BoxFuture<'a, Result<RoutingPreflight, ProblemDetails>> {
        Box::pin(async move {
            ctx.verify_org_and_box(&ctx.ctx.org_id, mailbox)?;
            if counterparty_participant_id.trim().is_empty() {
                return Err(invalid("counterparty_participant_id must not be empty"));
            }
            Ok(RoutingPreflight {
                counterparty_participant_id: counterparty_participant_id.to_owned(),
                operator_code: OperatorCode(Self::OPERATOR_CODE.to_owned()),
                is_roaming: false,
                max_documents_per_envelope: 1,
            })
        })
    }

    fn pull_events<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        mailbox: &'a MailboxId,
        cursor: &'a EdoCursor,
        limit: u32,
    ) -> BoxFuture<'a, Result<EdoPullBatch, ProblemDetails>> {
        Box::pin(async move {
            ctx.verify_org_and_box(&ctx.ctx.org_id, mailbox)?;
            if limit == 0 {
                return Err(invalid("positive pull limit required"));
            }
            let mut after: String = serde_json::from_str(&cursor.cursor_token).map_err(invalid)?;
            let in_dir = Self::spool_root(ctx)?.join("in");
            let mut entries = Vec::new();
            for entry in std::fs::read_dir(&in_dir).map_err(upstream)? {
                let item = entry.map_err(upstream)?;
                let name = item.file_name().to_string_lossy().into_owned();
                if item.file_type().map_err(upstream)?.is_file()
                    && name.ends_with(".zip")
                    && name > after
                {
                    entries.push((name, item.path()));
                }
            }
            entries.sort_unstable();
            let has_more = entries.len() > limit as usize;
            let mut envelopes = Vec::new();
            for (name, path) in entries.into_iter().take(limit as usize) {
                let file = std::fs::File::open(path).map_err(upstream)?;
                let raw = read_bounded(file, MAX_OFFLINE_ZIP_BYTES)?;
                let mut archive = ZipArchive::new(Cursor::new(&raw)).map_err(upstream)?;
                let manifest_entry = archive.by_name("envelope.json").map_err(upstream)?;
                let manifest_bytes = read_bounded(manifest_entry, MAX_OFFLINE_MANIFEST_BYTES)?;
                let manifest: Value = serde_json::from_slice(&manifest_bytes).map_err(upstream)?;
                let op_id = required_field(&manifest, "operationId")?;
                let sender = required_field(&manifest, "sender")?;
                let blob_ref = ctx.put_custody_blob(&raw, "application/zip", op_id).await?;
                envelopes.push(PulledEnvelope {
                    event_id: op_id.to_owned(),
                    document_id: None,
                    counterparty_participant_id: sender.to_owned(),
                    message_id: op_id.to_owned(),
                    entity_id: op_id.to_owned(),
                    state: EnvelopeState::InReceivedRaw,
                    custody_refs: vec![blob_ref],
                    occurred_at_epoch_seconds: ctx.now.as_second(),
                    metadata_jcs: None,
                });
                after = name;
            }
            Ok(EdoPullBatch {
                envelopes,
                next_cursor: EdoCursor {
                    cursor_token: jcs(&after)?,
                    overlap_window_seconds: 0,
                },
                has_more,
            })
        })
    }

    fn send_signed_document<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        idempotency_id: &'a PrefixedUlid,
        _human_proof: &'a HumanActorProof,
        package: &'a OutboundDocumentPackage,
    ) -> BoxFuture<'a, Result<OperatorDispatchReceipt, ProblemDetails>> {
        Box::pin(async move {
            ctx.verify_org_and_box(&ctx.ctx.org_id, &package.sender_box_id)?;
            let body = json!({
                "kind": "signed_document",
                "toParticipant": package.counterparty_participant_id,
                "format": package.document_format_code,
                "payloadB64": STANDARD.encode(&package.payload_bytes),
                "signatureB64": STANDARD.encode(&package.detached_signature_bytes)
            });
            Self::write_atomic_zip(ctx, idempotency_id, &body)
        })
    }

    fn send_tech_ack<'a>(
        &'a self,
        ctx: &'a EdoTransportCtx<'_>,
        idempotency_id: &'a PrefixedUlid,
        target: &'a EnvelopeRef,
        kind: TechAckKind,
        payload: &'a TechAckPayload,
    ) -> BoxFuture<'a, Result<OperatorDispatchReceipt, ProblemDetails>> {
        Box::pin(async move {
            ctx.verify_org_and_box(&ctx.ctx.org_id, &target.box_id)?;
            let body = json!({
                "kind": "tech_ack",
                "targetMessageId": target.message_id,
                "targetEntityId": target.entity_id,
                "ackKind": kind,
                "wireCode": payload.wire_code,
                "reasonText": payload.reason_text,
                "bodyB64": payload.body_bytes.as_ref().map(|b| STANDARD.encode(b))
            });
            Self::write_atomic_zip(ctx, idempotency_id, &body)
        })
    }
}
