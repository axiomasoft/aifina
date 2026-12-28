//! Air-gap exchange via atomic ZIP publication and an ordered per-mailbox intake directory.
use crate::engines::{
    edo_commands::{Envelope, invalid, jcs},
    edo_sync_worker::{EdoSyncWorker, field, upstream},
};
use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::edo::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::PathBuf;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

fn spool(w: &EdoSyncWorker<'_>) -> Result<PathBuf, ProblemDetails> {
    let base = w
        .config
        .spool
        .as_ref()
        .ok_or_else(|| invalid("missing offline spool directory"))?;
    Ok(base
        .join(w.config.org_id.as_str())
        .join(hex::encode(w.config.mailbox.box_id.0.as_bytes())))
}
fn bounded(file: impl Read, limit: u64) -> Result<Vec<u8>, ProblemDetails> {
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(upstream)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("offline ZIP exceeds size limit"));
    }
    Ok(bytes)
}
pub(crate) async fn pull(
    w: &EdoSyncWorker<'_>,
    c: &EdoSyncCursor,
    limit: u32,
) -> Result<EdoEventBatch, ProblemDetails> {
    let mut after: String = serde_json::from_str(&c.cursor_token).map_err(invalid)?;
    let dir = spool(w)?.join("in");
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(upstream)? {
        let e = entry.map_err(upstream)?;
        let name = e.file_name().to_string_lossy().into_owned();
        if e.file_type().map_err(upstream)?.is_file() && name.ends_with(".zip") && name > after {
            paths.push((name, e.path()));
        }
    }
    paths.sort_unstable();
    let more = paths.len() > limit as usize;
    let mut events = vec![];
    for (name, path) in paths.into_iter().take(limit as usize) {
        let bytes = std::fs::File::open(path).map_err(upstream)?;
        let raw = bounded(bytes, 16 * 1024 * 1024)?;
        let mut zip = ZipArchive::new(std::io::Cursor::new(&raw)).map_err(upstream)?;
        let meta = zip.by_name("envelope.json").map_err(upstream)?;
        let manifest = bounded(meta, 1024 * 1024)?;
        aifina_core::scan_json_strict(&manifest).map_err(upstream)?;
        let v: Value = serde_json::from_slice(&manifest).map_err(upstream)?;
        let id = field(&v, "operationId")?;
        let blob = w.put(&raw, "application/zip", id).await?;
        events.push(w.event(
            id,
            Envelope {
                document_id: None,
                participant: field(&v, "sender")?.into(),
                message_id: id.into(),
                entity_id: id.into(),
                state: "IN_RECEIVED_RAW".into(),
                custody_refs: vec![blob],
                occurred_at: None,
            },
        )?);
        after = name;
    }
    Ok(EdoEventBatch {
        events,
        next_cursor: EdoSyncCursor {
            cursor_token: jcs(&after)?,
            overlap_window_seconds: 0,
        },
        has_more: more,
    })
}
pub(crate) fn send(
    w: &EdoSyncWorker<'_>,
    id: &PrefixedUlid,
    body: Value,
) -> Result<EdoDispatchReceipt, ProblemDetails> {
    let dir = spool(w)?.join("out");
    std::fs::create_dir_all(&dir).map_err(upstream)?;
    let tempfile = tempfile::NamedTempFile::new_in(&dir).map_err(upstream)?;
    let mut zip = ZipWriter::new(tempfile);
    zip.start_file("envelope.json", SimpleFileOptions::default())
        .map_err(upstream)?;
    zip.write_all(
        &canonicalize_jcs_bytes(
            &json!({"sender":w.config.mailbox.box_id,"operationId":id,"package":body}),
        )
        .map_err(invalid)?,
    )
    .map_err(upstream)?;
    let file = zip.finish().map_err(upstream)?;
    file.as_file().sync_all().map_err(upstream)?;
    if let Err(e) = file.persist_noclobber(dir.join(format!("{id}.zip")))
        && e.error.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(upstream(e));
    }
    Ok(w.receipt(id.as_str(), id.as_str()))
}
