//! Diadoc V8 event pages and idempotent message or patch delivery.
use crate::engines::{
    edo_commands::{Envelope, invalid, jcs},
    edo_sync_worker::{EdoSyncWorker, array, field, success, upstream},
};
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::edo::*;
use serde_json::{Value, json};

pub(crate) async fn pull(
    w: &EdoSyncWorker<'_>,
    c: &EdoSyncCursor,
    limit: u32,
) -> Result<EdoEventBatch, ProblemDetails> {
    let cursor: Value = serde_json::from_str(&c.cursor_token).map_err(invalid)?;
    let mut after = cursor["afterIndexKey"]
        .as_str()
        .ok_or_else(|| invalid("missing afterIndexKey"))?;
    let b = &w.config.mailbox.box_id.0;
    let url = w.url(
        "/V8/GetNewEvents",
        &[
            ("boxId", b),
            ("limit", &limit.to_string()),
            ("afterIndexKey", after),
        ],
    )?;
    let page = w.json(url, None).await?;
    let rows = array(&page, "Events")?;
    let mut events = vec![];
    for row in rows {
        let msg = row
            .get("Message")
            .or_else(|| row.get("Patch"))
            .ok_or_else(|| upstream("missing message or patch"))?;
        let message = field(msg, "MessageId")?;
        for entity in array(msg, "Entities")? {
            let id = field(entity, "EntityId")?;
            let url = w.url(
                "/V4/GetEntityContent",
                &[("boxId", b), ("messageId", message), ("entityId", id)],
            )?;
            let r = w.request(url, None).await?;
            let (state, bytes, kind) = if r.status_code == 410
                && let Some((_, code)) = r
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("X-Diadoc-ErrorCode"))
            {
                (
                    "QUARANTINED_BY_OPERATOR",
                    canonicalize_jcs_bytes(
                        &json!({"messageId":message,"entityId":id,"operatorError":code}),
                    )
                    .map_err(invalid)?,
                    "application/json",
                )
            } else {
                ("IN_RECEIVED_RAW", success(r)?, "application/octet-stream")
            };
            let blob = w.put(&bytes, kind, id).await?;
            let info = &entity["DocumentInfo"];
            let document_id = info
                .get("CustomDocumentId")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("doc_"))
                .map(DocumentId::parse)
                .transpose()
                .map_err(upstream)?;
            events.push(w.event(
                field(row, "EventId")?,
                Envelope {
                    document_id,
                    participant: msg["FromBoxId"].as_str().unwrap_or(b).to_owned(),
                    message_id: message.into(),
                    entity_id: id.into(),
                    state: state.into(),
                    custody_refs: vec![blob],
                    occurred_at: None,
                },
            )?);
        }
        after = field(row, "IndexKey")?;
    }
    Ok(EdoEventBatch {
        events,
        next_cursor: EdoSyncCursor {
            cursor_token: jcs(&json!({"afterIndexKey":after}))?,
            overlap_window_seconds: c.overlap_window_seconds,
        },
        has_more: rows.len() >= limit as usize,
    })
}
pub(crate) async fn send(
    w: &EdoSyncWorker<'_>,
    id: &PrefixedUlid,
    body: Value,
    patch: bool,
) -> Result<EdoDispatchReceipt, ProblemDetails> {
    let path = if patch {
        "/V4/PostMessagePatch"
    } else {
        "/V3/PostMessage"
    };
    let r = w
        .json(w.url(path, &[("operationId", id.as_str())])?, Some(body))
        .await?;
    let data = r.get("Message").or_else(|| r.get("Patch")).unwrap_or(&r);
    let entity = array(data, "Entities")?
        .first()
        .ok_or_else(|| upstream("missing dispatched entity"))?;
    Ok(w.receipt(field(data, "MessageId")?, field(entity, "EntityId")?))
}
