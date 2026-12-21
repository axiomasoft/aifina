//! Pair using a locally displayed SAS and single-use PIN over the pinned TLS channel.
//! A paired device still needs the employee's independent 256-bit access key.
use super::{Result, publish, tls_spki_binding::SignedBinding};
use aifina_api::{
    ApiState, BearerSession, sign_session_jwt,
    wire::{jcs_json_response, jcs_problem_response, parse_json_body_strict},
};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, OrgId, ProblemDetails, SessionId, TenantId, canonicalize_jcs_bytes,
};
use aifina_store_pg::cp_get_auth_epoch;
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::post,
};
use ed25519_dalek::SigningKey;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use subtle::ConstantTimeEq;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Employee {
    pub(super) actor: ActorId,
    pub(super) role: String,
    access_sha256: String,
    directions: String,
}

struct Pin {
    value: String,
    attempts: u8,
}

struct Pairing {
    home: PathBuf,
    binding: SignedBinding,
    pin: Mutex<Pin>,
    api: Arc<ApiState>,
    signer: SigningKey,
    staff: Vec<Employee>,
}

impl Pairing {
    fn rotate(&self, pin: &mut Pin) -> Result<()> {
        loop {
            let code = format!(
                "{:08}",
                getrandom::u64().map_err(|e| e.to_string())? % 100_000_000
            );
            if code != pin.value {
                let display = json!({"sas":self.binding.sas(),"pin":code});
                publish(
                    &self.home.join("pair.json"),
                    &canonicalize_jcs_bytes(&display)?,
                )?;
                *pin = Pin {
                    value: code,
                    attempts: 0,
                };
                return Ok(());
            }
        }
    }

    fn pair(&self, body: Value) -> Result<Response> {
        let mut pin = self.pin.lock().map_err(|_| "PIN lock")?;
        if pin.attempts >= 5 {
            self.rotate(&mut pin)?;
            return Ok(denied(429, "LAN_PIN_ROTATED"));
        }
        let supplied = field(&body, "pin");
        if !bool::from(pin.value.as_bytes().ct_eq(supplied.as_bytes()))
            || field(&body, "sas") != self.binding.sas()
        {
            pin.attempts += 1;
            if pin.attempts == 5 {
                self.rotate(&mut pin)?;
                return Ok(denied(429, "LAN_PIN_ROTATED"));
            }
            return Ok(denied(403, "LAN_PAIR_DENIED"));
        }
        pin.attempts = 5;
        self.rotate(&mut pin)?;
        let device = super::secret()?;
        publish(&self.home.join("devices").join(digest(&device)), b"paired")?;
        Ok(ok(json!({"device":device,"tls":self.binding})))
    }

    async fn login(&self, body: Value) -> Result<Response> {
        let token = field(&body, "access");
        let device = field(&body, "device");
        let hash = digest(token);
        let Some(user) = self.staff.iter().find(|u| {
            u.actor.as_str() == field(&body, "actor")
                && bool::from(u.access_sha256.as_bytes().ct_eq(hash.as_bytes()))
                && token.len() == 64
                && device.len() == 64
                && self.home.join("devices").join(digest(device)).is_file()
        }) else {
            return Ok(denied(401, "LAN_LOGIN_DENIED"));
        };
        let pool = self
            .api
            .placement_router
            .as_ref()
            .and_then(|r| r.cp_pool())
            .ok_or("local CP missing")?;
        let org = &self.api.default_org_id;
        let policy = cp_get_auth_epoch(pool, "policy", org.as_str()).await?;
        let staff = cp_get_auth_epoch(pool, "staff", user.actor.as_str()).await?;
        let session = BearerSession {
            org_id: org.clone(),
            tenant_id: self.api.default_tenant_id.clone(),
            actor_id: user.actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: user.role.clone(),
            policy_epoch: policy.counter,
            staff_epoch: staff.counter,
            visible_direction_ids: user.directions.clone(),
            read_sensitive: false,
        };
        let exp = jiff::Timestamp::now().as_second() + 900;
        let jwt = sign_session_jwt("lan", &self.signer, &session, policy, staff, exp)?;
        Ok(ok(json!({"accessToken":jwt,"expiresAt":exp})))
    }
}

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn digest(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}
fn denied(status: u16, code: &str) -> Response {
    jcs_problem_response(
        &ProblemDetails::from_code(code, "LAN admission failed").with_status(status),
    )
}
fn ok(value: Value) -> Response {
    jcs_json_response(
        StatusCode::OK,
        &value,
        &[("cache-control", "no-store".into())],
    )
}

async fn pair(State(state): State<Arc<Pairing>>, body: Bytes) -> Response {
    match parse_json_body_strict(&body) {
        Ok(v) => state
            .pair(v)
            .unwrap_or_else(|_| denied(503, "LAN_PAIR_UNAVAILABLE")),
        Err(e) => jcs_problem_response(&e),
    }
}
async fn login(State(state): State<Arc<Pairing>>, body: Bytes) -> Response {
    match parse_json_body_strict(&body) {
        Ok(v) => state
            .login(v)
            .await
            .unwrap_or_else(|_| denied(503, "LAN_LOGIN_UNAVAILABLE")),
        Err(e) => jcs_problem_response(&e),
    }
}

pub(super) fn configure(
    api: &mut ApiState,
    tenant: TenantId,
    org: OrgId,
    staff: &[Employee],
    signer: &SigningKey,
) -> Result<()> {
    api.default_org_id = org;
    api.default_tenant_id = tenant;
    api.oidc_jwks
        .register_verifying_key("lan", signer.verifying_key());
    let mut seen = std::collections::HashSet::new();
    for user in staff {
        let role = PersonaId::parse(&user.role).ok_or("invalid local role")?;
        if !seen.insert(user.actor.as_str()) || hex::decode(&user.access_sha256)?.len() != 32 {
            return Err("invalid or duplicate employee".into());
        }
        api.authz.grant_role(
            UserRoleAssignment {
                id: aifina_core::PrefixedUlid::generate("asn")?.to_string(),
                org_id: api.default_org_id.clone(),
                user_id: user.actor.to_string(),
                role_id: role.builtin_role_key().into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: api.default_tenant_id.to_string(),
                grant_reason: "local employee directory".into(),
            },
            SodGovernanceMode::ControlledMatrix,
        )?;
        api.authz.set_principal_staff_epoch(&user.actor, 1);
    }
    Ok(())
}

fn host_matches(header_value: &str, expected_host: &str) -> bool {
    let candidate = if let Some(rest) = header_value.strip_prefix('[') {
        rest.split_once(']').map(|(h, _)| h).unwrap_or(header_value)
    } else {
        header_value
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(header_value)
    };
    candidate.eq_ignore_ascii_case(expected_host)
}

pub(super) fn check_host_and_origin(
    host_header: Option<&str>,
    origin_header: Option<&str>,
    expected_host: &str,
    portal_origin: Option<&str>,
) -> std::result::Result<(), (u16, &'static str)> {
    let Some(host) = host_header else {
        return Err((403, "LAN_HOST_MISSING"));
    };
    if !host_matches(host, expected_host) {
        return Err((403, "LAN_HOST_MISMATCH"));
    }
    if let Some(origin) = origin_header {
        let Ok(url) = reqwest::Url::parse(origin) else {
            return Err((403, "LAN_ORIGIN_MISMATCH"));
        };
        if url.scheme() != "https" {
            return Err((403, "LAN_ORIGIN_MISMATCH"));
        }
        let matches_hub = url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(expected_host));
        let matches_portal = portal_origin.is_some_and(|p| p.eq_ignore_ascii_case(origin));
        if !matches_hub && !matches_portal {
            return Err((403, "LAN_ORIGIN_MISMATCH"));
        }
    }
    Ok(())
}

async fn reject_dns_rebinding(
    State((expected_host, portal_origin)): State<(String, Option<String>)>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok());
    if let Err((status, code)) =
        check_host_and_origin(host, origin, &expected_host, portal_origin.as_deref())
    {
        return denied(status, code);
    }
    next.run(req).await
}

pub(super) fn routes(
    home: PathBuf,
    binding: SignedBinding,
    api: Arc<ApiState>,
    staff: Vec<Employee>,
    signer: SigningKey,
    expected_host: String,
    portal_origin: Option<String>,
) -> Result<Router> {
    std::fs::create_dir_all(home.join("devices"))?;
    let state = Arc::new(Pairing {
        home,
        binding,
        api,
        staff,
        signer,
        pin: Mutex::new(Pin {
            value: String::new(),
            attempts: 0,
        }),
    });
    {
        let mut pin = state.pin.lock().map_err(|_| "PIN lock")?;
        state.rotate(&mut pin)?;
    }
    Ok(Router::new()
        .route("/api/v1/lan/pair", post(pair))
        .route("/api/v1/lan/login", post(login))
        .layer(DefaultBodyLimit::max(2048))
        .layer(middleware::from_fn_with_state(
            (expected_host, portal_origin),
            reject_dns_rebinding,
        ))
        .with_state(state))
}
