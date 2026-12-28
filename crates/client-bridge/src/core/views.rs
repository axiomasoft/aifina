use super::{LocalCoreEngine, problem_from_core};
use crate::api::{IntentEvent, ProblemDetailsDto};
use crate::frb_generated::StreamSink;
use aifina_core::{CommandReceiptId, ProblemDetails, canonicalize_jcs_string, scan_json_strict};
use tokio_util::sync::CancellationToken;

impl LocalCoreEngine {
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
        if key == "cancel_ai_run" {
            let params: serde_json::Value =
                serde_json::from_str(filters).map_err(|e| invalid(e.to_string()))?;
            let request = canonicalize_jcs_string(&serde_json::json!({
                "jsonrpc":"2.0","id":"cancel","method":"cancel_ai_run","params":params
            }))
            .map_err(|e| invalid(e.to_string()))?;
            return self.mcp_loopback(&request).await;
        }
        let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
        if key == super::action_recovery::VIEW_KEY {
            let has_bank = crate::BANK_CONNECTOR.try_with(|_| ()).is_ok();
            let has_ukep = crate::UKEP_CONNECTOR.try_with(|_| ()).is_ok();
            return super::action_recovery::read_action_result(
                &self.host, &ctx, filters, has_bank, has_ukep,
            )
            .await
            .map_err(problem_from_core);
        }
        if key == super::holding_snapshot::VIEW_KEY || key == super::holding_snapshot::PAGE_VIEW_KEY
        {
            return super::holding_snapshot::read_holding_consolidated(
                &self.host, &ctx, filters, &self.dek,
            )
            .await
            .map_err(problem_from_core);
        }
        if key == super::bank_import::CAPABILITIES_VIEW {
            let has_bank_connector = crate::BANK_CONNECTOR.try_with(|_| ()).is_ok();
            return super::bank_import::capabilities_json(
                &super::bank_import::active_policy(),
                has_bank_connector,
            )
            .map_err(problem_from_core);
        }
        let filters = super::bank_import::guard_and_normalize_query(
            &key,
            filters,
            &super::bank_import::active_policy(),
        )
        .map_err(problem_from_core)?;
        let export = matches!(key.as_str(), "reports.osv.pdf" | "reports.osv.xlsx");
        let (view, shape) = ResponseShape::split(if export { "reports.osv" } else { &key });
        let report = aifina_store_sqlite::adapters::reports::registered(view);
        let query = crate::adapters::native_request(view.to_owned(), &filters, report)
            .map_err(|e| invalid(e.to_string()))?;
        let page = crate::adapters::NativeSemanticQuery(self.host.clone())
            .execute(&ctx, query)
            .await
            .map_err(problem_from_core)?;
        if export {
            use base64::{Engine, engine::general_purpose::STANDARD};
            if page.next_cursor.is_some() {
                return Err(invalid("Narrow the report period".into()));
            }
            let rows = page.data["rows"]
                .as_array()
                .ok_or_else(|| invalid("Missing report rows".into()))?;
            let mark = if self
                .host
                .with_tenant_reader(&ctx, super::write_problem, super::onboarding::is_demo)
                .await
                .map_err(problem_from_core)?
            {
                "ДЕМО-РЕЖИМ"
            } else {
                ctx.org_id.as_str()
            };
            let bytes = aifina_render::skd_pivot_xlsx::render_report(
                "Trial balance",
                mark,
                rows,
                key.ends_with(".pdf"),
            )
            .map_err(|e| invalid(e.to_string()))?;
            return canonicalize_jcs_string(&serde_json::json!({"content":STANDARD.encode(bytes)}))
                .map_err(|e| invalid(e.to_string()));
        }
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
        if schema_id == "ledger.manual_memo" {
            use aifina_ports::UiSchemaProvider;
            let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
            let doc = aifina_studio::adapters::AccountCard
                .get_ui_schema(&ctx, schema_id)
                .await
                .map_err(problem_from_core)?;
            return canonicalize_jcs_string(&doc.schema_json).map_err(crate::grid_session::invalid);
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
