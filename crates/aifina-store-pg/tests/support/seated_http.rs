//! Attach a production grant to test HTTP writes. Cutovers fence old placement epochs.
use aifina_api::{ApiState, BearerSession};
use aifina_core::{CommandReceiptId, SessionId, TenantCtx, canonicalize_jcs_string};
use aifina_store_pg::{PgStoreError, PlacementRouter};
use axum::{
    Router,
    extract::Request,
    http::{HeaderValue, StatusCode},
    middleware::Next,
};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Mutex;
#[path = "../../../aifina-api/tests/support/journal_command.rs"]
mod journal_host;
#[path = "../../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "../../../aifina-api/tests/support/seated_bus.rs"]
mod seated_bus;

type Grants = Mutex<HashMap<(SessionId, i64), HeaderValue>>;

async fn header(
    s: BearerSession,
    placement: Arc<PlacementRouter>,
    grants: &Grants,
) -> Result<Option<HeaderValue>, String> {
    let route = match placement.resolve(s.org_id.as_str()).await {
        // Leave fenced requests to the real HTTP retry and timeout layer.
        Err(PgStoreError::PlacementFenced(_)) => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(route) => route,
    };
    if placement.sqlite_pod_for(&route.pod_id).is_some() {
        return Ok(None);
    }
    let mut cache = grants.lock().await;
    let key = (s.session_id.clone(), route.placement_epoch);
    if let Some(header) = cache.get(&key) {
        return Ok(Some(header.clone()));
    }
    let ctx = TenantCtx {
        tenant_id: s.tenant_id,
        org_id: s.org_id,
        actor_id: s.actor_id,
        actor_kind: s.actor_kind,
        session_id: s.session_id,
        // Both fixtures provision the actor as chief accountant for setup.
        // HTTP keeps the requested persona (including the read-only auditor).
        active_role_id: "chief_accountant".into(),
        policy_epoch: s.policy_epoch,
        staff_epoch: s.staff_epoch,
        visible_direction_ids: s.visible_direction_ids,
        read_sensitive: s.read_sensitive,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let bus = seated_bus::SeatedBus::open(placement, &ctx, true).await?;
    let json = canonicalize_jcs_string(&bus.grant).map_err(|e| e.to_string())?;
    let header = HeaderValue::from_str(&json).map_err(|e| e.to_string())?;
    cache.insert(key, header.clone());
    Ok(Some(header))
}

pub(crate) fn router(state: Arc<ApiState>, placement: Arc<PlacementRouter>) -> Router {
    let grants = Arc::new(Grants::default());
    crate::jwt_harness::router(state.clone()).layer(axum::middleware::from_fn(
        move |mut req: Request, next: Next| {
            let (state, placement, grants) = (state.clone(), placement.clone(), grants.clone());
            async move {
                if matches!(req.uri().path(), "/api/v1/org/switch" | "/api/v1/sync/push")
                    && let Some(alias) = req
                        .headers()
                        .get("Authorization")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.strip_prefix("Bearer "))
                    && let Some(s) = crate::jwt_harness::lookup(&state, alias)
                    && let Some(h) = header(s, placement, &grants)
                        .await
                        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(e)))?
                {
                    req.headers_mut().insert("X-Seat-Grant", h);
                }
                Ok::<_, (StatusCode, axum::Json<String>)>(next.run(req).await)
            }
        },
    ))
}
