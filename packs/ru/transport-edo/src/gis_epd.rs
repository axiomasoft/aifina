//! GIS EPD electronic shipping titles (`T1..=T6`) transport plugin.

use std::sync::Arc;

use erp_sdk_edo::{
    EdoCursor, EdoOperatorPlugin, EdoPullBatch, EdoTransportCtx, EnvelopeRef, EnvelopeState,
    MailboxId, OperatorCode, OperatorDispatchReceipt, OutboundDocumentPackage, PulledEnvelope,
    RoutingPreflight, TechAckKind, TechAckPayload,
    domain::{invalid, upstream},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails};
use aifina_ports::{BoxFuture, HumanActorProof};
use serde_json::{Value, json};

use crate::policy::RuEdoPolicy;

/// GIS EPD gateway adapter implementing [`EdoOperatorPlugin`] for electronic waybill titles `T1..T6`.
#[derive(Clone, Debug)]
pub struct GisEpdPlugin {
    policy: Arc<RuEdoPolicy>,
}

impl GisEpdPlugin {
    /// Canonical lowercase operator code (`"gis_epd"`).
    pub const OPERATOR_CODE: &'static str = "gis_epd";

    /// Constructs a GIS EPD plugin using `policy`.
    #[must_use]
    pub fn new(policy: Arc<RuEdoPolicy>) -> Self {
        Self { policy }
    }
}

fn required_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, ProblemDetails> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| upstream(format!("missing GIS EPD field `{key}`")))
}

fn required_array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, ProblemDetails> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| upstream(format!("missing GIS EPD array `{key}`")))
}

impl EdoOperatorPlugin for GisEpdPlugin {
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
                max_documents_per_envelope: self.policy.roaming_max_documents_per_envelope,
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
            let limit_str = limit.to_string();
            let url = ctx.build_pinned_url(
                "/titles",
                &[
                    ("boxId", mailbox.as_str()),
                    ("after", &cursor.cursor_token),
                    ("limit", &limit_str),
                ],
            )?;
            let page = ctx.send_json(url, None).await?;
            let mut envelopes = Vec::new();
            for title in required_array(&page, "titles")? {
                let code = required_field(title, "title")?;
                if !matches!(code, "T1" | "T2" | "T3" | "T4" | "T5" | "T6") {
                    return Err(upstream(format!(
                        "unknown GIS EPD transport title `{code}`"
                    )));
                }
                let entity_id = required_field(title, "entityId")?;
                let xml_bytes = STANDARD
                    .decode(required_field(title, "content")?)
                    .map_err(upstream)?;
                let blob_ref = ctx
                    .put_custody_blob(&xml_bytes, "application/xml", entity_id)
                    .await?;
                let document_id = title["documentId"]
                    .as_str()
                    .map(DocumentId::parse)
                    .transpose()
                    .map_err(invalid)?;
                envelopes.push(PulledEnvelope {
                    event_id: entity_id.to_owned(),
                    document_id,
                    counterparty_participant_id: required_field(title, "participant")?.to_owned(),
                    message_id: required_field(title, "messageId")?.to_owned(),
                    entity_id: entity_id.to_owned(),
                    state: EnvelopeState::InReceivedRaw,
                    custody_refs: vec![blob_ref],
                    occurred_at_epoch_seconds: ctx.now.as_second(),
                    metadata_jcs: None,
                });
            }
            let next_cursor: EdoCursor =
                serde_json::from_value(page["nextCursor"].clone()).map_err(upstream)?;
            let has_more = page["hasMore"]
                .as_bool()
                .ok_or_else(|| upstream("missing GIS EPD `hasMore` flag"))?;
            Ok(EdoPullBatch {
                envelopes,
                next_cursor,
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
                "boxId": package.sender_box_id.as_str(),
                "participant": package.counterparty_participant_id,
                "format": package.document_format_code,
                "content": STANDARD.encode(&package.payload_bytes),
                "signature": STANDARD.encode(&package.detached_signature_bytes)
            });
            let url =
                ctx.build_pinned_url("/titles", &[("operationId", idempotency_id.as_str())])?;
            let resp = ctx.send_json(url, Some(&body)).await?;
            serde_json::from_value(resp).map_err(upstream)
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
                "boxId": target.box_id.as_str(),
                "messageId": target.message_id,
                "entityId": target.entity_id,
                "ackKind": kind,
                "reasonText": payload.reason_text
            });
            let url =
                ctx.build_pinned_url("/titles", &[("operationId", idempotency_id.as_str())])?;
            let resp = ctx.send_json(url, Some(&body)).await?;
            serde_json::from_value(resp).map_err(upstream)
        })
    }
}
