//! HTTP endpoints exposing the dogfooded `aifina-sdk` module, metadata, universal dynamic
//! CRUD/Post/Unpost/Derive/Lookup/Form/List/Report/Print APIs, navigation, UI slots, and webhooks.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{BusinessDate, DocumentId, ProblemDetails};
use aifina_sdk::aifina_sdk_domain::{
    DocumentDerivationLink, DocumentDerivationPort, DocumentStatusTransition, DomainTxReceipt,
    PostingTransaction, PrintFormPort, PrintRenderRequest, ReportQueryPort, ReportQueryRequest,
};
use aifina_sdk::aifina_sdk_metadata::{
    CatalogSpec, DocumentSpec, MetadataBundle, ObjectOperation, ObjectPermissionSpec,
    PrintOutputFormat,
};
use aifina_sdk::aifina_sdk_workflow::DocumentStatus;
use aifina_sdk::erp_sdk_ports::{InboxClaimVerdict, InboxPort};
use aifina_store_sqlite::sdk_adapters::{DynamicObjectRecord, doc_cas};
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use erp_sdk_authz::{PolicySnapshotProvider, ScopePolicySnapshot};
use erp_sdk_studio::application::metadata_ui_compiler::{
    ListViewSpec, compile_catalog_form, compile_document_form, compile_list_view,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::middleware::PipelineRequestContext;
use crate::router::{ActiveTxCommitGuard, ApiState};
use crate::wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response};

pub(crate) const WASM_PLUGIN_PATH: &str = "/api/v1/sdk/plugins/wasm";

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/sdk/modules", get(list_modules))
        .route("/api/v1/sdk/metadata", get(get_metadata))
        .route("/api/v1/sdk/ui/navigation", get(get_navigation))
        .route("/api/v1/sdk/ui/catalogue", get(get_ui_catalogue))
        .route("/api/v1/sdk/ui/slots/{slot_id}", get(get_slot))
        .route(
            "/api/v1/sdk/webhooks/{module_id}/{hook_key}",
            post(handle_inbound_webhook),
        )
        // Universal MetadataRegistry-driven CRUD, document lifecycle, UI, reports & print API
        .route(
            "/api/v1/sdk/objects/{object_key}",
            get(list_objects).post(create_object),
        )
        .route(
            "/api/v1/sdk/objects/{object_key}/lookup",
            get(lookup_objects),
        )
        .route(
            "/api/v1/sdk/objects/{object_key}/{id}",
            get(get_object).patch(patch_object).delete(delete_object),
        )
        .route(
            "/api/v1/sdk/documents/{doc_key}/{id}/post",
            post(post_document),
        )
        .route(
            "/api/v1/sdk/documents/{doc_key}/{id}/unpost",
            post(unpost_document),
        )
        .route(
            "/api/v1/sdk/documents/{doc_key}/{id}/derive",
            post(derive_document),
        )
        .route("/api/v1/sdk/forms/{object_key}/{kind}", get(get_form))
        .route("/api/v1/sdk/lists/{object_key}", get(get_list_view))
        .route("/api/v1/sdk/reports/{report_key}/run", post(run_report))
        .route("/api/v1/sdk/print/{template_key}", post(render_print))
        .route(WASM_PLUGIN_PATH, post(load_wasm_plugin_http))
}

#[derive(Debug, Default, Deserialize)]
struct ListQuery {
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteQuery {
    expected_version: u32,
}

enum ResolvedEntity<'a> {
    Catalog(&'a CatalogSpec),
    Document(&'a DocumentSpec),
}

impl ResolvedEntity<'_> {
    fn is_document(&self) -> bool {
        matches!(self, Self::Document(_))
    }
}

fn find_entity<'a>(bundle: &'a MetadataBundle, key: &str) -> Option<ResolvedEntity<'a>> {
    if let Some(cat) = bundle.catalogs.iter().find(|c| c.key == key) {
        return Some(ResolvedEntity::Catalog(cat));
    }
    bundle
        .documents
        .iter()
        .find(|d| d.key == key)
        .map(ResolvedEntity::Document)
}

fn required_ability_for(perm: &ObjectPermissionSpec, op: ObjectOperation) -> Option<&str> {
    match op {
        ObjectOperation::Read => perm.read.as_deref(),
        ObjectOperation::Create => perm.create.as_deref(),
        ObjectOperation::Update => perm.update.as_deref(),
        ObjectOperation::Delete => perm.delete.as_deref(),
        ObjectOperation::Post => perm.post.as_deref(),
        ObjectOperation::Unpost => perm.unpost.as_deref(),
        ObjectOperation::Export => perm.export.as_deref(),
    }
}

fn permission_for(s: &ApiState, object_key: &str) -> Option<ObjectPermissionSpec> {
    s.sdk_runtime.object_permission(object_key)
}

fn check_object_op(
    s: &ApiState,
    entity: &ResolvedEntity<'_>,
    object_key: &str,
    op: ObjectOperation,
    snapshot: &ScopePolicySnapshot,
) -> Result<(), ProblemDetails> {
    if let Some(perm) = permission_for(s, object_key) {
        if let Some(ability) = required_ability_for(&perm, op)
            && !snapshot.granted_abilities.has(ability)
        {
            return Err(ProblemDetails::from_code(
                "aifina.authz.forbidden",
                format!("missing required ability `{ability}` for {op:?} on `{object_key}`"),
            )
            .with_status(403));
        }
        return Ok(());
    }
    let access = match entity {
        ResolvedEntity::Catalog(c) => &c.access,
        ResolvedEntity::Document(d) => &d.access,
    };
    check_access_requirement(access, snapshot)
}

fn can_view_field(
    perm: Option<&ObjectPermissionSpec>,
    field_key: &str,
    snapshot: &ScopePolicySnapshot,
) -> bool {
    let Some(p) = perm else { return true };
    let Some(fp) = p.fields.iter().find(|f| f.field_key == field_key) else {
        return true;
    };
    if fp.visible {
        return true;
    }
    fp.view_ability
        .as_deref()
        .is_some_and(|ab| snapshot.granted_abilities.has(ab))
}

fn can_edit_field(
    perm: Option<&ObjectPermissionSpec>,
    field_key: &str,
    snapshot: &ScopePolicySnapshot,
) -> bool {
    let Some(p) = perm else { return true };
    let Some(fp) = p.fields.iter().find(|f| f.field_key == field_key) else {
        return true;
    };
    if fp.editable {
        return true;
    }
    fp.edit_ability
        .as_deref()
        .is_some_and(|ab| snapshot.granted_abilities.has(ab))
}

fn apply_fls_to_record(
    mut rec: DynamicObjectRecord,
    perm: Option<&ObjectPermissionSpec>,
    snapshot: &ScopePolicySnapshot,
) -> DynamicObjectRecord {
    if let Some(p) = perm {
        rec.fields.retain(|k, v| {
            let Some(fp) = p.fields.iter().find(|f| f.field_key == *k) else {
                return true;
            };
            if !fp.visible {
                let allowed = fp
                    .view_ability
                    .as_deref()
                    .is_some_and(|ab| snapshot.granted_abilities.has(ab));
                if !allowed {
                    return false;
                }
            }
            if fp.masked {
                let unmask = fp
                    .unmask_ability
                    .as_deref()
                    .is_some_and(|ab| snapshot.granted_abilities.has(ab));
                if !unmask {
                    *v = json!("***");
                }
            }
            true
        });
    }
    rec
}

fn validate_write_fields(
    payload: &Value,
    perm: Option<&ObjectPermissionSpec>,
    snapshot: &ScopePolicySnapshot,
) -> Result<(), ProblemDetails> {
    let Some(fields) = payload.get("fields").and_then(Value::as_object) else {
        return Ok(());
    };
    for key in fields.keys() {
        if !can_edit_field(perm, key, snapshot) {
            return Err(ProblemDetails::from_code(
                "aifina.authz.fls_write_denied",
                format!("caller lacks write permission for field `{key}`"),
            )
            .with_status(403));
        }
    }
    Ok(())
}

fn check_access_requirement(
    req: &aifina_core::AccessRequirement,
    snapshot: &ScopePolicySnapshot,
) -> Result<(), ProblemDetails> {
    for ab in &req.required_abilities {
        if !snapshot.granted_abilities.has(ab) {
            return Err(ProblemDetails::from_code(
                "aifina.authz.forbidden",
                format!("missing required ability `{ab}`"),
            )
            .with_status(403));
        }
    }
    if !req.any_ability.is_empty()
        && !req
            .any_ability
            .iter()
            .any(|ab| snapshot.granted_abilities.has(ab))
    {
        return Err(ProblemDetails::from_code(
            "aifina.authz.forbidden",
            "caller lacks any required ability",
        )
        .with_status(403));
    }
    Ok(())
}

async fn resolve_snapshot(
    s: &ApiState,
    ctx: &PipelineRequestContext,
) -> Result<ScopePolicySnapshot, ProblemDetails> {
    let snap = s
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(&ctx.tenant_ctx)
        .await?;
    if ctx.tenant_ctx.policy_epoch != snap.expected_policy_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            format!(
                "caller policy_epoch {} != expected {}",
                ctx.tenant_ctx.policy_epoch, snap.expected_policy_epoch
            ),
        )
        .with_status(409));
    }
    Ok(snap)
}

fn not_found_entity(object_key: &str) -> Response<Body> {
    jcs_problem_response(
        &ProblemDetails::from_code(
            "aifina.metadata.object_not_found",
            format!("metadata object `{object_key}` is not registered"),
        )
        .with_status(404),
    )
}

async fn run_cas_mutation<F, Fut>(
    s: Arc<ApiState>,
    ctx: &PipelineRequestContext,
    f: F,
) -> Response<Body>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(StatusCode, Value), ProblemDetails>>,
{
    let Some(claim) = ctx.idempotency_claim.clone() else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.idempotency.key_missing",
                "Missing Idempotency-Key header for mutating SDK operation",
            )
            .with_status(400),
        );
    };
    let mut tx_guard = ActiveTxCommitGuard::enter(
        Arc::clone(&s),
        ctx.tenant_ctx.org_id.as_str().to_owned(),
        &claim,
    );
    if let Err(prob) = s.idempotency.begin_commit_cas(
        ctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
    ) {
        return jcs_problem_response(&prob);
    }
    tx_guard.arm_ambiguous();

    match f().await {
        Ok((status, data)) => {
            let body = SuccessEnvelope {
                data,
                meta: ResponseMeta {
                    request_id: ctx.tenant_ctx.correlation_id.to_string(),
                    cmd_receipt_id: Some(claim.cmd_receipt_id.to_string()),
                    idempotency_replayed: false,
                    policy_epoch: ctx.tenant_ctx.policy_epoch,
                    next_cursor: None,
                },
            };
            let frozen_jcs = match aifina_core::canonicalize_jcs_string(&body) {
                Ok(raw) => raw,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.sdk.invalid_receipt",
                        e.to_string(),
                    ));
                }
            };
            if let Err(prob) = s.idempotency.commit_cas(
                ctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
                crate::idempotency::StoredReceiptOutcome::UnaryJson {
                    status_code: status.as_u16(),
                    cached_response_jcs: frozen_jcs.clone(),
                },
            ) {
                return jcs_problem_response(&prob);
            }
            tx_guard.disarm();
            Response::builder()
                .status(status)
                .header(
                    axum::http::header::CONTENT_TYPE,
                    crate::wire::JSON_CONTENT_TYPE,
                )
                .header("X-Idempotency-Replayed", "false")
                .body(Body::from(frozen_jcs.into_bytes()))
                .unwrap_or_else(|_| jcs_json_response(status, &body, &[]))
        }
        Err(problem) => {
            if problem.status < 500
                && let Ok(frozen_jcs) = aifina_core::canonicalize_jcs_string(&problem)
                && s.idempotency
                    .commit_cas(
                        ctx.tenant_ctx.org_id.as_str(),
                        &claim.command_key,
                        &claim.idempotency_key,
                        &claim.lease_token,
                        crate::idempotency::StoredReceiptOutcome::UnaryJson {
                            status_code: problem.status,
                            cached_response_jcs: frozen_jcs,
                        },
                    )
                    .is_ok()
            {
                tx_guard.disarm();
            }
            jcs_problem_response(&problem)
        }
    }
}

async fn db_list(
    s: &ApiState,
    ctx: &PipelineRequestContext,
    object_key: &str,
    is_document: bool,
    q: Option<&str>,
    limit: usize,
) -> Result<Vec<DynamicObjectRecord>, ProblemDetails> {
    if let Some(pg) = s.sdk_runtime.pg_domain_bundle() {
        return aifina_store_pg::sdk_adapters::metadata_ddl::sdk_object_list(
            &pg.pool,
            &ctx.tenant_ctx,
            object_key,
            is_document,
            q,
            limit,
        )
        .await;
    }
    let sq = s.sdk_runtime.sqlite_domain_bundle().ok_or_else(|| {
        ProblemDetails::from_code("aifina.storage.uninitialized", "no active SDK store")
            .with_status(503)
    })?;
    aifina_store_sqlite::sdk_adapters::metadata_ddl::sdk_object_list(
        &sq.host,
        &ctx.tenant_ctx,
        object_key,
        is_document,
        q,
        limit,
    )
    .await
}

async fn db_get(
    s: &ApiState,
    ctx: &PipelineRequestContext,
    object_key: &str,
    id: &str,
    is_document: bool,
) -> Result<Option<DynamicObjectRecord>, ProblemDetails> {
    if let Some(pg) = s.sdk_runtime.pg_domain_bundle() {
        return aifina_store_pg::sdk_adapters::metadata_ddl::sdk_object_get(
            &pg.pool,
            &ctx.tenant_ctx,
            object_key,
            id,
            is_document,
        )
        .await;
    }
    let sq = s.sdk_runtime.sqlite_domain_bundle().ok_or_else(|| {
        ProblemDetails::from_code("aifina.storage.uninitialized", "no active SDK store")
            .with_status(503)
    })?;
    aifina_store_sqlite::sdk_adapters::metadata_ddl::sdk_object_get(
        &sq.host,
        &ctx.tenant_ctx,
        object_key,
        id,
        is_document,
    )
    .await
}

async fn db_create(
    s: &ApiState,
    ctx: &PipelineRequestContext,
    object_key: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
    if let Some(pg) = s.sdk_runtime.pg_domain_bundle() {
        return aifina_store_pg::sdk_adapters::metadata_ddl::sdk_object_create(
            &pg.pool,
            &ctx.tenant_ctx,
            object_key,
            is_document,
            payload,
        )
        .await;
    }
    let sq = s.sdk_runtime.sqlite_domain_bundle().ok_or_else(|| {
        ProblemDetails::from_code("aifina.storage.uninitialized", "no active SDK store")
            .with_status(503)
    })?;
    aifina_store_sqlite::sdk_adapters::metadata_ddl::sdk_object_create(
        &sq.host,
        &ctx.tenant_ctx,
        object_key,
        is_document,
        payload,
    )
    .await
}

async fn db_patch(
    s: &ApiState,
    ctx: &PipelineRequestContext,
    object_key: &str,
    id: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
    if let Some(pg) = s.sdk_runtime.pg_domain_bundle() {
        return aifina_store_pg::sdk_adapters::metadata_ddl::sdk_object_patch(
            &pg.pool,
            &ctx.tenant_ctx,
            object_key,
            id,
            is_document,
            payload,
        )
        .await;
    }
    let sq = s.sdk_runtime.sqlite_domain_bundle().ok_or_else(|| {
        ProblemDetails::from_code("aifina.storage.uninitialized", "no active SDK store")
            .with_status(503)
    })?;
    aifina_store_sqlite::sdk_adapters::metadata_ddl::sdk_object_patch(
        &sq.host,
        &ctx.tenant_ctx,
        object_key,
        id,
        is_document,
        payload,
    )
    .await
}

async fn db_delete(
    s: &ApiState,
    ctx: &PipelineRequestContext,
    object_key: &str,
    id: &str,
    is_document: bool,
    expected_version: u32,
) -> Result<bool, ProblemDetails> {
    if let Some(pg) = s.sdk_runtime.pg_domain_bundle() {
        return aifina_store_pg::sdk_adapters::metadata_ddl::sdk_object_delete(
            &pg.pool,
            &ctx.tenant_ctx,
            object_key,
            id,
            is_document,
            expected_version,
        )
        .await;
    }
    let sq = s.sdk_runtime.sqlite_domain_bundle().ok_or_else(|| {
        ProblemDetails::from_code("aifina.storage.uninitialized", "no active SDK store")
            .with_status(503)
    })?;
    aifina_store_sqlite::sdk_adapters::metadata_ddl::sdk_object_delete(
        &sq.host,
        &ctx.tenant_ctx,
        object_key,
        id,
        is_document,
        expected_version,
    )
    .await
}

async fn db_lookup(
    s: &ApiState,
    ctx: &PipelineRequestContext,
    object_key: &str,
    q: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, ProblemDetails> {
    if let Some(pg) = s.sdk_runtime.pg_domain_bundle() {
        return aifina_store_pg::sdk_adapters::metadata_ddl::sdk_object_lookup(
            &pg.pool,
            &ctx.tenant_ctx,
            object_key,
            q,
            limit,
        )
        .await;
    }
    let sq = s.sdk_runtime.sqlite_domain_bundle().ok_or_else(|| {
        ProblemDetails::from_code("aifina.storage.uninitialized", "no active SDK store")
            .with_status(503)
    })?;
    aifina_store_sqlite::sdk_adapters::metadata_ddl::sdk_object_lookup(
        &sq.host,
        &ctx.tenant_ctx,
        object_key,
        q,
        limit,
    )
    .await
}

// -----------------------------------------------------------------------------
// Existing SDK introspection / UI / webhook endpoints
// -----------------------------------------------------------------------------

async fn get_metadata(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let snapshot = s.sdk_runtime.host.metadata_snapshot();
    jcs_json_response(StatusCode::OK, &snapshot, &[])
}

async fn list_modules(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let payload = json!({
        "modules": s.sdk_runtime.host.health_report(),
        "services": s.sdk_runtime.host.services().diagnostics(),
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn get_navigation(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let nav = s
        .sdk_runtime
        .host
        .ui_registry()
        .resolve_navigation(&ctx.tenant_ctx, &snapshot);
    jcs_json_response(StatusCode::OK, &nav, &[])
}

async fn get_slot(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(slot_id): Path<String>,
) -> Response<Body> {
    if let Err(err) = aifina_core::ui_ext::validate_slot_id(&slot_id) {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", err.detail)
                .with_status(400),
        );
    }
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let contributions =
        s.sdk_runtime
            .host
            .ui_registry()
            .resolve_slot(&slot_id, &ctx.tenant_ctx, &snapshot);
    let payload = json!({
        "slotId": slot_id,
        "contributions": contributions,
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn get_ui_catalogue(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let epochs_raw = s.sdk_runtime.module_epochs_snapshot();
    let epochs: Vec<Value> = epochs_raw
        .iter()
        .map(|e| {
            let state_str = match e.status {
                aifina_core::ModuleEpochStatus::Active => "ACTIVE",
                aifina_core::ModuleEpochStatus::Parked => "PARKED",
                aifina_core::ModuleEpochStatus::SecurityRevoked => "SECURITY_REVOKED",
            };
            json!({
                "moduleId": e.module_id.as_str(),
                "generation": e.generation,
                "state": state_str,
            })
        })
        .collect();

    let mut contributions = Vec::new();
    let meta = s.sdk_runtime.host.metadata_snapshot();
    let nav_items = s
        .sdk_runtime
        .host
        .ui_registry()
        .resolve_navigation(&ctx.tenant_ctx, &snapshot);

    for (idx, item) in nav_items.items.into_iter().enumerate() {
        let mid = item.module_id.to_string();
        if !s.sdk_runtime.is_module_active(&mid) {
            continue;
        }
        let generation = epochs_raw
            .iter()
            .find(|e| e.module_id.as_str() == mid)
            .map_or(1, |e| e.generation);
        let slug = item.id.replace('.', "_");
        let ext_ulid = format!("ext_01J9Z8Y7X6W5V4T3S2R1Q0{:04X}", (idx + 1) & 0xFFFF);
        let entry = json!({
            "moduleId": mid,
            "generation": generation,
            "extensionUlid": ext_ulid,
            "extensionSlug": slug,
            "trustTier": "first_party",
            "priority": item.order,
            "targetSlot": "nav.extensions.hub",
            "schema": {
                "schemaVersion": "aifina.ui/v2",
                "schemaId": format!("nav.{slug}"),
                "revisionId": "cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N8",
                "entityRef": mid,
                "title": item.title,
                "brandOklch": ["0.62", "0.18", "250"],
                "root": {
                    "id": format!("page_{slug}"),
                    "component": "AfPage",
                    "children": [{
                        "id": format!("sec_{slug}"),
                        "component": "AfSection",
                        "title": item.title,
                        "children": []
                    }]
                }
            }
        });
        let sig = match s.sdk_runtime.sign_ui_contribution(&entry) {
            Ok(s) => s,
            Err(err) => return jcs_problem_response(&err),
        };
        contributions.push(json!({
            "entry": entry,
            "signature": sig,
        }));
    }

    let payload = json!({
        "publicKey": s.sdk_runtime.ui_catalogue_public_key_b64(),
        "digestSha256": meta.digest_sha256,
        "epochs": epochs,
        "contributions": contributions,
        "conditions": Vec::<String>::new(),
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn handle_inbound_webhook(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((module_id, hook_key)): Path<(String, String)>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response<Body> {
    let Some(handler) = s
        .sdk_runtime
        .host
        .inbound_webhook_handler(&module_id, &hook_key)
    else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("webhook handler `{module_id}:{hook_key}` not registered"),
            )
            .with_status(404),
        );
    };

    let Some(secret) = s.sdk_runtime.webhook_secret(&module_id, &hook_key) else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.invalid_signature",
                "webhook signing secret not configured",
            )
            .with_status(401),
        );
    };

    let sig_hex = headers
        .get("x-aifina-webhook-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !crate::sdk_ecosystem_adapters::verify_webhook_hmac_sha256(&secret, &raw_body, sig_hex) {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.invalid_signature",
                "invalid webhook HMAC-SHA256 signature",
            )
            .with_status(401),
        );
    }

    let delivery_id = headers
        .get("x-aifina-delivery-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(delivery_id) = delivery_id else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "missing x-aifina-delivery-id header",
            )
            .with_status(400),
        );
    };

    let subscriber_key = format!("webhook:{module_id}:{hook_key}");
    let event_id = aifina_core::EventId::generate();
    let payload_sha256 = hex::encode(Sha256::digest(&raw_body));
    let verdict = match s
        .sdk_runtime
        .inbox
        .claim_once(
            &ctx.tenant_ctx,
            &subscriber_key,
            delivery_id,
            &event_id,
            &payload_sha256,
        )
        .await
    {
        Ok(v) => v,
        Err(err) => return jcs_problem_response(&err),
    };
    match verdict {
        InboxClaimVerdict::DuplicateCompleted | InboxClaimVerdict::DuplicateInProgress => {
            let receipt = aifina_sdk::aifina_sdk_domain::InboundWebhookReceipt {
                delivery_id: delivery_id.to_owned(),
                deduplicated: true,
                response: Value::Null,
            };
            return jcs_json_response(StatusCode::OK, &receipt, &[]);
        }
        InboxClaimVerdict::PayloadConflict => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "webhook delivery_id reused with different payload",
                )
                .with_status(409),
            );
        }
        InboxClaimVerdict::Admitted => {}
    }

    let req = aifina_sdk::aifina_sdk_domain::InboundWebhookRequest {
        module_id,
        hook_key,
        delivery_id: delivery_id.to_owned(),
        raw_body: raw_body.to_vec(),
        signature_hex: sig_hex.to_owned(),
    };
    match handler.handle(&ctx.tenant_ctx, &req).await {
        Ok(response) => {
            let _ = s
                .sdk_runtime
                .inbox
                .mark_processed(&ctx.tenant_ctx, &subscriber_key, delivery_id)
                .await;
            let receipt = aifina_sdk::aifina_sdk_domain::InboundWebhookReceipt {
                delivery_id: delivery_id.to_owned(),
                deduplicated: false,
                response,
            };
            jcs_json_response(StatusCode::OK, &receipt, &[])
        }
        Err(err) => jcs_problem_response(&err),
    }
}

// -----------------------------------------------------------------------------
// Universal MetadataRegistry CRUD / Lifecycle / Forms / Lists / Reports / Print
// -----------------------------------------------------------------------------

async fn list_objects(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(object_key): Path<String>,
    Query(query): Query<ListQuery>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if let Err(err) = check_object_op(&s, &entity, &object_key, ObjectOperation::Read, &snapshot) {
        return jcs_problem_response(&err);
    }
    let perm = permission_for(&s, &object_key);
    let items = match db_list(
        &s,
        &ctx,
        &object_key,
        entity.is_document(),
        query.q.as_deref(),
        query.limit.unwrap_or(50),
    )
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .map(|r| apply_fls_to_record(r, perm.as_ref(), &snapshot))
            .collect::<Vec<_>>(),
        Err(err) => return jcs_problem_response(&err),
    };
    jcs_json_response(StatusCode::OK, &json!({ "items": items }), &[])
}

async fn get_object(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((object_key, id)): Path<(String, String)>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if let Err(err) = check_object_op(&s, &entity, &object_key, ObjectOperation::Read, &snapshot) {
        return jcs_problem_response(&err);
    }
    let perm = permission_for(&s, &object_key);
    match db_get(&s, &ctx, &object_key, &id, entity.is_document()).await {
        Ok(Some(rec)) => jcs_json_response(
            StatusCode::OK,
            &apply_fls_to_record(rec, perm.as_ref(), &snapshot),
            &[],
        ),
        Ok(None) => jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("object `{object_key}/{id}` not found"),
            )
            .with_status(404),
        ),
        Err(err) => jcs_problem_response(&err),
    }
}

async fn lookup_objects(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(object_key): Path<String>,
    Query(query): Query<ListQuery>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if let Err(err) = check_object_op(&s, &entity, &object_key, ObjectOperation::Read, &snapshot) {
        return jcs_problem_response(&err);
    }
    match db_lookup(
        &s,
        &ctx,
        &object_key,
        query.q.as_deref(),
        query.limit.unwrap_or(20),
    )
    .await
    {
        Ok(items) => jcs_json_response(StatusCode::OK, &json!({ "items": items }), &[]),
        Err(err) => jcs_problem_response(&err),
    }
}

async fn create_object(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(object_key): Path<String>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let is_doc = entity.is_document();
    let ctx_ref = ctx.clone();
    let s_exec = Arc::clone(&s);
    run_cas_mutation(s, &ctx_ref, || async move {
        let snapshot = resolve_snapshot(&s_exec, &ctx).await?;
        let Some(entity_ref) = find_entity(&bundle, &object_key) else {
            return Err(
                ProblemDetails::from_code("aifina.metadata.object_not_found", "not found")
                    .with_status(404),
            );
        };
        check_object_op(
            &s_exec,
            &entity_ref,
            &object_key,
            ObjectOperation::Create,
            &snapshot,
        )?;
        let perm = permission_for(&s_exec, &object_key);
        validate_write_fields(&ctx.parsed_body, perm.as_ref(), &snapshot)?;
        let rec = db_create(&s_exec, &ctx, &object_key, is_doc, &ctx.parsed_body).await?;
        Ok((
            StatusCode::CREATED,
            serde_json::to_value(apply_fls_to_record(rec, perm.as_ref(), &snapshot))
                .map_err(|e| ProblemDetails::from_code("aifina.sdk.encode", e.to_string()))?,
        ))
    })
    .await
}

async fn patch_object(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((object_key, id)): Path<(String, String)>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let is_doc = entity.is_document();
    let ctx_ref = ctx.clone();
    let s_exec = Arc::clone(&s);
    run_cas_mutation(s, &ctx_ref, || async move {
        let snapshot = resolve_snapshot(&s_exec, &ctx).await?;
        let Some(entity_ref) = find_entity(&bundle, &object_key) else {
            return Err(
                ProblemDetails::from_code("aifina.metadata.object_not_found", "not found")
                    .with_status(404),
            );
        };
        check_object_op(
            &s_exec,
            &entity_ref,
            &object_key,
            ObjectOperation::Update,
            &snapshot,
        )?;
        let perm = permission_for(&s_exec, &object_key);
        validate_write_fields(&ctx.parsed_body, perm.as_ref(), &snapshot)?;
        doc_cas::expected_version::<u64>(&ctx.parsed_body)?;
        let rec = db_patch(&s_exec, &ctx, &object_key, &id, is_doc, &ctx.parsed_body).await?;
        Ok((
            StatusCode::OK,
            serde_json::to_value(apply_fls_to_record(rec, perm.as_ref(), &snapshot))
                .map_err(|e| ProblemDetails::from_code("aifina.sdk.encode", e.to_string()))?,
        ))
    })
    .await
}

async fn delete_object(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((object_key, id)): Path<(String, String)>,
    query: Result<Query<DeleteQuery>, axum::extract::rejection::QueryRejection>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let is_doc = entity.is_document();
    let ctx_ref = ctx.clone();
    let s_exec = Arc::clone(&s);
    run_cas_mutation(s, &ctx_ref, || async move {
        let snapshot = resolve_snapshot(&s_exec, &ctx).await?;
        let Some(entity_ref) = find_entity(&bundle, &object_key) else {
            return Err(
                ProblemDetails::from_code("aifina.metadata.object_not_found", "not found")
                    .with_status(404),
            );
        };
        check_object_op(
            &s_exec,
            &entity_ref,
            &object_key,
            ObjectOperation::Delete,
            &snapshot,
        )?;
        let expected = doc_cas::require_version(query.ok().map(|Query(q)| q.expected_version))?;
        let deleted = db_delete(&s_exec, &ctx, &object_key, &id, is_doc, expected).await?;
        if !deleted {
            return Err(ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("object `{object_key}/{id}` not found"),
            )
            .with_status(404));
        }
        Ok((StatusCode::OK, json!({ "deleted": true, "id": id })))
    })
    .await
}

async fn commit_posting_for_kind(
    s: &ApiState,
    ctx: &PipelineRequestContext,
    doc_key: &str,
    ptx: PostingTransaction,
) -> Result<DomainTxReceipt, ProblemDetails> {
    if let Some(pg) = s.sdk_runtime.pg_domain_bundle() {
        return aifina_store_pg::sdk_adapters::PgDomainTxManager::new(pg.pool.clone())
            .commit_atomic_for_kind(&ctx.tenant_ctx, ptx, doc_key)
            .await;
    }
    let sq = s.sdk_runtime.sqlite_domain_bundle().ok_or_else(|| {
        ProblemDetails::from_code("aifina.storage.uninitialized", "no active SDK store")
            .with_status(503)
    })?;
    aifina_store_sqlite::sdk_adapters::SqliteDomainTxManager::new(Arc::clone(&sq.host))
        .commit_atomic_for_kind(&ctx.tenant_ctx, ptx, doc_key)
        .await
}

fn document_transition(
    ctx: &PipelineRequestContext,
    id: &str,
    default_status: DocumentStatus,
    next_status: DocumentStatus,
) -> Result<DocumentStatusTransition, ProblemDetails> {
    let expected_version = doc_cas::expected_version(&ctx.parsed_body)?;
    let expected_status = ctx
        .parsed_body
        .get("expectedStatus")
        .map(|value| serde_json::from_value::<DocumentStatus>(value.clone()))
        .transpose()
        .map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(400)
        })?
        .unwrap_or(default_status);
    let document_id: DocumentId = id.parse().map_err(|e: aifina_core::UlidError| {
        ProblemDetails::from_code("aifina.validation.invalid_id", e.to_string()).with_status(400)
    })?;
    Ok(DocumentStatusTransition {
        document_id,
        expected_status,
        expected_version,
        next_status,
    })
}

async fn post_document(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((doc_key, id)): Path<(String, String)>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    if !matches!(
        find_entity(&bundle, &doc_key),
        Some(ResolvedEntity::Document(_))
    ) {
        return not_found_entity(&doc_key);
    }
    let ctx_ref = ctx.clone();
    let s_exec = Arc::clone(&s);
    run_cas_mutation(s, &ctx_ref, || async move {
        let snapshot = resolve_snapshot(&s_exec, &ctx).await?;
        let Some(entity_ref) = find_entity(&bundle, &doc_key) else {
            return Err(
                ProblemDetails::from_code("aifina.metadata.object_not_found", "not found")
                    .with_status(404),
            );
        };
        check_object_op(
            &s_exec,
            &entity_ref,
            &doc_key,
            ObjectOperation::Post,
            &snapshot,
        )?;
        let transition =
            document_transition(&ctx, &id, DocumentStatus::Validated, DocumentStatus::Posted)?;
        let doc_id = transition.document_id.clone();
        let mut ptx = PostingTransaction {
            transition_status: Some(transition),
            ..PostingTransaction::default()
        };
        if let Some(deltas) = ctx.parsed_body.get("accumulationDeltas")
            && !deltas.is_null()
        {
            let parsed = serde_json::from_value(deltas.clone()).map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                    .with_status(400)
            })?;
            let econ = ctx
                .parsed_body
                .get("economicDate")
                .and_then(Value::as_str)
                .unwrap_or("2026-01-01");
            let econ_date = BusinessDate::parse(econ).map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_date", e.to_string())
                    .with_status(400)
            })?;
            ptx.accumulation_deltas.push((doc_id, econ_date, parsed));
        }
        let receipt = commit_posting_for_kind(&s_exec, &ctx, &doc_key, ptx).await?;
        Ok((
            StatusCode::OK,
            serde_json::to_value(receipt)
                .map_err(|e| ProblemDetails::from_code("aifina.sdk.encode", e.to_string()))?,
        ))
    })
    .await
}

async fn unpost_document(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((doc_key, id)): Path<(String, String)>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    if !matches!(
        find_entity(&bundle, &doc_key),
        Some(ResolvedEntity::Document(_))
    ) {
        return not_found_entity(&doc_key);
    }
    let ctx_ref = ctx.clone();
    let s_exec = Arc::clone(&s);
    run_cas_mutation(s, &ctx_ref, || async move {
        let snapshot = resolve_snapshot(&s_exec, &ctx).await?;
        let Some(entity_ref) = find_entity(&bundle, &doc_key) else {
            return Err(
                ProblemDetails::from_code("aifina.metadata.object_not_found", "not found")
                    .with_status(404),
            );
        };
        check_object_op(
            &s_exec,
            &entity_ref,
            &doc_key,
            ObjectOperation::Unpost,
            &snapshot,
        )?;
        let transition =
            document_transition(&ctx, &id, DocumentStatus::Posted, DocumentStatus::Reversed)?;
        let doc_id = transition.document_id.clone();
        let econ = ctx
            .parsed_body
            .get("reversalDate")
            .and_then(Value::as_str)
            .unwrap_or("2026-01-01");
        let reversal_date = BusinessDate::parse(econ).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_date", e.to_string())
                .with_status(400)
        })?;
        let ptx = PostingTransaction {
            transition_status: Some(transition),
            accumulation_reversals: vec![(doc_id, reversal_date)],
            ..PostingTransaction::default()
        };
        let receipt = commit_posting_for_kind(&s_exec, &ctx, &doc_key, ptx).await?;
        Ok((
            StatusCode::OK,
            serde_json::to_value(receipt)
                .map_err(|e| ProblemDetails::from_code("aifina.sdk.encode", e.to_string()))?,
        ))
    })
    .await
}

async fn derive_document(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((doc_key, id)): Path<(String, String)>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    if !matches!(
        find_entity(&bundle, &doc_key),
        Some(ResolvedEntity::Document(_))
    ) {
        return not_found_entity(&doc_key);
    }
    let ctx_ref = ctx.clone();
    let s_exec = Arc::clone(&s);
    run_cas_mutation(s, &ctx_ref, || async move {
        let target_kind = ctx
            .parsed_body
            .get("targetDocKey")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "missing targetDocKey",
                )
                .with_status(400)
            })?
            .to_owned();
        let snapshot = resolve_snapshot(&s_exec, &ctx).await?;
        let Some(target_ref) = find_entity(&bundle, &target_kind) else {
            return Err(ProblemDetails::from_code(
                "aifina.metadata.object_not_found",
                format!("target document `{target_kind}` not registered"),
            )
            .with_status(404));
        };
        if !matches!(target_ref, ResolvedEntity::Document(_)) {
            return Err(ProblemDetails::from_code(
                "aifina.metadata.object_not_found",
                format!("target document `{target_kind}` not registered"),
            )
            .with_status(404));
        }
        check_object_op(
            &s_exec,
            &target_ref,
            &target_kind,
            ObjectOperation::Create,
            &snapshot,
        )?;
        let parent_id: DocumentId = id.parse().map_err(|e: aifina_core::UlidError| {
            ProblemDetails::from_code("aifina.validation.invalid_id", e.to_string())
                .with_status(400)
        })?;
        let derived = db_create(&s_exec, &ctx, &target_kind, true, &ctx.parsed_body).await?;
        let child_id: DocumentId = derived.id.parse().map_err(|e: aifina_core::UlidError| {
            ProblemDetails::from_code("aifina.sdk.invalid_id", e.to_string()).with_status(500)
        })?;
        let deriv = s_exec
            .sdk_runtime
            .host
            .services()
            .resolve::<dyn DocumentDerivationPort>()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.sdk.port_missing",
                    "DocumentDerivationPort not registered",
                )
                .with_status(503)
            })?;
        deriv
            .record_derivation(
                &ctx.tenant_ctx,
                DocumentDerivationLink {
                    parent_doc_id: parent_id,
                    child_doc_id: child_id,
                    relation: "derived_from".to_owned(),
                    target_ref: Some(target_kind.clone()),
                },
            )
            .await?;
        Ok((
            StatusCode::CREATED,
            serde_json::to_value(derived)
                .map_err(|e| ProblemDetails::from_code("aifina.sdk.encode", e.to_string()))?,
        ))
    })
    .await
}

fn filter_schema_fields_by_fls(
    node: &mut Value,
    perm: Option<&ObjectPermissionSpec>,
    snapshot: &ScopePolicySnapshot,
) {
    if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
        children.retain(|ch| {
            if let Some(bind) = ch.get("bind").and_then(Value::as_str) {
                let field_key = bind.trim_start_matches('/');
                if !can_view_field(perm, field_key, snapshot) {
                    return false;
                }
            }
            true
        });
        for ch in children {
            if let Some(bind) = ch.get("bind").and_then(Value::as_str) {
                let field_key = bind.trim_start_matches('/');
                if !can_edit_field(perm, field_key, snapshot)
                    && let Some(obj) = ch.as_object_mut()
                {
                    obj.insert("readonly".to_owned(), Value::Bool(true));
                }
            }
            filter_schema_fields_by_fls(ch, perm, snapshot);
        }
    }
}

async fn get_form(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path((object_key, _kind)): Path<(String, String)>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if let Err(err) = check_object_op(&s, &entity, &object_key, ObjectOperation::Read, &snapshot) {
        return jcs_problem_response(&err);
    }
    let mut artifact = match entity {
        ResolvedEntity::Catalog(cat) => match compile_catalog_form(cat) {
            Ok(a) => a,
            Err(err) => return jcs_problem_response(&err),
        },
        ResolvedEntity::Document(doc) => match compile_document_form(doc) {
            Ok(a) => a,
            Err(err) => return jcs_problem_response(&err),
        },
    };
    let perm = permission_for(&s, &object_key);
    if let Some(root) = artifact.schema.get_mut("root") {
        filter_schema_fields_by_fls(root, perm.as_ref(), &snapshot);
    }
    jcs_json_response(StatusCode::OK, &artifact, &[])
}

async fn get_list_view(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(object_key): Path<String>,
) -> Response<Body> {
    let bundle = s.sdk_runtime.host.metadata_snapshot().bundle;
    let Some(entity) = find_entity(&bundle, &object_key) else {
        return not_found_entity(&object_key);
    };
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if let Err(err) = check_object_op(&s, &entity, &object_key, ObjectOperation::Read, &snapshot) {
        return jcs_problem_response(&err);
    }
    let perm = permission_for(&s, &object_key);
    let (title, fields, tree_mode) = match entity {
        ResolvedEntity::Catalog(c) => (c.label.clone(), &c.fields, c.hierarchical),
        ResolvedEntity::Document(d) => (d.label.clone(), &d.header_fields, false),
    };
    let columns = fields
        .iter()
        .filter(|f| can_view_field(perm.as_ref(), &f.key, &snapshot))
        .map(|f| aifina_sdk::aifina_sdk_forms::UiGridColumn {
            key: f.key.clone(),
            title: f.label.clone(),
            kind: aifina_sdk::aifina_sdk_forms::UiFieldKind::Text,
            sortable: true,
        })
        .collect();
    let spec = ListViewSpec {
        entity_key: object_key.clone(),
        title,
        query_ref: format!("/api/v1/sdk/objects/{object_key}"),
        columns,
        tree_mode,
        bulk_actions: Vec::new(),
    };
    match compile_list_view(&spec) {
        Ok(artifact) => jcs_json_response(StatusCode::OK, &artifact, &[]),
        Err(err) => jcs_problem_response(&err),
    }
}

async fn run_report(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(report_key): Path<String>,
) -> Response<Body> {
    let meta = s.sdk_runtime.host.metadata_snapshot();
    let Some(report) = meta.reports.iter().find(|r| r.key == report_key) else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.metadata.report_not_found",
                format!("report `{report_key}` is not registered"),
            )
            .with_status(404),
        );
    };
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if let Err(err) = check_access_requirement(&report.access, &snapshot) {
        return jcs_problem_response(&err);
    }
    let from_s = ctx
        .parsed_body
        .get("fromDate")
        .and_then(Value::as_str)
        .unwrap_or("2026-01-01");
    let to_s = ctx
        .parsed_body
        .get("toDate")
        .and_then(Value::as_str)
        .unwrap_or("2026-12-31");
    let (Ok(from_date), Ok(to_date)) = (BusinessDate::parse(from_s), BusinessDate::parse(to_s))
    else {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_date", "invalid date range")
                .with_status(400),
        );
    };
    let filters: BTreeMap<String, Value> = ctx
        .parsed_body
        .get("filters")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let Some(port) = s
        .sdk_runtime
        .host
        .services()
        .resolve::<dyn ReportQueryPort>()
    else {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.sdk.port_missing", "ReportQueryPort not registered")
                .with_status(503),
        );
    };
    match port
        .run_report(
            &ctx.tenant_ctx,
            ReportQueryRequest {
                report_key,
                from_date,
                to_date,
                filters,
            },
        )
        .await
    {
        Ok(res) => jcs_json_response(StatusCode::OK, &res, &[]),
        Err(err) => jcs_problem_response(&err),
    }
}

async fn render_print(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(template_key): Path<String>,
    body: Option<Json<Value>>,
) -> Response<Body> {
    let meta = s.sdk_runtime.host.metadata_snapshot();
    let Some(tpl) = meta
        .print_templates
        .iter()
        .find(|t| t.template_key == template_key)
    else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.metadata.template_not_found",
                format!("print template `{template_key}` is not registered"),
            )
            .with_status(404),
        );
    };
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if let Err(err) = check_access_requirement(&tpl.access, &snapshot) {
        return jcs_problem_response(&err);
    }
    let payload = body.map_or_else(|| ctx.parsed_body.clone(), |j| j.0);
    let doc_id = match payload
        .get("documentId")
        .and_then(Value::as_str)
        .map(str::parse::<DocumentId>)
    {
        Some(Ok(id)) => id,
        _ => DocumentId::generate(),
    };
    let format = match payload.get("format").and_then(Value::as_str) {
        Some("xlsx") => PrintOutputFormat::Xlsx,
        Some("pdf_a3u") => PrintOutputFormat::PdfA3u,
        _ => PrintOutputFormat::PdfA2u,
    };
    let params: BTreeMap<String, Value> = payload
        .get("params")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let Some(port) = s.sdk_runtime.host.services().resolve::<dyn PrintFormPort>() else {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.sdk.port_missing", "PrintFormPort not registered")
                .with_status(503),
        );
    };
    match port
        .render_document(
            &ctx.tenant_ctx,
            PrintRenderRequest {
                template_key,
                document_id: doc_id,
                format,
                params,
            },
        )
        .await
    {
        Ok(receipt) => jcs_json_response(StatusCode::OK, &receipt, &[]),
        Err(err) => jcs_problem_response(&err),
    }
}

async fn load_wasm_plugin_http(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    body: Bytes,
) -> Response<Body> {
    use base64::Engine;
    let policy = s.sdk_runtime.dev_wasm_policy();
    if !policy.enabled {
        return jcs_problem_response(&crate::wasm_policy::dev_profile_required_error());
    }
    let snapshot = match resolve_snapshot(&s, &ctx).await {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    if !snapshot.granted_abilities.has("plugin.org.enable")
        && !snapshot
            .granted_abilities
            .has("studio.package.publish_prod")
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "missing plugin.org.enable ability to load WASM plugin",
            )
            .with_status(403),
        );
    }
    let invalid_payload = |detail: &str| {
        jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", detail)
                .with_status(422),
        )
    };
    let Ok(req) = serde_json::from_slice::<crate::wasm_policy::LoadWasmPluginRequest>(&body) else {
        return invalid_payload("invalid WASM plugin upload request");
    };
    let Ok(wasm_bytes) = base64::engine::general_purpose::STANDARD.decode(req.wasm_base64) else {
        return invalid_payload("wasmBase64 must be standard base64");
    };
    let wl_req = req.whitelist.unwrap_or_default();
    let (whitelist, effective_fuel) = match policy.validate_request(
        &wl_req.readable_entities,
        &wl_req.queryable_registers,
        req.fuel_budget,
        ctx.tenant_ctx.policy_epoch,
    ) {
        Ok(validated) => validated,
        Err(err) => return jcs_problem_response(&err),
    };
    let killswitch = Arc::new(arc_swap::ArcSwap::from(s.reghub_killswitch.load_full()));
    match s
        .sdk_runtime
        .load_wasm_plugin(&wasm_bytes, whitelist, killswitch, Some(effective_fuel))
    {
        Ok(reg) => jcs_json_response(StatusCode::CREATED, &reg, &[]),
        Err(err) => jcs_problem_response(&err),
    }
}
