use super::{LocalCoreEngine, problem_from_core};
use crate::api::{
    BinaryDocumentMeta, CommandEnvelopeDto, CommandReceiptDto, IntentEvent, ProblemDetailsDto,
};
use crate::frb_generated::StreamSink;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string, scan_json_strict,
};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use aifina_store_sqlite::local_authority_anchor::InstanceWriteMode;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

impl LocalCoreEngine {
    /// Returns the current `LocalAuthorityAnchor` write mode (`ACTIVE_WRITER`,
    /// `CLONED_INSTANCE_READ_ONLY`, or `FENCED_RECONCILIATION_MODE`).
    #[must_use]
    pub(crate) fn write_mode(&self) -> InstanceWriteMode {
        self.authority
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mode()
    }

    pub(super) fn local_tenant_context(
        &self,
        correlation_id: CommandReceiptId,
    ) -> Result<TenantCtx, ProblemDetailsDto> {
        let org_suffix = &self.org_id.as_str()[4..];
        let tenant_id =
            TenantId::parse(&format!("{}_{org_suffix}", TenantId::PREFIX)).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:invalid_tenant_id",
                    "aifina.core.invalid_tenant_id",
                    "Tenant Context Error",
                    e.to_string(),
                    None,
                )
            })?;
        let actor_id =
            ActorId::parse(&format!("{}_{org_suffix}", ActorId::PREFIX)).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:invalid_actor_id",
                    "aifina.core.invalid_actor_id",
                    "Actor Context Error",
                    e.to_string(),
                    None,
                )
            })?;
        let session_id =
            SessionId::parse(&format!("{}_{org_suffix}", SessionId::PREFIX)).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:invalid_session_id",
                    "aifina.core.invalid_session_id",
                    "Session Context Error",
                    e.to_string(),
                    None,
                )
            })?;

        Ok(TenantCtx {
            tenant_id,
            org_id: self.org_id.clone(),
            actor_id,
            actor_kind: ActorKind::Human,
            session_id,
            active_role_id: "standalone_owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        })
    }

    pub(crate) async fn read_metadata(
        &self,
        key: String,
        filters: &str,
    ) -> Result<String, ProblemDetailsDto> {
        use aifina_ports::SemanticQuery;
        if key == "/mcp/v1" {
            return self.mcp_loopback(filters).await;
        }
        let invalid = |e: String| {
            problem_from_core(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                e,
            ))
        };
        scan_json_strict(filters.as_bytes()).map_err(|e| invalid(e.to_string()))?;
        let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
        let (view, shape) = ResponseShape::split(&key);
        let report = aifina_store_sqlite::adapters::reports::registered(view);
        let query = crate::adapters::native_request(view.to_owned(), filters, report)
            .map_err(|e| invalid(e.to_string()))?;
        let page = crate::adapters::NativeSemanticQuery(self.host.clone())
            .execute(&ctx, query)
            .await
            .map_err(problem_from_core)?;
        let data = match shape {
            ResponseShape::Rows if report => {
                let mut data = page.data;
                data["nextCursor"] = page.next_cursor.into();
                data
            }
            ResponseShape::Rows => page.data,
            ResponseShape::Page => {
                serde_json::json!({"data": page.data, "nextCursor": page.next_cursor})
            }
        };
        canonicalize_jcs_string(&data).map_err(|e| invalid(e.to_string()))
    }

    pub(crate) async fn dispatch_command(
        &self,
        envelope: CommandEnvelopeDto,
    ) -> Result<CommandReceiptDto, ProblemDetailsDto> {
        if envelope.org_id != self.org_id.as_str() {
            return Err(ProblemDetailsDto::from_parts(
                403,
                "urn:aifina:problem:auth:org_mismatch",
                "aifina.auth.org_mismatch",
                "Organization Boundary Mismatch",
                format!(
                    "envelope org_id '{}' does not match open core org '{}'",
                    envelope.org_id,
                    self.org_id.as_str()
                ),
                None,
            ));
        }

        // Strict Zero-Float lexical scan on incoming JCS payload before parsing JSON.
        scan_json_strict(envelope.payload_jcs.as_bytes()).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:core:invalid_payload",
                "aifina.core.invalid_payload",
                "Invalid Command Payload",
                e.to_string(),
                Some("Submit canonical RFC 8785 JCS without floating-point literals.".to_owned()),
            )
        })?;

        let payload_val: serde_json::Value =
            serde_json::from_str(&envelope.payload_jcs).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:core:invalid_payload",
                    "aifina.core.invalid_payload",
                    "Invalid JSON Payload",
                    e.to_string(),
                    None,
                )
            })?;
        let wrapped_payload = serde_json::json!({
            "__aifina_cmd_envelope_v1": true,
            "expectedVersion": envelope.expected_version,
            "payload": payload_val,
        });

        let correlation_id = CommandReceiptId::parse(&envelope.cmd_id).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:core:invalid_cmd_id",
                "aifina.core.invalid_cmd_id",
                "Invalid Command ID",
                e.to_string(),
                Some("Supply a valid prefixed ULID cmd_01J...".to_owned()),
            )
        })?;

        let ctx = self.local_tenant_context(correlation_id)?;

        if envelope.command_type == "lic.envelope.override" {
            let proof_ok = envelope.actor_proof.as_ref().is_some_and(|p| {
                !p.challenge_id.trim().is_empty() && !p.signature_b64.trim().is_empty()
            });
            if !proof_ok {
                return Err(ProblemDetailsDto::from_parts(
                    403,
                    "urn:aifina:problem:authz:human-proof-required",
                    "aifina.authz.human_proof_required",
                    "HumanActorProof Required",
                    "lic.envelope.override requires a verified HumanActorProof".to_owned(),
                    None,
                ));
            }
        }

        let approval = if envelope.command_type
            == aifina_store_sqlite::adapters::ru_tks::submission_orchestrator::SUBMIT
        {
            Some(
                super::tks_approval::verify(&ctx, &envelope, &payload_val)
                    .map_err(problem_from_core)?,
            )
        } else {
            None
        };
        let draft_approval = if envelope.command_type == aifina_pack_ru_bank::storage::DRAFT {
            let approval = super::tks_approval::payment(&ctx, &envelope, &payload_val)
                .map_err(problem_from_core)?;
            if crate::BANK_CONNECTOR.try_with(|_| ()).is_err() {
                return Err(problem_from_core(
                    ProblemDetails::from_code(
                        "aifina.bank.unavailable",
                        "native bank gateway unavailable",
                    )
                    .with_status(503),
                ));
            }
            Some(approval)
        } else {
            None
        };
        let edo_key =
            aifina_pack_ru_connector::edo_commands::command_ability(&envelope.command_type)
                .map(|_| envelope.idempotency_key.clone());
        let bank_key = matches!(
            envelope.command_type.as_str(),
            aifina_pack_ru_bank::storage::QR
                | aifina_pack_ru_bank::statement::SYNC
                | aifina_pack_ru_bank::storage::DRAFT
        )
        .then(|| envelope.idempotency_key.clone());
        let prediction = if envelope.command_type == aifina_pack_ru_bank::statement::CATEGORIZE
            && let Some(id) = payload_val["txId"].as_str().and_then(|s| s.parse().ok())
        {
            aifina_pack_ru_bank::statement::model::Prediction::request(
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                &ctx,
                &id,
            )
            .await
        } else {
            None
        };
        let dispatch = self.dispatch_with_signing(&ctx, &envelope, &payload_val, wrapped_payload);
        let run = async {
            let receipt = match approval {
                Some(a) => a.run(dispatch).await,
                None => match prediction {
                    Some(prediction) => prediction.run(dispatch).await,
                    None => dispatch.await,
                },
            }
            .map_err(problem_from_core)?;

            if let Some(key) = edo_key {
                self.deliver_edo(&ctx, &key)
                    .await
                    .map_err(problem_from_core)?;
            }
            if let Some(key) = bank_key
                && let Ok(proxy) = crate::BANK_CONNECTOR.try_with(std::sync::Arc::clone)
            {
                let store = aifina_store_sqlite::treasury::SqliteBankStore(
                    self.host.clone(),
                    self.authority.clone(),
                );
                aifina_pack_ru_bank::proxyma::deliver(&store, proxy.as_ref(), &ctx, &key)
                    .await
                    .map_err(problem_from_core)?;
            }

            Ok::<_, ProblemDetailsDto>(receipt)
        };
        let receipt = aifina_pack_ru_bank::proxyma::DRAFT_APPROVAL
            .scope(draft_approval, run)
            .await?;
        let aggregate_id = receipt
            .data
            .get("aggregateId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let new_version = receipt
            .data
            .get("newVersion")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let committed_at_utc_ms = receipt
            .data
            .get("committedAtUtcMs")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);

        Ok(CommandReceiptDto {
            cmd_receipt_id: receipt.cmd_receipt_id.as_str().to_owned(),
            aggregate_id,
            new_version,
            idempotency_replayed: receipt.idempotency_replayed,
            committed_at_utc_ms,
        })
    }

    pub(crate) async fn fetch_ui_schema_v2(
        &self,
        schema_id: &str,
    ) -> Result<String, ProblemDetailsDto> {
        if schema_id.trim().is_empty() {
            return Err(ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:studio:invalid_schema_id",
                "aifina.studio.invalid_schema_id",
                "Invalid UI Schema ID",
                "schema_id must be non-empty".to_owned(),
                None,
            ));
        }
        if let Some(screen) = self.persona_screen(schema_id).await? {
            return Ok(screen);
        }
        if let Some(schema) = super::intake::built_in_screen(schema_id) {
            let doc: serde_json::Value =
                serde_json::from_str(schema).map_err(crate::grid_session::invalid)?;
            return canonicalize_jcs_string(&doc).map_err(crate::grid_session::invalid);
        }
        let doc = serde_json::json!({
            "schemaVersion": "aifina.ui/v2",
            "schemaId": schema_id,
            "revisionId": "cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
            "title": format!("AiFina Managed Form: {schema_id}"),
            "entityRef": "ledger.manual_memo",
            "brandOklch": ["0.62", "0.14", "245"],
            "root": {
                "id": "page_root",
                "component": "AfPage",
                "children": [
                    {
                        "id": "main_form",
                        "component": "AfForm",
                        "columns": 2,
                        "children": [
                            {
                                "id": "amount_field",
                                "component": "AfField",
                                "bind": "/amount",
                                "fieldKind": "money",
                                "label": "Сумма"
                            }
                        ]
                    }
                ]
            }
        });
        canonicalize_jcs_string(&doc).map_err(|e| {
            ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:core:jcs_failed",
                "aifina.core.jcs_failed",
                "JCS Canonicalization Failed",
                e.to_string(),
                None,
            )
        })
    }

    pub(crate) async fn put_attachment_bytes(
        &self,
        bytes: &[u8],
        content_type: &str,
        idempotency_key: &str,
    ) -> Result<String, ProblemDetailsDto> {
        {
            let anchor = self.authority.read().unwrap_or_else(|e| e.into_inner());
            anchor.assert_write_allowed().map_err(problem_from_core)?;
        }

        let receipt = self
            .cas
            .put_immutable_blob(&self.org_id, bytes, content_type, idempotency_key)
            .await
            .map_err(problem_from_core)?;
        Ok(receipt.blob_ref.0)
    }

    pub(crate) async fn load_attachment_bytes(
        &self,
        vault_uri: &str,
        _max_width_px: Option<u32>,
    ) -> Result<Vec<u8>, ProblemDetailsDto> {
        let blob_ref = CustodyBlobRef(vault_uri.to_owned());
        self.cas
            .get_blob_stream(&self.org_id, &blob_ref, None, None)
            .await
            .map_err(problem_from_core)
    }

    pub(crate) async fn render_pdf_a(
        &self,
        template_id: &str,
        document_id: &str,
        standard: &str,
    ) -> Result<(BinaryDocumentMeta, Vec<u8>), ProblemDetailsDto> {
        if template_id == aifina_docs::commands::GET {
            let filters =
                canonicalize_jcs_string(&serde_json::json!({"id":document_id})).map_err(|e| {
                    problem_from_core(ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        e.to_string(),
                    ))
                })?;
            let raw = self
                .read_metadata(aifina_docs::storage::PRINT.into(), &filters)
                .await?;
            let artifact = aifina_pack_ru_connector::primary_print::render_saved(
                &raw,
                aifina_render::StampMode::None,
            )
            .await
            .map_err(problem_from_core)?;
            let meta = BinaryDocumentMeta {
                mime_type: "application/pdf".into(),
                pdf_standard: artifact.profile.label().into(),
                sha256_hex: hex::encode(Sha256::digest(&artifact.pdf_bytes)),
                page_count: u32::try_from(artifact.page_count).map_err(|_| {
                    problem_from_core(ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "too many pages",
                    ))
                })?,
            };
            return Ok((meta, artifact.pdf_bytes));
        }
        let payload = format!(
            "%PDF-1.7\n%AiFina template={template_id} doc={document_id} std={standard}\n%%EOF\n"
        )
        .into_bytes();
        let sha256_hex = hex::encode(Sha256::digest(&payload));
        let meta = BinaryDocumentMeta {
            mime_type: "application/pdf".to_owned(),
            pdf_standard: if standard == "a-3u" {
                "PDF/A-3u".to_owned()
            } else {
                "PDF/A-2u+UA-1".to_owned()
            },
            sha256_hex,
            page_count: 1,
        };
        Ok((meta, payload))
    }

    pub(crate) async fn register_intent_sink(
        &self,
        sink: StreamSink<IntentEvent>,
        cancel: CancellationToken,
    ) -> Result<(), ProblemDetailsDto> {
        let _ = (sink, cancel);
        Ok(())
    }
}

/// Shape of a `read_metadata` answer, chosen by the view key the caller passes.
///
/// The FRB signature is a plain `String`, and rows come back as a bare JSON array (or, for
/// reports, an object that already carries `nextCursor`). Callers that need the keyset cursor of
/// any other list append `#page` to the key and receive `{"data": ..., "nextCursor": ...|null}`
/// instead. Keys without the suffix answer exactly as before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponseShape {
    Rows,
    Page,
}

impl ResponseShape {
    const PAGE_SUFFIX: &'static str = "#page";

    fn split(key: &str) -> (&str, Self) {
        key.strip_suffix(Self::PAGE_SUFFIX)
            .map_or((key, Self::Rows), |view| (view, Self::Page))
    }
}

#[cfg(test)]
mod response_shape_tests {
    use super::ResponseShape;

    #[test]
    fn page_suffix_selects_the_envelope_and_is_not_part_of_the_view() {
        assert_eq!(
            ResponseShape::split("fin.open_items#page"),
            ("fin.open_items", ResponseShape::Page)
        );
        assert_eq!(
            ResponseShape::split("fin.open_items"),
            ("fin.open_items", ResponseShape::Rows)
        );
    }
}
