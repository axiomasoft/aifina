//! Diadoc V8 EDO transport plugin (`/V8/GetNewEvents`, `/V4/GetEntityContent`,
//! `410` + `X-Diadoc-ErrorCode` quarantine, `/V3/PostMessage`, `/V4/PostMessagePatch`).

use std::sync::Arc;

use erp_sdk_edo::{
    EdoCursor, EdoOperatorPlugin, EdoPullBatch, EdoTransportCtx, EnvelopeRef, EnvelopeState,
    MailboxId, OperatorDispatchReceipt, OutboundDocumentPackage, PulledEnvelope, ReceiptMode,
    RoutingPreflight, TechAckKind, TechAckPayload,
    domain::{invalid, jcs, upstream},
    ports::require_success,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressHttpMethod, EgressPort, EgressRequest, HumanActorProof};
use serde_json::{Value, json};

use crate::policy::{RuEdoPolicy, encode_universal_message_xml};

/// Diadoc V8 operator adapter implementing [`EdoOperatorPlugin`].
#[derive(Clone, Debug)]
pub struct DiadocV8Plugin {
    policy: Arc<RuEdoPolicy>,
}

impl DiadocV8Plugin {
    /// Canonical lowercase operator code (`"diadoc"`).
    pub const OPERATOR_CODE: &'static str = "diadoc";
    /// Diadoc V8 maximum page size per `/V8/GetNewEvents` call.
    pub const MAX_PAGE_LIMIT: u32 = 250;

    /// Constructs a Diadoc V8 plugin using `policy`.
    #[must_use]
    pub fn new(policy: Arc<RuEdoPolicy>) -> Self {
        Self { policy }
    }

    /// Upload exact bytes in order on the authenticated origin. A retry starts a new
    /// temporary file. Only a complete file can be posted with the original operation ID.
    pub fn upload_attachment<'a>(
        egress: &'a dyn EgressPort,
        mut request: EgressRequest,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        Box::pin(async move {
            let origin = request.target_uri.trim_end_matches('/').to_owned();
            request.method = EgressHttpMethod::Post;
            request.headers = [("Content-Type".into(), "application/octet-stream".into())].into();
            let parts = bytes.chunks(512_000);
            let count = parts.len();
            let mut name = String::new();
            for (index, chunk) in parts.enumerate() {
                let last = index + 1 == count;
                request.target_uri = if index == 0 {
                    format!("{origin}/ShelfUploadPartInit?fileExtension=.xml&isLastPart={last}")
                } else {
                    format!(
                        "{origin}/ShelfUploadPart?fileName={name}&partIndex={index}&isLastPart={last}"
                    )
                };
                request.body_bytes = Some(chunk.to_vec());
                let response =
                    require_success(egress.send_signed_or_pinned_request(&request).await?)?;
                if index == 0 {
                    name = String::from_utf8(response).map_err(upstream)?;
                    if name.is_empty()
                        || !name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    {
                        return Err(upstream("invalid Shelf file name"));
                    }
                } else if !serde_json::from_slice::<Vec<usize>>(&response)
                    .map_err(upstream)?
                    .is_empty()
                {
                    return Err(upstream("incomplete Shelf upload"));
                }
            }
            if count == 0 {
                return Err(invalid("empty attachment"));
            }
            Ok(name)
        })
    }

    async fn signed_content(
        ctx: &EdoTransportCtx<'_>,
        bytes: &[u8],
        signature: &[u8],
    ) -> Result<Value, ProblemDetails> {
        let mut signed = json!({"Signature": STANDARD.encode(signature)});
        if bytes.len() > 512_000 {
            let request = EgressRequest {
                org_id: ctx.ctx.org_id.clone(),
                connector_key: ctx.config.mailbox.operator_code.normalized(),
                target_uri: ctx.build_pinned_url("/", &[])?.into(),
                method: EgressHttpMethod::Post,
                headers: Default::default(),
                tls_pin_sha256: Some(ctx.config.tls_pin_sha256.clone()),
                enforce_draft_only_payload_guard: false,
                body_bytes: None,
            };
            signed["NameOnShelf"] =
                json!(Self::upload_attachment(ctx.egress, request, bytes).await?);
        } else {
            signed["Content"] = json!(STANDARD.encode(bytes));
        }
        Ok(signed)
    }

    async fn post_payload(
        &self,
        ctx: &EdoTransportCtx<'_>,
        idempotency_id: &PrefixedUlid,
        body: &Value,
        is_patch: bool,
        dual_applied: bool,
    ) -> Result<OperatorDispatchReceipt, ProblemDetails> {
        let path = if is_patch {
            "/V4/PostMessagePatch"
        } else {
            "/V3/PostMessage"
        };
        let url = ctx.build_pinned_url(path, &[("operationId", idempotency_id.as_str())])?;
        let resp = ctx.send_json(url, Some(body)).await?;
        let data = resp
            .get("Message")
            .or_else(|| resp.get("Patch"))
            .unwrap_or(&resp);
        let entity = required_array(data, "Entities")?
            .first()
            .ok_or_else(|| upstream("missing dispatched entity in Diadoc response"))?;
        Ok(ctx.make_dispatch_receipt(
            required_field(data, "MessageId")?,
            required_field(entity, "EntityId")?,
            dual_applied,
        ))
    }
}

fn required_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, ProblemDetails> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| upstream(format!("missing Diadoc field `{key}`")))
}

fn required_array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, ProblemDetails> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| upstream(format!("missing Diadoc array `{key}`")))
}

impl EdoOperatorPlugin for DiadocV8Plugin {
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
            let capped_limit = limit.min(Self::MAX_PAGE_LIMIT);
            let cursor_val: Value = serde_json::from_str(&cursor.cursor_token).map_err(invalid)?;
            let mut after = cursor_val["afterIndexKey"]
                .as_str()
                .ok_or_else(|| invalid("missing Diadoc cursor `afterIndexKey`"))?
                .to_owned();

            let box_str = mailbox.as_str();
            let limit_str = capped_limit.to_string();
            let url = ctx.build_pinned_url(
                "/V8/GetNewEvents",
                &[
                    ("boxId", box_str),
                    ("limit", &limit_str),
                    ("afterIndexKey", &after),
                ],
            )?;
            let page = ctx.send_json(url, None).await?;
            let rows = required_array(&page, "Events")?;
            let mut envelopes = Vec::new();

            for row in rows {
                let msg = row
                    .get("Message")
                    .or_else(|| row.get("Patch"))
                    .ok_or_else(|| upstream("missing Message or Patch in Diadoc event"))?;
                let message_id = required_field(msg, "MessageId")?;
                let event_id = required_field(row, "EventId")?;

                for entity in required_array(msg, "Entities")? {
                    let entity_id = required_field(entity, "EntityId")?;
                    let content_url = ctx.build_pinned_url(
                        "/V4/GetEntityContent",
                        &[
                            ("boxId", box_str),
                            ("messageId", message_id),
                            ("entityId", entity_id),
                        ],
                    )?;
                    let response = ctx.send_request(content_url, None).await?;
                    let (state, bytes, content_type) = if response.status_code == 410
                        && let Some((_, err_code)) = response
                            .headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("X-Diadoc-ErrorCode"))
                    {
                        let quarantine_receipt = canonicalize_jcs_bytes(&json!({
                            "messageId": message_id,
                            "entityId": entity_id,
                            "operatorError": err_code
                        }))
                        .map_err(invalid)?;
                        (
                            EnvelopeState::QuarantinedByOperator,
                            quarantine_receipt,
                            "application/json",
                        )
                    } else {
                        (
                            EnvelopeState::InReceivedRaw,
                            require_success(response)?,
                            "application/octet-stream",
                        )
                    };
                    let blob_ref = ctx
                        .put_custody_blob(&bytes, content_type, entity_id)
                        .await?;
                    let document_id = entity
                        .pointer("/DocumentInfo/CustomDocumentId")
                        .and_then(Value::as_str)
                        .filter(|s| s.starts_with("doc_"))
                        .map(DocumentId::parse)
                        .transpose()
                        .map_err(upstream)?;
                    envelopes.push(PulledEnvelope {
                        event_id: event_id.to_owned(),
                        document_id,
                        counterparty_participant_id: msg["FromBoxId"]
                            .as_str()
                            .unwrap_or(box_str)
                            .to_owned(),
                        message_id: message_id.to_owned(),
                        entity_id: entity_id.to_owned(),
                        state,
                        custody_refs: vec![blob_ref],
                        occurred_at_epoch_seconds: ctx.now.as_second(),
                        metadata_jcs: None,
                    });
                }
                after = required_field(row, "IndexKey")?.to_owned();
            }

            Ok(EdoPullBatch {
                envelopes,
                next_cursor: EdoCursor {
                    cursor_token: jcs(&json!({ "afterIndexKey": after }))?,
                    overlap_window_seconds: cursor.overlap_window_seconds,
                },
                has_more: rows.len() >= capped_limit as usize,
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
            let signed = Self::signed_content(
                ctx,
                &package.payload_bytes,
                &package.detached_signature_bytes,
            )
            .await?;
            let body = json!({
                "FromBoxId": package.sender_box_id.as_str(),
                "ToBoxId": package.counterparty_participant_id,
                "DocumentAttachments": [{
                    "TypeNamedId": package.document_format_code,
                    "SignedContent": signed
                }]
            });
            self.post_payload(ctx, idempotency_id, &body, false, false)
                .await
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
            let xml = encode_universal_message_xml(&self.policy, ctx.validator, kind, payload)?;
            let dual = matches!(
                kind,
                TechAckKind::DeliveryReceipt | TechAckKind::ClarificationRequest
            ) && ctx.receipt_mode()? == ReceiptMode::DualLegacyAndStandard;

            let mut body = json!({
                "BoxId": target.box_id.as_str(),
                "MessageId": target.message_id,
                "UniversalMessages": [{
                    "ParentEntityId": target.entity_id,
                    "UniversalMessageContent": STANDARD.encode(&xml)
                }]
            });

            if dual {
                let [legacy_xml, legacy_sig] =
                    payload.legacy_receipt_refs.as_ref().ok_or_else(|| {
                        invalid("dual receipt policy requires two legacyReceipt custody refs")
                    })?;
                let xml = ctx
                    .custody
                    .get_blob_stream(&ctx.ctx.org_id, legacy_xml, None, None)
                    .await?;
                let signature = ctx
                    .custody
                    .get_blob_stream(&ctx.ctx.org_id, legacy_sig, None, None)
                    .await?;
                let signed = Self::signed_content(ctx, &xml, &signature).await?;
                let field_key = if kind == TechAckKind::DeliveryReceipt {
                    "Receipts"
                } else {
                    "InvoiceCorrectionRequests"
                };
                body[field_key] = json!([{
                    "ParentEntityId": target.entity_id,
                    "SignedContent": signed
                }]);
            }

            self.post_payload(ctx, idempotency_id, &body, true, dual)
                .await
        })
    }
}
