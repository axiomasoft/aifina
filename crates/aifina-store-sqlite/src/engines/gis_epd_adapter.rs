//! Transport titles T1–T6 through the configured GIS EPD gateway.
use crate::engines::{
    edo_commands::{Envelope, invalid},
    edo_sync_worker::{EdoSyncWorker, array, field, upstream},
};
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails};
use aifina_ports::edo::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;

pub(crate) async fn pull(
    w: &EdoSyncWorker<'_>,
    c: &EdoSyncCursor,
    limit: u32,
) -> Result<EdoEventBatch, ProblemDetails> {
    let url = w.url(
        "/titles",
        &[
            ("boxId", &w.config.mailbox.box_id.0),
            ("after", &c.cursor_token),
            ("limit", &limit.to_string()),
        ],
    )?;
    let page = w.json(url, None).await?;
    let mut events = vec![];
    for title in array(&page, "titles")? {
        let number = field(title, "title")?;
        if !matches!(number, "T1" | "T2" | "T3" | "T4" | "T5" | "T6") {
            return Err(upstream("unknown transport title"));
        }
        let id = field(title, "entityId")?;
        let bytes = STANDARD
            .decode(field(title, "content")?)
            .map_err(upstream)?;
        let blob = w.put(&bytes, "application/xml", id).await?;
        events.push(
            w.event(
                id,
                Envelope {
                    message_id: field(title, "messageId")?.into(),
                    entity_id: id.into(),
                    participant: field(title, "participant")?.into(),
                    document_id: title["documentId"]
                        .as_str()
                        .map(DocumentId::parse)
                        .transpose()
                        .map_err(invalid)?,
                    state: "IN_RECEIVED_RAW".into(),
                    custody_refs: vec![blob],
                    occurred_at: None,
                },
            )?,
        );
    }
    Ok(EdoEventBatch {
        events,
        next_cursor: serde_json::from_value(page["nextCursor"].clone()).map_err(upstream)?,
        has_more: page["hasMore"]
            .as_bool()
            .ok_or_else(|| upstream("missing page marker"))?,
    })
}
pub(crate) async fn send(
    w: &EdoSyncWorker<'_>,
    id: &PrefixedUlid,
    body: Value,
) -> Result<EdoDispatchReceipt, ProblemDetails> {
    let r = w
        .json(
            w.url("/titles", &[("operationId", id.as_str())])?,
            Some(body),
        )
        .await?;
    serde_json::from_value(r).map_err(upstream)
}
