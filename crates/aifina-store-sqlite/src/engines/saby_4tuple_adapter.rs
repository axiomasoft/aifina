//! Saby JSON-RPC changes with a tenant-specific four-part cursor and custody replication.
use crate::engines::{
    edo_commands::{Envelope, invalid, jcs},
    edo_sync_worker::{EdoSyncWorker, array, field, success, upstream},
};
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails};
use aifina_ports::edo::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    date_time_from_utc: String,
    last_document_id: String,
    last_event_id: String,
    our_org: Organization,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Organization {
    inn: String,
    kpp: String,
    branch_code: String,
}
async fn rpc(
    w: &EdoSyncWorker<'_>,
    method: &str,
    id: &str,
    params: Value,
) -> Result<Value, ProblemDetails> {
    let r = w
        .json(
            w.url("/service/?srv=1", &[])?,
            Some(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})),
        )
        .await?;
    if r["id"] != id || r.get("error").is_some() {
        return Err(upstream(
            "operator rejected JSON-RPC request or returned wrong id",
        ));
    }
    r.get("result")
        .cloned()
        .ok_or_else(|| upstream("missing JSON-RPC result"))
}
pub(crate) async fn pull(
    w: &EdoSyncWorker<'_>,
    c: &EdoSyncCursor,
    limit: u32,
) -> Result<EdoEventBatch, ProblemDetails> {
    let mut cursor: Cursor = serde_json::from_str(&c.cursor_token).map_err(invalid)?;
    if cursor.our_org.inn.is_empty() {
        return Err(invalid("missing Saby organization filter"));
    }
    let org = json!({"СвЮЛ":{"ИНН":cursor.our_org.inn,"КПП":cursor.our_org.kpp,"КодФилиала":cursor.our_org.branch_code}});
    const FORMAT: &str = "%d.%m.%Y %H.%M.%S";
    let filter = json!({"ИдентификаторСобытия":cursor.last_event_id,"ИдентификаторДокумента":cursor.last_document_id,"ДатаВремяС":cursor.date_time_from_utc.parse::<jiff::Timestamp>().map_err(invalid)?.strftime(FORMAT).to_string(),"ДатаВремяПо":w.now.strftime(FORMAT).to_string(),"НашаОрганизация":org,"Навигация":{"РазмерСтраницы":limit.to_string()}});
    let result = rpc(
        w,
        "СБИС.СписокИзменений",
        "changes",
        json!({"Фильтр":filter}),
    )
    .await?;
    let mut events = vec![];
    for doc in array(&result, "Документ")? {
        let message = field(doc, "Идентификатор")?;
        let local = doc
            .pointer("/Редакция/0/ПримечаниеИС")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("doc_"))
            .map(DocumentId::parse)
            .transpose()
            .map_err(upstream)?;
        let party = doc["Контрагент"]
            .get("СвЮЛ")
            .or_else(|| doc["Контрагент"].get("СвФЛ"))
            .ok_or_else(|| upstream("missing counterparty"))?;
        for event in array(doc, "Событие")? {
            let event_id = field(event, "Идентификатор")?;
            for attachment in array(event, "Вложение")? {
                let entity = field(attachment, "Идентификатор")?;
                let mut refs = vec![];
                for file in std::iter::once(attachment)
                    .chain(attachment["Подпись"].as_array().into_iter().flatten())
                {
                    if let Some(link) = file
                        .pointer("/Файл/Ссылка")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        let bytes = success(w.request(w.url(link, &[])?, None).await?)?;
                        refs.push(w.put(&bytes, "application/octet-stream", entity).await?);
                    }
                }
                if refs.is_empty() {
                    return Err(upstream("attachment has no downloadable content"));
                }
                events.push(w.event(
                    event_id,
                    Envelope {
                        document_id: local.clone(),
                        participant: field(party, "ИНН")?.into(),
                        message_id: message.into(),
                        entity_id: entity.into(),
                        state: "IN_RECEIVED_RAW".into(),
                        custody_refs: refs,
                    },
                )?);
            }
            cursor.last_document_id = message.into();
            cursor.last_event_id = event_id.into();
            let date = jiff::civil::DateTime::strptime(FORMAT, field(event, "ДатаВремя")?)
                .map_err(upstream)?;
            cursor.date_time_from_utc = jiff::tz::Offset::UTC
                .to_timestamp(date)
                .map_err(upstream)?
                .to_string();
        }
    }
    let more = match field(&result["Навигация"], "ЕстьЕще")? {
        "Да" => true,
        "Нет" => false,
        _ => return Err(upstream("invalid Saby page marker")),
    };
    if !more {
        let end = match result["ДатаВремяПо"].as_str() {
            Some(s) => jiff::tz::Offset::UTC
                .to_timestamp(jiff::civil::DateTime::strptime(FORMAT, s).map_err(upstream)?)
                .map_err(upstream)?,
            None => w.now,
        };
        cursor.date_time_from_utc = end
            .checked_sub(jiff::SignedDuration::from_secs(60))
            .map_err(upstream)?
            .to_string()
    }
    Ok(EdoEventBatch {
        events,
        next_cursor: EdoSyncCursor {
            cursor_token: jcs(&cursor)?,
            overlap_window_seconds: 60,
        },
        has_more: more,
    })
}
pub(crate) async fn send(
    w: &EdoSyncWorker<'_>,
    id: &PrefixedUlid,
    body: Value,
) -> Result<EdoDispatchReceipt, ProblemDetails> {
    // UUIDv8 (RFC 9562), deterministic for an operation across all three calls.
    let mut hash = Sha256::digest(id.as_str().as_bytes());
    hash[6] = (hash[6] & 15) | 128;
    hash[8] = (hash[8] & 63) | 128;
    let h = hex::encode(&hash[..16]);
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    );
    let mut doc = if let Some(message) = body["MessageId"].as_str() {
        json!({"Идентификатор":message,"Редакция":{"Идентификатор":uuid},"Вложение":[{"Файл":{"Имя":"US.xml","ДвоичныеДанные":body["UniversalMessages"][0]["UniversalMessageContent"]}}]})
    } else {
        let signed = &body["DocumentAttachments"][0]["SignedContent"];
        json!({"Идентификатор":uuid,"Редакция":{"Идентификатор":uuid},"Контрагент":{"ИдентификаторУчастника":body["ToBoxId"]},"Вложение":[{"Файл":{"Имя":"UPD.xml","ДвоичныеДанные":signed["Content"]},"Подпись":[{"Файл":{"ДвоичныеДанные":signed["Signature"]}}]}]})
    };
    if let Some(legacy) = body
        .get("Receipts")
        .or_else(|| body.get("InvoiceCorrectionRequests"))
    {
        let signed = &legacy[0]["SignedContent"];
        doc["Вложение"].as_array_mut().ok_or_else(||invalid("missing attachments"))?.push(json!({"Файл":{"Имя":"receipt.xml","ДвоичныеДанные":signed["Content"]},"Подпись":[{"Файл":{"ДвоичныеДанные":signed["Signature"]}}]}));
    }
    for method in [
        "СБИС.ЗаписатьДокумент",
        "СБИС.ПодготовитьДействие",
        "СБИС.ВыполнитьДействие",
    ] {
        doc = rpc(w, method, &uuid, json!({"Документ":doc})).await?;
    }
    Ok(w.receipt(field(&doc, "Идентификатор")?, &uuid))
}
