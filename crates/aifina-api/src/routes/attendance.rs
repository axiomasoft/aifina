//! Signed attendance admission and request-bound production dispatch.
use crate::{
    ApiState,
    idempotency::unique_key,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_bridges::sibling::{deal::invalid, denied, unavailable};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
    scan_json_strict,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::adapters::sibling::attendance::AttendanceWriter;
use aifina_store_sqlite::{
    adapters::sibling::attendance::{self, Admission},
    licensing::{SqliteEntitlementStore, state::SqliteLicenseReject},
    standalone_db_opener::SqliteLifecycleHost,
};
use axum::{
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};
pub(crate) const PATH: &str = "/api/v1/seams/attendance/batches";
type Result<T> = std::result::Result<T, ProblemDetails>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    #[serde(default = "aifina_bridges::sibling::default_external_system")]
    external_system: String,
    key: String,
    actor_id: ActorId,
    tenant_id: TenantId,
    org_id: OrgId,
    persona: String,
}

#[derive(Default)]
pub(crate) struct Host {
    pub(crate) keys: HashMap<String, VerifyingKey>,
    bindings: HashMap<String, Binding>,
    pub(crate) local: Option<(Arc<SqliteLifecycleHost>, SqliteEntitlementStore)>,
}
impl Host {
    pub(crate) fn configure(&mut self, raw: &[u8]) -> Result<()> {
        scan_json_strict(raw).map_err(invalid)?;
        let bindings: HashMap<String, Binding> = serde_json::from_slice(raw).map_err(invalid)?;
        let mut keys = HashMap::new();
        for (kid, b) in &bindings {
            let key =
                aifina_licensing::decode_ed25519_verifying_key_b64(&b.key).map_err(invalid)?;
            if kid.trim().is_empty() || keys.values().any(|k| k == &key) {
                return Err(invalid("ambiguous attendance signing key"));
            }
            keys.insert(kid.clone(), key);
        }
        self.bindings = bindings;
        self.keys = keys;
        Ok(())
    }
    pub(crate) fn context(
        &self,
        s: &ApiState,
        kid: &str,
        correlation_id: CommandReceiptId,
        now: i64,
    ) -> Result<(TenantCtx, &str)> {
        let b = self.bindings.get(kid).ok_or_else(|| {
            ProblemDetails::from_code("aifina.auth.unauthenticated", "unbound signing key")
        })?;
        let mut ctx = TenantCtx {
            actor_kind: ActorKind::Service,
            actor_id: b.actor_id.clone(),
            tenant_id: b.tenant_id.clone(),
            org_id: b.org_id.clone(),
            session_id: SessionId::generate(),
            active_role_id: b.persona.clone(),
            policy_epoch: s.current_policy_epoch(&b.org_id),
            staff_epoch: s.current_staff_epoch(&b.actor_id),
            correlation_id,
            visible_direction_ids: String::new(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let snapshot = s.authz.compile_snapshot_for_ctx(&ctx, now)?;
        ctx.visible_direction_ids = snapshot.direction_scope.join(",");
        ctx.read_sensitive = snapshot.read_sensitive;
        Ok((ctx, &b.external_system))
    }
}
impl ApiState {
    /// Attach the native payroll writer, its verifier and trusted kid-to-principal configuration.
    pub fn configure_attendance_sqlite(
        &mut self,
        host: Arc<SqliteLifecycleHost>,
        license: SqliteEntitlementStore,
        bindings: &[u8],
    ) -> Result<()> {
        if self.placement_router.is_some() || host.is_read_only() {
            return Err(unavailable(
                "attendance requires writable standalone placement",
            ));
        }
        self.sibling.attendance.configure(bindings)?;
        self.sibling.attendance.local = Some((host, license));
        Ok(())
    }
}
pub(crate) async fn check(
    s: &ApiState,
    ctx: &TenantCtx,
    signed: &Admission,
    now: i64,
) -> Result<()> {
    if signed.is_catering() {
        return Ok(());
    } // The wire verifier also admitted the slot and custody.
    let ability =
        aifina_store_sqlite::adapters::sibling::command_ability(signed.key()).ok_or_else(denied)?;
    if let Some(p) = s
        .authz
        .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?
        .1
    {
        return Err(p);
    }
    if signed.key() == attendance::RAW && s.placement_router.is_some() {
        let store = s
            .entitlement_store
            .as_ref()
            .ok_or_else(|| unavailable("missing licensing store"))?;
        // Use the verified principal and the same licensing clock as HTTP admission.
        if !store
            .resolve_port_envelope_for_org(ctx)
            .await?
            .enabled_slots
            .contains("conf:payroll_zup")
        {
            return Err(attendance::missing_slot());
        }
    }
    Ok(())
}

struct LocalWriter<'a>(
    &'a SqliteLifecycleHost,
    &'a SqliteEntitlementStore,
    &'a Admission,
    i64,
);
impl CommandBus for LocalWriter<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt>> {
        Box::pin(async move {
            let catering = self.2.is_catering();
            if catering {
                self.2.check(ctx, &cmd)?;
            }
            let missing = || {
                if catering {
                    crate::production::catering::missing_slot()
                } else {
                    attendance::missing_slot()
                }
            };
            let tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
            if catering || self.2.key() == attendance::RAW {
                let license = self.1.enforce_command_on_conn(
                    tx.conn().map_err(unavailable)?,
                    ctx.org_id.as_str(),
                    self.2.key(),
                    &cmd.payload,
                    self.3,
                );
                match license {
                    Ok(Some(_)) => {}
                    Ok(None) => return Err(missing()),
                    Err(SqliteLicenseReject::Problem(p))
                        if p.code == "axioma.license.slot_not_entitled"
                            || p.detail.starts_with("no verified .axlic") =>
                    {
                        return Err(missing());
                    }
                    Err(SqliteLicenseReject::Problem(p)) => return Err(p),
                    Err(SqliteLicenseReject::Tamper {
                        scope_key,
                        hwm,
                        reason,
                        problem,
                    }) => {
                        drop(tx);
                        let marker = self.0.begin_immediate_write().await.map_err(unavailable)?;
                        SqliteEntitlementStore::persist_tamper_on_conn(
                            marker.conn().map_err(unavailable)?,
                            &scope_key,
                            hwm,
                            &reason,
                            self.3,
                        )?;
                        marker.commit().map_err(unavailable)?;
                        return Err(problem);
                    }
                }
            }
            let write = if catering {
                aifina_store_sqlite::adapters::catering::local_write
            } else {
                attendance::local_write
            };
            let receipt = write(&tx, ctx, &cmd, self.2, self.3.saturating_mul(1000))?;
            tx.commit().map_err(unavailable)?;
            Ok(receipt)
        })
    }
}
#[utoipa::path(post,path="/api/v1/seams/attendance/batches",tag="sibling",security(("wireSignature"=[])),params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="attendance.payroll_batch.v1"),responses((status=200,description="Accepted payroll revision or original receipt"),(status=401,description="Invalid wire signature"),(status=402,description="Missing payroll configuration"),(status=403,description="Payroll ability denied"),(status=409,description="Conflicting revision"),(status=422,description="Invalid attendance batch")))]
pub(crate) async fn import(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Extension(a): Extension<Admission>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let key = unique_key(&headers, || invalid("ambiguous idempotency key"))?;
        let cmd = CommandEnvelope {
            command_key: a.key().into(),
            idempotency_key: key.into(),
            payload: c.parsed_body,
        };
        let now = current_epoch_secs(&s);
        if let Some(router) = &s.placement_router {
            AttendanceWriter {
                router,
                admission: &a,
                now_ms: now.saturating_mul(1000),
            }
            .dispatch(&c.tenant_ctx, cmd)
            .await
        } else {
            let store = if a.is_catering() {
                &s.sibling.catering.bindings
            } else {
                &s.sibling.attendance
            };
            let (host, license) = store
                .local
                .as_ref()
                .ok_or_else(|| unavailable("missing attendance writer"))?;
            LocalWriter(host, license, &a, now)
                .dispatch(&c.tenant_ctx, cmd)
                .await
        }
    }
    .await;
    match result {
        Ok(r) if a.is_catering() => super::sibling_deals::command_response(&c.tenant_ctx, r),
        Ok(r) => jcs_json_response(
            StatusCode::OK,
            &r,
            &[("X-Idempotency-Replayed", r.idempotency_replayed.to_string())],
        ),
        Err(p) => jcs_problem_response(&p),
    }
}
