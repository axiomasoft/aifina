//! Dedicated host command endpoint. One exclusive owner per on-disk journal.
#![forbid(unsafe_code)]
mod control;
mod journal;
mod protocol;
mod runtime;

use axioma_core::{
    PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes, jcs_sha256_hex, scan_json_strict,
};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use ed25519_dalek::{Signature, VerifyingKey};
use journal::{Claim, Journal};
use protocol::{Action, Envelope, HostDeployReceiptV1, Release};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    portal_key: String,
    license_keys: std::collections::BTreeMap<String, String>,
    network: String,
    caddy_socket: PathBuf,
    runtime_env: PathBuf,
    template_db: String,
    dp_dsn: String,
    migration_dsn: String,
}

struct Agent {
    key: VerifyingKey,
    releases: Vec<Release>,
    journal: Journal,
    host: runtime::Host,
}

enum Fault {
    BadRequest,
    Signature,
    Denied,
    Conflict,
    Sequence,
    Dependency,
}

impl<E: std::error::Error> From<E> for Fault {
    fn from(e: E) -> Self {
        eprintln!("host operation failed: {e}");
        Self::Dependency
    }
}

fn response<T: serde::Serialize>(status: StatusCode, body: &T) -> Response {
    let mime = if status.is_success() {
        "application/json"
    } else {
        "application/problem+json"
    };
    match canonicalize_jcs_bytes(body) {
        Ok(data) => (status, [(header::CONTENT_TYPE, mime)], data).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::BadRequest => (StatusCode::BAD_REQUEST, "INVALID_COMMAND"),
            Self::Signature => (StatusCode::UNAUTHORIZED, "INVALID_SIGNATURE"),
            Self::Denied => (StatusCode::FORBIDDEN, "RELEASE_DENIED"),
            Self::Conflict => (StatusCode::CONFLICT, "OPERATION_PAYLOAD_CONFLICT"),
            Self::Sequence => (StatusCode::CONFLICT, "INVALID_TRANSITION"),
            Self::Dependency => (StatusCode::SERVICE_UNAVAILABLE, "HOST_UNAVAILABLE"),
        };
        response(
            status,
            &ProblemDetails::from_code(code, code).with_status(status.as_u16()),
        )
    }
}

fn label(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn permitted(r: &Release) -> bool {
    label(&r.product_code)
        && r.base_domain.split('.').all(label)
        && r.port > 0
        && [&r.control_plane_schema, &r.env_prefix]
            .iter()
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        && r.image_ref
            .split_once("@sha256:")
            .is_some_and(|(image, hash)| {
                !image.is_empty()
                    && !image.starts_with('-')
                    && hash.len() == 64
                    && hash.bytes().all(|c| c.is_ascii_hexdigit())
            })
}

/// Open the trusted local configuration and serve signed JCS commands at POST /v1/deploy.
pub async fn router(dir: &Path, cp_dsn: &str) -> Result<Router> {
    let config: Config = serde_json::from_slice(&std::fs::read(dir.join("host.json"))?)?;
    let releases: Vec<Release> =
        serde_json::from_slice(&std::fs::read(dir.join("release_allowlist.json"))?)?;
    if releases.is_empty() || !releases.iter().all(permitted) {
        return Err("invalid release profile".into());
    }
    let agent = Agent {
        key: VerifyingKey::from_bytes(
            &hex::decode(config.portal_key.as_str())?
                .try_into()
                .map_err(|_| "invalid portal key")?,
        )
        .map_err(|_| "invalid portal key")?,
        releases,
        journal: Journal::open(&dir.join("host.sqlite"))?,
        host: runtime::Host::new(config, cp_dsn).await?,
    };
    Ok(Router::new()
        .route("/v1/deploy", post(deploy))
        .with_state(Arc::new(Mutex::new(agent))))
}

async fn deploy(
    State(agent): State<Arc<Mutex<Agent>>>,
    raw: Bytes,
) -> std::result::Result<Response, Fault> {
    scan_json_strict(&raw).map_err(|_| Fault::BadRequest)?;
    let envelope: Envelope = serde_json::from_slice(&raw).map_err(|_| Fault::BadRequest)?;
    let c = &envelope.command;
    let sig = hex::decode(envelope.signature_ed25519_hex)
        .ok()
        .and_then(|b| Signature::from_slice(&b).ok())
        .ok_or(Fault::Signature)?;
    let mut agent = agent.lock().await;
    agent
        .key
        .verify_strict(&canonicalize_jcs_bytes(c)?, &sig)
        .map_err(|_| Fault::Signature)?;
    let hash = jcs_sha256_hex(c)?;
    let o = &c.order;
    for (prefix, id) in [
        ("cmd", &c.operation_id),
        ("ord", &o.origin_order_line_id),
        ("inst", &o.instance_id),
        ("org", &o.org_id),
        ("ten", &o.tenant_id),
    ] {
        PrefixedUlid::parse_with_prefix(prefix, id).map_err(|_| Fault::BadRequest)?;
    }
    let allowed = label(&o.slug) && agent.releases.contains(&o.release);
    let (state, replay) = match agent.journal.claim(c, &hash, allowed)? {
        Claim::Done(state) => (state, true),
        Claim::Execute { replay } => {
            let host = &agent.host;
            match c.action {
                Action::ReserveInstance => Ok(()),
                Action::CreateDatabase => host.database(o, replay).await,
                Action::CommitPlacement => host.placement(o).await,
                Action::ApplyEntitlement => host.entitle(o).await,
                Action::AdmitRuntime => host.admit(o).await,
                Action::PublishRoute => host.publish(o).await,
            }
            .map_err(|e| {
                eprintln!("deployment dependency: {e}");
                Fault::Dependency
            })?;
            (agent.journal.finish(c)?.to_owned(), replay)
        }
    };
    Ok(response(
        StatusCode::OK,
        &HostDeployReceiptV1 {
            operation_id: &c.operation_id,
            payload_sha256: &hash,
            state: &state,
            idempotent_replay: replay,
        },
    ))
}

#[cfg(test)]
mod payment_replay;
