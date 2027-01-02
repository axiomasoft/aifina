//! Process configuration loader and pinned-HTTPS egress adapter for FinBridge subscriptions.
use aifina_api::ApiState;
use aifina_api::pii_vault_runtime::load_or_init_external_signing_key;
use aifina_api::workers::finbridge::{
    ProducerContractSpec, Subscription, SubscriptionSpec, build_subscription,
};
use aifina_core::{
    ActorId, BusinessDate, CurrencyCode, OrgId, ProblemDetails, TenantId, scan_json_strict,
};
use aifina_ports::{BoxFuture, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use reqwest::{Certificate, Client, Url, tls::Version};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use x509_parser::parse_x509_certificate;

const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 4_194_304;
const DEFAULT_LIMIT: u8 = 50;

pub(crate) fn parse_finbridge_enabled(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "false" | "off" | "no")
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FinBridgeProcessConfig {
    subscriptions: Vec<FinBridgeSubscriptionEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpeningSpec {
    cursor: String,
    version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FinBridgeSubscriptionEntry {
    tenant_id: String,
    org_id: String,
    actor_id: String,
    role: String,
    tenant_ref: String,
    subscriber_ref: String,
    installation_ref: String,
    environment: String,
    seller_ref: String,
    #[serde(default)]
    producer_contract: Option<ProducerContractSpec>,
    #[serde(default)]
    route_profile: Option<String>,
    #[serde(default)]
    ack_owner: Option<aifina_api::workers::finbridge::AckOwner>,
    donor_keys: BTreeMap<String, String>,
    origin: String,
    tls_pin_sha256: String,
    ca_pem: PathBuf,
    subscriber_kid: String,
    subscriber_signing_key_file: PathBuf,
    currencies: BTreeSet<CurrencyCode>,
    earliest_date: BusinessDate,
    #[serde(default)]
    opening: Option<OpeningSpec>,
    #[serde(default = "default_limit")]
    limit: u8,
    #[serde(default)]
    simplified_tax: bool,
    vat_rules: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    #[serde(default = "default_timeout_ms")]
    timeout_ms: u64,
    #[serde(default = "default_max_response_bytes")]
    max_response_bytes: usize,
}

const fn default_limit() -> u8 {
    DEFAULT_LIMIT
}
const fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}
const fn default_max_response_bytes() -> usize {
    DEFAULT_MAX_RESPONSE_BYTES
}

fn unavailable(message: &'static str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", message).with_status(503)
}

fn spki_sha256_hex(der: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
    let (rest, cert) = parse_x509_certificate(der).map_err(|_| "invalid X.509 certificate")?;
    if !rest.is_empty() {
        return Err("trailing certificate bytes".into());
    }
    Ok(hex::encode(Sha256::digest(cert.public_key().raw)))
}

fn decode_pem_certificates(pem: &[u8]) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let text = std::str::from_utf8(pem).map_err(|_| "CA PEM is not valid UTF-8")?;
    let mut certs = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN CERTIFICATE-----") {
        let after_begin = &rest[start + "-----BEGIN CERTIFICATE-----".len()..];
        let end = after_begin
            .find("-----END CERTIFICATE-----")
            .ok_or("unterminated certificate block in CA PEM")?;
        let b64: String = after_begin[..end]
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        certs.push(STANDARD.decode(b64)?);
        rest = &after_begin[end + "-----END CERTIFICATE-----".len()..];
    }
    if certs.is_empty() {
        return Err("CA PEM contains no certificates".into());
    }
    Ok(certs)
}

fn decode_verifying_key(raw: &str) -> Result<VerifyingKey, Box<dyn std::error::Error>> {
    let trimmed = raw.trim();
    let bytes = if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        hex::decode(trimmed)?
    } else {
        STANDARD.decode(trimmed)?
    };
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "donor verifying key must decode to exactly 32 bytes")?;
    Ok(VerifyingKey::from_bytes(&arr)?)
}

fn validate_origin(raw: &str) -> Result<String, Box<dyn std::error::Error>> {
    let url = Url::parse(raw)?;
    if url.scheme() != "https"
        || url.host().is_none()
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("FinBridge origin must be a bare https:// origin".into());
    }
    Ok(url.origin().ascii_serialization())
}

fn resolve_path(base_dir: &Path, candidate: &Path) -> PathBuf {
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base_dir.join(candidate)
    }
}

/// Real pinned-HTTPS [`EgressPort`] constructed from a subscription's host configuration.
pub(crate) struct PinnedFinBridgeEgress {
    client: Client,
    origin: String,
    pin_sha256: String,
    max_response_bytes: usize,
}

impl PinnedFinBridgeEgress {
    fn open(
        origin: String,
        pin_sha256: String,
        ca_pem_path: &Path,
        timeout_ms: u64,
        max_response_bytes: usize,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        if !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms)
            || !(1..=DEFAULT_MAX_RESPONSE_BYTES).contains(&max_response_bytes)
        {
            return Err("FinBridge timeout or response size limit out of range".into());
        }
        let pin = pin_sha256.trim().to_ascii_lowercase();
        if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("FinBridge TLS pin must be 64 hex digits".into());
        }
        let ca_bytes = std::fs::read(ca_pem_path).map_err(|e| {
            format!(
                "cannot read FinBridge CA PEM '{}': {e}",
                ca_pem_path.display()
            )
        })?;
        let der_certs = decode_pem_certificates(&ca_bytes)?;
        let mut pin_matched = false;
        for der in &der_certs {
            if spki_sha256_hex(der)? == pin {
                pin_matched = true;
                break;
            }
        }
        if !pin_matched {
            return Err("FinBridge tlsPinSha256 does not match any certificate in caPem".into());
        }
        let roots = Certificate::from_pem_bundle(&ca_bytes)?;
        let mut builder = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .tls_built_in_root_certs(false)
            .min_tls_version(Version::TLS_1_3)
            .timeout(Duration::from_millis(timeout_ms));
        for root in roots {
            builder = builder.add_root_certificate(root);
        }
        let client = builder.build()?;
        Ok(Self {
            client,
            origin,
            pin_sha256: pin,
            max_response_bytes,
        })
    }

    fn target_allowed(&self, target_uri: &str) -> bool {
        target_uri
            .strip_prefix(&self.origin)
            .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('?'))
    }

    async fn send(&self, request: &EgressRequest) -> Result<EgressResponse, ProblemDetails> {
        if request.tls_pin_sha256.as_deref() != Some(self.pin_sha256.as_str())
            || !self.target_allowed(&request.target_uri)
        {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "FinBridge egress request escaped configured origin or pin",
            )
            .with_status(403));
        }
        let mut req = match request.method {
            EgressHttpMethod::Get => self.client.get(&request.target_uri),
            EgressHttpMethod::Post => self.client.post(&request.target_uri),
            _ => {
                return Err(ProblemDetails::from_code(
                    "aifina.finbridge.invalid_contract",
                    "unsupported FinBridge HTTP method",
                )
                .with_status(422));
            }
        };
        for (name, value) in &request.headers {
            req = req.header(name, value);
        }
        if let Some(body) = &request.body_bytes {
            req = req.body(body.clone());
        }
        let mut response = req
            .send()
            .await
            .map_err(|_| unavailable("FinBridge producer unreachable"))?;
        let status_code = response.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in response.headers() {
            let key = name.as_str();
            if matches!(
                key,
                "x-axioma-wire-signature" | aifina_api::workers::finbridge::MANIFEST_HEADER
            ) && headers.contains_key(key)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.finbridge.invalid_contract",
                    "duplicate FinBridge security header",
                )
                .with_status(422));
            }
            if let Ok(text) = value.to_str() {
                headers.insert(key.to_owned(), text.to_owned());
            }
        }
        let mut body_bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| unavailable("Incomplete FinBridge producer response"))?
        {
            if chunk.len() > self.max_response_bytes - body_bytes.len() {
                return Err(unavailable("FinBridge response exceeded configured limit"));
            }
            body_bytes.extend_from_slice(&chunk);
        }
        Ok(EgressResponse {
            status_code,
            headers,
            body_bytes,
        })
    }
}

impl EgressPort for PinnedFinBridgeEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        request: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(self.send(request))
    }
}

/// Summary of loading FinBridge subscriptions from process configuration at server startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LoadedFinBridgeConfig {
    pub(crate) configured: usize,
    pub(crate) route_profiles: Vec<&'static str>,
}

/// Load FinBridge subscriptions from `config_path` into `state` via `ApiState::with_finbridge`.
///
/// - When `enabled` is `false`, returns with an empty registry without reading `config_path`.
/// - When `enabled` is `true` and `config_path` is `None`, leaves the registry empty.
/// - Any unreadable, malformed, duplicate, or invalid configuration returns `Err` instead of
///   silently falling back to an empty registry.
pub(crate) fn install_finbridge_from_config(
    mut state: ApiState,
    enabled: bool,
    config_path: Option<&Path>,
) -> Result<(ApiState, LoadedFinBridgeConfig), Box<dyn std::error::Error>> {
    if !enabled {
        return Ok((
            state,
            LoadedFinBridgeConfig {
                configured: 0,
                route_profiles: Vec::new(),
            },
        ));
    }
    let Some(path) = config_path else {
        return Ok((
            state,
            LoadedFinBridgeConfig {
                configured: 0,
                route_profiles: Vec::new(),
            },
        ));
    };
    let raw = std::fs::read(path).map_err(|e| {
        format!(
            "cannot read AIFINA_FINBRIDGE_CONFIG '{}': {e}",
            path.display()
        )
    })?;
    scan_json_strict(&raw).map_err(|e| format!("invalid FinBridge config JSON: {e}"))?;
    let parsed: FinBridgeProcessConfig = serde_json::from_slice(&raw)
        .map_err(|e| format!("invalid FinBridge config schema: {e}"))?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));

    let mut subscriptions: Vec<Arc<Subscription>> = Vec::with_capacity(parsed.subscriptions.len());
    let mut route_profiles = Vec::with_capacity(parsed.subscriptions.len());
    let mut seen_scopes = BTreeSet::new();
    let mut seen_sub_keys = BTreeSet::new();
    let mut staged_donor_keys: BTreeMap<String, VerifyingKey> = BTreeMap::new();

    for entry in parsed.subscriptions {
        let origin = validate_origin(&entry.origin)?;
        let ca_path = resolve_path(base_dir, &entry.ca_pem);
        let key_path = resolve_path(base_dir, &entry.subscriber_signing_key_file);
        let subscriber_key = load_or_init_external_signing_key(&key_path, false)
            .map_err(|e| format!("cannot load FinBridge subscriber signing key: {e}"))?;
        let mut donor_keys = BTreeMap::new();
        for (kid, key_raw) in entry.donor_keys {
            if kid.trim().is_empty() {
                return Err("FinBridge donor key kid must not be empty".into());
            }
            donor_keys.insert(kid, decode_verifying_key(&key_raw)?);
        }
        let opening = match entry.opening {
            Some(o) => Some((
                o.cursor
                    .parse::<i64>()
                    .map_err(|_| "invalid opening cursor")?,
                o.version
                    .parse::<i64>()
                    .map_err(|_| "invalid opening version")?,
            )),
            None => None,
        };
        let egress: Arc<dyn EgressPort> = Arc::new(PinnedFinBridgeEgress::open(
            origin.clone(),
            entry.tls_pin_sha256.clone(),
            &ca_path,
            entry.timeout_ms,
            entry.max_response_bytes,
        )?);
        let spec = SubscriptionSpec {
            tenant_id: TenantId::parse(&entry.tenant_id)?,
            org_id: OrgId::parse(&entry.org_id)?,
            actor_id: ActorId::parse(&entry.actor_id)?,
            role: entry.role,
            tenant_ref: entry.tenant_ref,
            subscriber_ref: entry.subscriber_ref,
            installation_ref: entry.installation_ref,
            environment: entry.environment,
            seller_ref: entry.seller_ref,
            producer_contract: entry.producer_contract,
            route_profile: entry.route_profile,
            ack_owner: entry.ack_owner,
            donor_keys,
            origin,
            tls_pin_sha256: entry.tls_pin_sha256,
            subscriber_kid: entry.subscriber_kid,
            subscriber_key,
            currencies: entry.currencies,
            earliest_date: entry.earliest_date,
            opening,
            limit: entry.limit,
            simplified_tax: entry.simplified_tax,
            vat_rules: entry.vat_rules,
        };
        let (sub, keys) =
            build_subscription(spec, egress).map_err(|p| format!("{}: {}", p.code, p.detail))?;
        if !seen_scopes.insert(sub.scope_fingerprint()) {
            return Err("duplicate FinBridge subscription scope in config".into());
        }
        if !seen_sub_keys.insert(sub.subscriber_verifying_key().to_bytes()) {
            return Err("duplicate FinBridge subscriber signing key in config".into());
        }
        for (kid, key) in keys {
            if let Some(existing) = state.wire_verifying_keys.get(&kid)
                && existing != &key
            {
                return Err(format!(
                    "FinBridge donor kid `{kid}` conflicts with existing wire verifying key"
                )
                .into());
            }
            if let Some(existing) = staged_donor_keys.get(&kid)
                && existing != &key
            {
                return Err(format!(
                    "FinBridge donor kid `{kid}` conflicts across configured subscriptions"
                )
                .into());
            }
            staged_donor_keys.insert(kid, key);
        }
        route_profiles.push(sub.route_profile());
        subscriptions.push(sub);
    }

    state.wire_verifying_keys.extend(staged_donor_keys);
    let configured = subscriptions.len();
    state = state.with_finbridge(subscriptions);
    Ok((
        state,
        LoadedFinBridgeConfig {
            configured,
            route_profiles,
        },
    ))
}

#[cfg(test)]
#[path = "finbridge_config_tests.rs"]
mod tests;
