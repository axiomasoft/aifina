//! Ledger and graph adapters enlisted in the same externally owned receipt transaction.
use crate::{invalid, model::PrimaryDocument, storage};
use aifina_core::{DocumentId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ledger::ports::DocumentRepository;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, DualDbSqlTx, QueryRequest,
    SemanticQuery,
};
use aifina_tax::ports::TaxStorePort;
use serde_json::json;

/// Borrow the same connection for the ledger, normalized graph and local number series.
pub trait PrimaryTransaction: DocumentRepository {
    /// Dialect for exact numeric bindings.
    const POSTGRES: bool;
    /// Existing transaction-bound row adapter.
    fn data(&mut self) -> impl TaxStorePort;
    /// Writer's numbering subseries.
    fn writer_node(&self) -> Result<String, ProblemDetails>;
}

/// Stage the operation before the host's outbox and receipt CAS.
pub async fn command<T: PrimaryTransaction>(
    tx: &mut T,
    ctx: &TenantCtx,
    key: &str,
    v: &str,
    idempotency: &str,
) -> Result<String, ProblemDetails> {
    if key == storage::COMPENSATE_STOCK {
        return storage::compensation::compensate(tx, ctx, v, idempotency).await;
    }
    if key == storage::COMPLETE_REPLACEMENT {
        return storage::replacement::complete(tx, ctx, v, idempotency).await;
    }
    let id = if key == storage::POST {
        let post: storage::Post = serde_json::from_str(v).map_err(invalid)?;
        aifina_tax::adapters::dispatch::verify_org(&mut tx.data(), ctx).await?;
        let (date, currency) =
            storage::lock(tx, &post.doc_id, post.expected_draft_revision).await?;
        let doc = storage::load(&mut tx.data(), ctx, &post.doc_id).await?;
        if date != doc.header.economic_date || currency != doc.header.totals.gross.currency {
            return Err(invalid("ledger date or currency mismatch"));
        }
        let policy = storage::load_posting_policy(&mut tx.data(), ctx).await?;
        storage::verify_preview_token(
            &mut tx.data(),
            ctx,
            &doc,
            post.expected_draft_revision,
            &policy,
            &post.resources,
            post.preview_token.as_deref(),
        )
        .await?;
        let binding = crate::workbench::PostBinding::new(&ctx.org_id, idempotency, v, &post)?;
        let moves = storage::movements(&mut tx.data(), ctx, &doc, &post)
            .await
            .map_err(|error| binding.field_error(error))?;
        let base_group =
            storage::build_base_posting_group(&mut tx.data(), ctx, &doc, date, currency, &policy)
                .await?;
        tx.post_with_hooks(&post.doc_id, date, currency, base_group, idempotency)
            .await?;
        storage::save_posted_resources(&mut tx.data(), ctx, &post.doc_id, &post.resources).await?;
        let node = tx.writer_node()?;
        if policy.is_mandatory() {
            let sealed_count = storage::verify_mandatory_sealed_group(
                &mut tx.data(),
                ctx,
                &doc,
                date,
                currency,
                &policy,
            )
            .await?;
            storage::post_requiring_sealed_group(
                tx,
                storage::SealedPostTarget {
                    doc_id: &post.doc_id,
                    expected_draft_revision: post.expected_draft_revision,
                    date,
                    node: &node,
                    key: idempotency,
                },
                moves,
                sealed_count,
            )
            .await?;
        } else {
            storage::post(tx, &post, date, &node, idempotency, moves).await?;
        }
        return canonicalize_jcs_string(&binding).map_err(invalid);
    } else {
        let (doc, mode) = storage::prepare(&mut tx.data(), ctx, key, v).await?;
        let h = &doc.header;
        match mode {
            storage::SaveMode::Update {
                expected_revision,
                resources,
            } => {
                let (date, currency) = match storage::lock(tx, &h.id, expected_revision).await {
                    Ok(v) => v,
                    Err(err) if err.code == "aifina.ledger.draft_revision_conflict" => {
                        return Err(storage::draft_conflict(
                            &mut tx.data(),
                            ctx,
                            &doc,
                            expected_revision,
                            resources.as_ref(),
                        )
                        .await);
                    }
                    Err(err) => return Err(err),
                };
                if date != h.economic_date || currency != h.totals.net.currency {
                    return Err(invalid("ledger date or currency mismatch"));
                }
                storage::replace(&mut tx.data(), ctx, &doc, T::POSTGRES, resources.as_ref())
                    .await?;
                tx.finish_patch(&h.id, expected_revision, h.totals.gross, h.totals.vat)
                    .await?;
                return canonicalize_jcs_string(&json!({
                    "aggregateId": h.id,
                    "draftRevision": expected_revision + 1
                }))
                .map_err(invalid);
            }
            storage::SaveMode::Create(new) => {
                tx.create(&new.ledger).await?;
                tx.data()
                    .execute(
                        "UPDATE doc_header SET ext=$3 WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
                        vec![
                            ctx.org_id.as_str().into(),
                            new.ledger.doc_id.as_str().into(),
                            new.snapshot.into(),
                        ],
                    )
                    .await?;
                let (date, currency) = storage::lock(tx, &h.id, 0).await?;
                if date != h.economic_date || currency != h.totals.net.currency {
                    return Err(invalid("ledger date or currency mismatch"));
                }
                storage::save(&mut tx.data(), ctx, &doc, T::POSTGRES, new.agreement).await?;
                tx.finish_patch(&h.id, 0, h.totals.gross, h.totals.vat)
                    .await?;
                let binding = crate::workbench::create_binding(&ctx.org_id, idempotency, v, &h.id)?;
                return canonicalize_jcs_string(&binding).map_err(invalid);
            }
            storage::SaveMode::LegacyInsert => {
                let (date, currency) = storage::lock(tx, &h.id, 0).await?;
                if date != h.economic_date || currency != h.totals.net.currency {
                    return Err(invalid("ledger date or currency mismatch"));
                }
                storage::save(&mut tx.data(), ctx, &doc, T::POSTGRES, None).await?;
                tx.finish_patch(&h.id, 0, h.totals.gross, h.totals.vat)
                    .await?;
                h.id.clone()
            }
        }
    };
    canonicalize_jcs_string(&json!({"aggregateId":id})).map_err(invalid)
}

/// Typed repository over the configured PG or standalone CQRS host, retaining receipt admission.
pub struct CqrsRepository<'a> {
    /// Admitted production command bus.
    pub commands: &'a dyn CommandBus,
    /// Tenant-scoped production query router.
    pub queries: &'a dyn SemanticQuery,
}
impl crate::ports::PrimaryDocumentRepository for CqrsRepository<'_> {
    fn save<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        document: PrimaryDocument,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let cmd = CommandEnvelope {
                command_key: crate::commands::SAVE.into(),
                idempotency_key: key.into(),
                payload: serde_json::to_value(document).map_err(invalid)?,
            };
            self.commands.dispatch(ctx, cmd).await
        })
    }
    fn save_revision<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        expected_draft_revision: i64,
        document: PrimaryDocument,
        resources: Option<
            std::collections::BTreeMap<
                aifina_core::PrefixedUlid,
                aifina_ledger::domain::balance::Resource,
            >,
        >,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let mut payload = json!({
                "expectedDraftRevision": expected_draft_revision,
                "document": document,
            });
            if let (Some(map), Some(obj)) = (resources, payload.as_object_mut()) {
                obj.insert(
                    "resources".into(),
                    serde_json::to_value(map).map_err(invalid)?,
                );
            }
            let cmd = CommandEnvelope {
                command_key: crate::commands::SAVE.into(),
                idempotency_key: key.into(),
                payload,
            };
            self.commands.dispatch(ctx, cmd).await
        })
    }
    fn get<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<PrimaryDocument>, ProblemDetails>> {
        Box::pin(async move {
            let query = QueryRequest {
                view_key: crate::commands::GET.into(),
                filters: json!({"id":id}),
                limit: 1,
                cursor: None,
            };
            match self.queries.execute(ctx, query).await {
                Ok(page) => serde_json::from_value(page.data).map(Some).map_err(invalid),
                Err(p) if p.status == 404 => Ok(None),
                Err(p) => Err(p),
            }
        })
    }
}
