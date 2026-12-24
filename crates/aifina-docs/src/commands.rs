//! CommandBus and SemanticQuery handlers for the primary-document aggregate.
use crate::{
    invalid, model::PrimaryDocument, ports::PrimaryDocumentRepository,
    scaled_qty_price::validate_document,
};
use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ledger::domain::balance::Resource;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Write-side command key.
pub const SAVE: &str = "docs.save_primary";
/// Single-document semantic view key.
pub const GET: &str = "docs.primary";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveDraftEnvelope {
    expected_draft_revision: i64,
    document: PrimaryDocument,
    #[serde(default)]
    resources: Option<BTreeMap<PrefixedUlid, Resource>>,
}

/// CQRS handlers backed by the supplied transaction port.
pub struct PrimaryDocHandlers<R>(pub R);

impl<R: PrimaryDocumentRepository> CommandBus for PrimaryDocHandlers<R> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if cmd.command_key != SAVE {
                return Err(ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    "unknown primary document command",
                ));
            }
            if !(16..=128).contains(&cmd.idempotency_key.len())
                || !cmd
                    .idempotency_key
                    .bytes()
                    .all(|b| (0x20..=0x7e).contains(&b))
            {
                return Err(invalid("invalid idempotency key"));
            }
            let bytes = canonicalize_jcs_bytes(&cmd.payload).map_err(invalid)?;
            if cmd.payload.get("expectedDraftRevision").is_some() {
                let patch: SaveDraftEnvelope = serde_json::from_slice(&bytes).map_err(invalid)?;
                if patch.expected_draft_revision <= 0 {
                    return Err(invalid("expectedDraftRevision must be positive"));
                }
                validate_document(&patch.document)?;
                return self
                    .0
                    .save_revision(
                        ctx,
                        &cmd.idempotency_key,
                        patch.expected_draft_revision,
                        patch.document,
                        patch.resources,
                    )
                    .await;
            }
            let document: PrimaryDocument = serde_json::from_slice(&bytes).map_err(invalid)?;
            validate_document(&document)?;
            self.0.save(ctx, &cmd.idempotency_key, document).await
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentFilter {
    id: DocumentId,
}

impl<R: PrimaryDocumentRepository> SemanticQuery for PrimaryDocHandlers<R> {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            if query.view_key != GET {
                return Err(ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    "unknown primary document view",
                ));
            }
            if query.cursor.is_some() || query.limit == 0 {
                return Err(invalid(
                    "single-document view requires a positive limit and no cursor",
                ));
            }
            let filter: DocumentFilter = serde_json::from_value(query.filters).map_err(invalid)?;
            let document = self.0.get(ctx, &filter.id).await?.ok_or_else(|| {
                ProblemDetails::from_code("aifina.resource.not_found", "primary document not found")
            })?;
            let bytes = canonicalize_jcs_bytes(&document).map_err(invalid)?;
            Ok(QueryPage {
                data: serde_json::from_slice(&bytes).map_err(invalid)?,
                next_cursor: None,
            })
        })
    }
}
