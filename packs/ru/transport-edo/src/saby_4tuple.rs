//! Saby (SBIS) JSON-RPC 2.0 4-tuple cursor transport plugin (`/service/?srv=1`).

use std::sync::Arc;

use erp_sdk_edo::{
    EdoCursor, EdoOperatorPlugin, EdoPullBatch, EdoTransportCtx, EnvelopeRef, EnvelopeState,
    MailboxId, OperatorDispatchReceipt, OutboundDocumentPackage, PulledEnvelope, ReceiptMode,
    RoutingPreflight, TechAckKind, TechAckPayload,
    domain::{invalid, jcs, upstream},
    ports::require_success,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails};
use aifina_ports::{BoxFuture, HumanActorProof};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::policy::{RuEdoPolicy, encode_universal_message_xml};

const SABY_DATETIME_FORMAT: &str = "%d.%m.%Y %H.%M.%S";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SabyCursor {
    date_time_from_utc: String,
    last_document_id: String,
    last_event_id: String,
    our_org: SabyOrganization,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SabyOrganization {
    inn: String,
    kpp: String,
    branch_code: String,
}

/// Saby (SBIS) 4-tuple cursor operator adapter implementing [`EdoOperatorPlugin`].
#[derive(Clone, Debug)]
pub struct Saby4TuplePlugin {
    policy: Arc<RuEdoPolicy>,
}

impl Saby4TuplePlugin {
    /// Canonical lowercase operator code (`"saby"`).
    pub const OPERATOR_CODE: &'static str = "saby";
    /// Maximum page size accepted by `СБИС.СписокИзменений`.
    pub const MAX_PAGE_LIMIT: u32 = 50;

    /// Constructs a Saby plugin using `policy`.
    #[must_use]
    pub fn new(policy: Arc<RuEdoPolicy>) -> Self {
        Self { policy }
    }

    async fn rpc(
        ctx: &EdoTransportCtx<'_>,
        method: &str,
        id: &str,
        params: Value,
    ) -> Result<Value, ProblemDetails> {
        let url = ctx.build_pinned_url("/service/?srv=1", &[])?;
        let req_body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        let resp = ctx.send_json(url, Some(&req_body)).await?;
        if resp["id"] != id || resp.get("error").is_some() {
            return Err(upstream(
                "Saby operator rejected JSON-RPC request or returned mismatched id",
            ));
        }
        resp.get("result")
            .cloned()
            .ok_or_else(|| upstream("missing Saby JSON-RPC result"))
    }

    /// Derives a deterministic RFC 9562 UUIDv8 across the 3-step Saby write/prepare/execute calls.
    #[must_use]
    pub fn deterministic_uuid_v8(idempotency_id: &PrefixedUlid) -> String {
        let mut hash = Sha256::digest(idempotency_id.as_str().as_bytes());
        hash[6] = (hash[6] & 0x0f) | 0x80;
        hash[8] = (hash[8] & 0x3f) | 0x80;
        let h = hex::encode(&hash[..16]);
        format!(
            "{}-{}-{}-{}-{}",
            &h[..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..]
        )
    }

    async fn execute_three_step_rpc(
        ctx: &EdoTransportCtx<'_>,
        uuid: &str,
        mut doc: Value,
        dual_applied: bool,
    ) -> Result<OperatorDispatchReceipt, ProblemDetails> {
        for method in [
            "СБИС.ЗаписатьДокумент",
            "СБИС.ПодготовитьДействие",
            "СБИС.ВыполнитьДействие",
        ] {
            doc = Self::rpc(ctx, method, uuid, json!({ "Документ": doc })).await?;
        }
        Ok(ctx.make_dispatch_receipt(required_field(&doc, "Идентификатор")?, uuid, dual_applied))
    }
}

fn required_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, ProblemDetails> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| upstream(format!("missing Saby field `{key}`")))
}

fn required_array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, ProblemDetails> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| upstream(format!("missing Saby array `{key}`")))
}

impl EdoOperatorPlugin for Saby4TuplePlugin {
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
            self.policy.resolve_routing(
                &ctx.config.mailbox.operator_code,
                counterparty_participant_id,
            )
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
            let capped = limit.min(Self::MAX_PAGE_LIMIT);
            let mut saby_cursor: SabyCursor =
                serde_json::from_str(&cursor.cursor_token).map_err(invalid)?;
            if saby_cursor.our_org.inn.trim().is_empty() {
                return Err(invalid("missing Saby organization INN filter"));
            }
            let org_filter = json!({
                "СвЮЛ": {
                    "ИНН": saby_cursor.our_org.inn,
                    "КПП": saby_cursor.our_org.kpp,
                    "КодФилиала": saby_cursor.our_org.branch_code
                }
            });
            let from_ts: jiff::Timestamp =
                saby_cursor.date_time_from_utc.parse().map_err(invalid)?;
            let filter = json!({
                "ИдентификаторСобытия": saby_cursor.last_event_id,
                "ИдентификаторДокумента": saby_cursor.last_document_id,
                "ДатаВремяС": from_ts.strftime(SABY_DATETIME_FORMAT).to_string(),
                "ДатаВремяПо": ctx.now.strftime(SABY_DATETIME_FORMAT).to_string(),
                "НашаОрганизация": org_filter,
                "Навигация": { "РазмерСтраницы": capped.to_string() }
            });
            let result = Self::rpc(
                ctx,
                "СБИС.СписокИзменений",
                "changes",
                json!({ "Фильтр": filter }),
            )
            .await?;

            let mut envelopes = Vec::new();
            for doc in required_array(&result, "Документ")? {
                let message_id = required_field(doc, "Идентификатор")?;
                let local_doc = doc
                    .pointer("/Редакция/0/ПримечаниеИС")
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("doc_"))
                    .map(DocumentId::parse)
                    .transpose()
                    .map_err(upstream)?;
                let party = doc["Контрагент"]
                    .get("СвЮЛ")
                    .or_else(|| doc["Контрагент"].get("СвФЛ"))
                    .ok_or_else(|| upstream("missing Saby counterparty"))?;
                let participant = required_field(party, "ИНН")?;

                for event in required_array(doc, "Событие")? {
                    let event_id = required_field(event, "Идентификатор")?;
                    for attachment in required_array(event, "Вложение")? {
                        let entity_id = required_field(attachment, "Идентификатор")?;
                        let mut refs = Vec::new();
                        for file_obj in std::iter::once(attachment)
                            .chain(attachment["Подпись"].as_array().into_iter().flatten())
                        {
                            if let Some(link) = file_obj
                                .pointer("/Файл/Ссылка")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                let dl_url = ctx.build_pinned_url(link, &[])?;
                                let bytes = require_success(ctx.send_request(dl_url, None).await?)?;
                                refs.push(
                                    ctx.put_custody_blob(
                                        &bytes,
                                        "application/octet-stream",
                                        entity_id,
                                    )
                                    .await?,
                                );
                            }
                        }
                        if refs.is_empty() {
                            return Err(upstream("Saby attachment has no downloadable content"));
                        }
                        envelopes.push(PulledEnvelope {
                            event_id: event_id.to_owned(),
                            document_id: local_doc.clone(),
                            counterparty_participant_id: participant.to_owned(),
                            message_id: message_id.to_owned(),
                            entity_id: entity_id.to_owned(),
                            state: EnvelopeState::InReceivedRaw,
                            custody_refs: refs,
                            occurred_at_epoch_seconds: ctx.now.as_second(),
                            metadata_jcs: None,
                        });
                    }
                    saby_cursor.last_document_id = message_id.to_owned();
                    saby_cursor.last_event_id = event_id.to_owned();
                    let ev_dt = jiff::civil::DateTime::strptime(
                        SABY_DATETIME_FORMAT,
                        required_field(event, "ДатаВремя")?,
                    )
                    .map_err(upstream)?;
                    saby_cursor.date_time_from_utc = jiff::tz::Offset::UTC
                        .to_timestamp(ev_dt)
                        .map_err(upstream)?
                        .to_string();
                }
            }

            let has_more = match required_field(&result["Навигация"], "ЕстьЕще")? {
                "Да" => true,
                "Нет" => false,
                _ => return Err(upstream("invalid Saby pagination marker")),
            };
            if !has_more {
                let end_ts = match result["ДатаВремяПо"].as_str() {
                    Some(raw) => {
                        let dt = jiff::civil::DateTime::strptime(SABY_DATETIME_FORMAT, raw)
                            .map_err(upstream)?;
                        jiff::tz::Offset::UTC.to_timestamp(dt).map_err(upstream)?
                    }
                    None => ctx.now,
                };
                saby_cursor.date_time_from_utc = end_ts
                    .checked_sub(jiff::SignedDuration::from_secs(60))
                    .map_err(upstream)?
                    .to_string();
            }

            Ok(EdoPullBatch {
                envelopes,
                next_cursor: EdoCursor {
                    cursor_token: jcs(&saby_cursor)?,
                    overlap_window_seconds: 60,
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
            let uuid = Self::deterministic_uuid_v8(idempotency_id);
            let doc = json!({
                "Идентификатор": uuid,
                "Редакция": { "Идентификатор": uuid },
                "Контрагент": { "ИдентификаторУчастника": package.counterparty_participant_id },
                "Вложение": [{
                    "Файл": {
                        "Имя": "UPD.xml",
                        "ДвоичныеДанные": STANDARD.encode(&package.payload_bytes)
                    },
                    "Подпись": [{
                        "Файл": { "ДвоичныеДанные": STANDARD.encode(&package.detached_signature_bytes) }
                    }]
                }]
            });
            Self::execute_three_step_rpc(ctx, &uuid, doc, false).await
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
            let uuid = Self::deterministic_uuid_v8(idempotency_id);
            let xml = encode_universal_message_xml(&self.policy, ctx.validator, kind, payload)?;
            let dual = matches!(
                kind,
                TechAckKind::DeliveryReceipt | TechAckKind::ClarificationRequest
            ) && ctx.receipt_mode()? == ReceiptMode::DualLegacyAndStandard;

            let mut attachments = vec![json!({
                "Файл": {
                    "Имя": "US.xml",
                    "ДвоичныеДанные": STANDARD.encode(&xml)
                }
            })];

            if dual {
                let [legacy_xml, legacy_sig] =
                    payload.legacy_receipt_refs.as_ref().ok_or_else(|| {
                        invalid("dual receipt policy requires two legacyReceipt custody refs")
                    })?;
                let xml_b64 = STANDARD.encode(
                    ctx.custody
                        .get_blob_stream(&ctx.ctx.org_id, legacy_xml, None, None)
                        .await?,
                );
                let sig_b64 = STANDARD.encode(
                    ctx.custody
                        .get_blob_stream(&ctx.ctx.org_id, legacy_sig, None, None)
                        .await?,
                );
                attachments.push(json!({
                    "Файл": { "Имя": "receipt.xml", "ДвоичныеДанные": xml_b64 },
                    "Подпись": [{ "Файл": { "ДвоичныеДанные": sig_b64 } }]
                }));
            }

            let doc = json!({
                "Идентификатор": target.message_id,
                "Редакция": { "Идентификатор": uuid },
                "Вложение": attachments
            });
            Self::execute_three_step_rpc(ctx, &uuid, doc, dual).await
        })
    }
}
