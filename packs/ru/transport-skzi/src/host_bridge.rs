//! 3-driver Host Crypto/TLS Bridge interface (`PKCS#11`, `GOST TLS Proxy`, `Local WS Relay`)
//! isolated behind [`aifina_parser_sandbox::OsSandboxRunner`].
//!
//! Enforces:
//! - Mandatory [`OsSandboxRunner::verify_policy`] before any driver invocation
//! - Path traversal / NUL-byte bans on PKCS#11 shared libraries (`cryptoki`)
//! - Strict loopback (`127.0.0.1`) + HTTPS allowlist + 64-hex SPKI pin on `GOST TLS Proxy`
//! - Strict loopback (`127.0.0.1`) + WYSIWYS 4-digit SAS + `<= 120s` TTL [`SigningIntentEnvelope`]
//!   on `Local WS Relay` (never relies on `navigator.permissions.query('local-network-access')`).

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_parser_sandbox::{OsSandboxPolicy, OsSandboxRunner, WorkerRequest};
use aifina_ports::SigningIntentEnvelope;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.skzi.host_bridge_invalid", detail.to_string())
        .with_status(422)
}

fn bridge_err(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.skzi.host_bridge_error", detail.to_string()).with_status(502)
}

/// Identifies one of the 3 Host Crypto/TLS Bridge drivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostBridgeDriverKind {
    /// Hardware GOST token driver over PKCS#11 (`cryptoki`, e.g. Rutoken ECP / JaCarta).
    Pkcs11,
    /// Isolated GOST TLS 1.2/1.3 local egress proxy for Russian banking/gov/EDO endpoints.
    GostTlsProxy,
    /// Authenticated loopback `127.0.0.1` / Native Messaging WS relay for WYSIWYS signing.
    LocalWsRelay,
}

impl HostBridgeDriverKind {
    /// Extension operation identifier dispatched through [`WorkerRequest::Extension`].
    #[must_use]
    pub const fn extension_op(self) -> &'static str {
        match self {
            Self::Pkcs11 => "host_crypto.pkcs11",
            Self::GostTlsProxy => "host_crypto.gost_tls_proxy",
            Self::LocalWsRelay => "host_crypto.local_ws_relay",
        }
    }
}

/// Configuration for the hardware PKCS#11 bridge driver (`librtpkcs11ecp.so` / `rtPKCS11ECP.dll`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pkcs11DriverConfig {
    /// Absolute path to the PKCS#11 shared library.
    pub module_path: PathBuf,
    /// Target PKCS#11 slot identifier.
    pub slot_id: u64,
    /// Whether PIN entry must occur interactively outside persisted config.
    pub require_interactive_pin: bool,
}

/// Configuration for the isolated GOST TLS egress proxy driver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GostTlsProxyConfig {
    /// Local loopback bind address (strictly `127.0.0.1:<port>`).
    pub listen_addr: String,
    /// Explicitly allowlisted HTTPS upstream hosts (e.g. `sbi.sberbank.ru`).
    pub allowed_upstream_hosts: Vec<String>,
    /// Mandatory 64-char hex SPKI pin enforced on upstream GOST TLS handshakes.
    pub upstream_tls_pin_sha256: String,
    /// Path to certified CryptoPro / OpenSSL-GOST binary or engine directory.
    pub engine_dir: PathBuf,
}

/// Configuration for the authenticated loopback `127.0.0.1` / Native Messaging WS relay driver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalWsRelayConfig {
    /// Loopback WebSocket URI (`ws://127.0.0.1:<port>/...` or `wss://127.0.0.1:<port>/...`).
    pub relay_uri: String,
    /// Require explicit 4-digit WYSIWYS SAS confirmation on every signing intent.
    pub require_wysiwys_sas: bool,
    /// Allowed browser/desktop origin allowlist.
    pub allowed_origins: Vec<String>,
}

/// Tagged configuration union for the 3 Host Crypto/TLS Bridge drivers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "driver", rename_all = "snake_case")]
pub enum HostBridgeDriverConfig {
    /// PKCS#11 hardware token driver.
    Pkcs11(Pkcs11DriverConfig),
    /// GOST TLS Proxy driver.
    GostTlsProxy(GostTlsProxyConfig),
    /// Local WS Relay driver.
    LocalWsRelay(LocalWsRelayConfig),
}

/// Canonical request dispatched through [`HostCryptoBridgeDriver`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCryptoBridgeRequest {
    /// Driver-specific action (`"list_slots"`, `"sign_digest"`, `"proxy_request"`, `"relay_intent"`).
    pub action: String,
    /// Optional WYSIWYS [`SigningIntentEnvelope`] (mandatory for `LocalWsRelay` signing actions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_intent: Option<SigningIntentEnvelope>,
    /// Optional operator-confirmed 4-digit SAS code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_sas: Option<String>,
    /// Evaluation timestamp in Unix epoch seconds for intent TTL validation.
    pub now_epoch_seconds: i64,
    /// Optional binary payload forwarded in the `AFSB` frame body (e.g. digest or DER payload).
    #[serde(default)]
    pub body_bytes: Vec<u8>,
}

/// Canonical response returned by an isolated [`HostCryptoBridgeDriver`] execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCryptoBridgeResponse {
    /// Active driver kind that serviced the request.
    pub driver: HostBridgeDriverKind,
    /// Whether the sandboxed driver invocation succeeded.
    pub ok: bool,
    /// Canonical JCS JSON metadata returned by the worker.
    pub metadata_jcs: String,
    /// Raw binary output bytes (e.g. detached signature DER or TLS response body).
    pub output_bytes: Vec<u8>,
}

/// Unified interface implemented by all 3 Host Crypto/TLS Bridge drivers over [`OsSandboxRunner`].
pub trait HostCryptoBridgeDriver: Send + Sync {
    /// Returns the driver kind (`Pkcs11`, `GostTlsProxy`, or `LocalWsRelay`).
    fn driver_kind(&self) -> HostBridgeDriverKind;

    /// Validates static security invariants of the driver's configuration.
    fn validate_config(&self) -> Result<(), ProblemDetails>;

    /// Executes `request` inside `runner` under `policy`, failing closed on policy/config errors.
    fn execute_sandboxed(
        &self,
        runner: &dyn OsSandboxRunner,
        policy: &OsSandboxPolicy,
        request: &HostCryptoBridgeRequest,
    ) -> Result<HostCryptoBridgeResponse, ProblemDetails>;
}

fn validate_clean_path(path: &std::path::Path, label: &str) -> Result<(), ProblemDetails> {
    let text = path.to_string_lossy();
    if text.trim().is_empty() || text.contains("..") || text.contains('\0') {
        return Err(invalid(format!(
            "{label} must be a clean non-empty path without `..`"
        )));
    }
    Ok(())
}

fn is_strict_loopback_host(host: &str) -> bool {
    host == "127.0.0.1"
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() && ip.is_ipv4())
}

fn run_extension_in_sandbox(
    runner: &dyn OsSandboxRunner,
    policy: &OsSandboxPolicy,
    driver: HostBridgeDriverKind,
    params: Value,
    body: &[u8],
) -> Result<HostCryptoBridgeResponse, ProblemDetails> {
    runner.verify_policy(policy)?;
    let worker_req = WorkerRequest::Extension {
        kind: driver.extension_op().to_owned(),
        params,
    };
    let outcome = runner.run_isolated(policy, &worker_req, body)?;
    let response = outcome
        .response
        .ok_or_else(|| bridge_err("sandboxed host crypto worker exited without AFSB response"))?;
    if !response.ok {
        return Err(bridge_err(response.detail.unwrap_or_else(|| {
            "sandboxed host crypto driver failed".to_owned()
        })));
    }
    let metadata_bytes = canonicalize_jcs_bytes(&response.payload).map_err(invalid)?;
    let metadata_jcs = String::from_utf8(metadata_bytes).map_err(invalid)?;
    Ok(HostCryptoBridgeResponse {
        driver,
        ok: true,
        metadata_jcs,
        output_bytes: outcome.response_body,
    })
}

/// Driver 1: PKCS#11 hardware token driver (`cryptoki` / Rutoken / JaCarta) over [`OsSandboxRunner`].
#[derive(Clone, Debug)]
pub struct Pkcs11BridgeDriver {
    config: Pkcs11DriverConfig,
}

impl Pkcs11BridgeDriver {
    /// Constructs a validated PKCS#11 bridge driver.
    pub fn new(config: Pkcs11DriverConfig) -> Result<Self, ProblemDetails> {
        let driver = Self { config };
        driver.validate_config()?;
        Ok(driver)
    }

    /// Returns the driver configuration.
    #[must_use]
    pub fn config(&self) -> &Pkcs11DriverConfig {
        &self.config
    }
}

impl HostCryptoBridgeDriver for Pkcs11BridgeDriver {
    fn driver_kind(&self) -> HostBridgeDriverKind {
        HostBridgeDriverKind::Pkcs11
    }

    fn validate_config(&self) -> Result<(), ProblemDetails> {
        validate_clean_path(&self.config.module_path, "pkcs11.module_path")?;
        if !self.config.require_interactive_pin {
            return Err(invalid(
                "PKCS#11 bridge must enforce interactive PIN entry (never persist raw PIN)",
            ));
        }
        Ok(())
    }

    fn execute_sandboxed(
        &self,
        runner: &dyn OsSandboxRunner,
        policy: &OsSandboxPolicy,
        request: &HostCryptoBridgeRequest,
    ) -> Result<HostCryptoBridgeResponse, ProblemDetails> {
        self.validate_config()?;
        if request.action.trim().is_empty() {
            return Err(invalid("PKCS#11 bridge action must not be empty"));
        }
        let params = json!({
            "action": request.action,
            "modulePath": self.config.module_path,
            "slotId": self.config.slot_id
        });
        run_extension_in_sandbox(
            runner,
            policy,
            HostBridgeDriverKind::Pkcs11,
            params,
            &request.body_bytes,
        )
    }
}

/// Driver 2: Isolated GOST TLS egress proxy driver over [`OsSandboxRunner`].
#[derive(Clone, Debug)]
pub struct GostTlsProxyDriver {
    config: GostTlsProxyConfig,
}

impl GostTlsProxyDriver {
    /// Constructs a validated GOST TLS proxy driver.
    pub fn new(config: GostTlsProxyConfig) -> Result<Self, ProblemDetails> {
        let driver = Self { config };
        driver.validate_config()?;
        Ok(driver)
    }
}

impl HostCryptoBridgeDriver for GostTlsProxyDriver {
    fn driver_kind(&self) -> HostBridgeDriverKind {
        HostBridgeDriverKind::GostTlsProxy
    }

    fn validate_config(&self) -> Result<(), ProblemDetails> {
        validate_clean_path(&self.config.engine_dir, "gost_tls_proxy.engine_dir")?;
        let (host, port_str) = self
            .config
            .listen_addr
            .rsplit_once(':')
            .ok_or_else(|| invalid("listen_addr must be `127.0.0.1:<port>`"))?;
        if !is_strict_loopback_host(host) || port_str.parse::<u16>().map_or(true, |p| p == 0) {
            return Err(invalid(
                "GOST TLS proxy must bind strictly to 127.0.0.1:<non-zero port>",
            ));
        }
        if self.config.allowed_upstream_hosts.is_empty()
            || self
                .config
                .allowed_upstream_hosts
                .iter()
                .any(|h| h.trim().is_empty() || h.contains('*'))
        {
            return Err(invalid(
                "GOST TLS proxy requires explicit non-wildcard allowed_upstream_hosts",
            ));
        }
        if hex::decode(&self.config.upstream_tls_pin_sha256).map_or(true, |b| b.len() != 32) {
            return Err(invalid("GOST TLS proxy requires a 64-hex SHA-256 SPKI pin"));
        }
        Ok(())
    }

    fn execute_sandboxed(
        &self,
        runner: &dyn OsSandboxRunner,
        policy: &OsSandboxPolicy,
        request: &HostCryptoBridgeRequest,
    ) -> Result<HostCryptoBridgeResponse, ProblemDetails> {
        self.validate_config()?;
        let params = json!({
            "action": request.action,
            "listenAddr": self.config.listen_addr,
            "allowedUpstreamHosts": self.config.allowed_upstream_hosts,
            "upstreamTlsPinSha256": self.config.upstream_tls_pin_sha256,
            "engineDir": self.config.engine_dir
        });
        run_extension_in_sandbox(
            runner,
            policy,
            HostBridgeDriverKind::GostTlsProxy,
            params,
            &request.body_bytes,
        )
    }
}

/// Driver 3: Loopback `127.0.0.1` / Native Messaging WS relay driver enforcing WYSIWYS SAS.
#[derive(Clone, Debug)]
pub struct LocalWsRelayDriver {
    config: LocalWsRelayConfig,
}

impl LocalWsRelayDriver {
    /// Constructs a validated Local WS Relay driver.
    pub fn new(config: LocalWsRelayConfig) -> Result<Self, ProblemDetails> {
        let driver = Self { config };
        driver.validate_config()?;
        Ok(driver)
    }
}

impl HostCryptoBridgeDriver for LocalWsRelayDriver {
    fn driver_kind(&self) -> HostBridgeDriverKind {
        HostBridgeDriverKind::LocalWsRelay
    }

    fn validate_config(&self) -> Result<(), ProblemDetails> {
        let parsed = url::Url::parse(&self.config.relay_uri).map_err(invalid)?;
        if !matches!(parsed.scheme(), "ws" | "wss") {
            return Err(invalid("local WS relay URI must use ws:// or wss://"));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| invalid("local WS relay URI missing host"))?;
        if !is_strict_loopback_host(host) {
            return Err(invalid(
                "local WS relay must bind strictly to 127.0.0.1 loopback",
            ));
        }
        if !self.config.require_wysiwys_sas {
            return Err(invalid("local WS relay must enforce 4-digit WYSIWYS SAS"));
        }
        if self.config.allowed_origins.is_empty() {
            return Err(invalid("local WS relay requires explicit allowed_origins"));
        }
        Ok(())
    }

    fn execute_sandboxed(
        &self,
        runner: &dyn OsSandboxRunner,
        policy: &OsSandboxPolicy,
        request: &HostCryptoBridgeRequest,
    ) -> Result<HostCryptoBridgeResponse, ProblemDetails> {
        self.validate_config()?;
        let intent = request
            .signing_intent
            .as_ref()
            .ok_or_else(|| invalid("local WS relay requires a SigningIntentEnvelope"))?;
        intent.validate(request.now_epoch_seconds)?;
        let sas = request
            .confirmed_sas
            .as_deref()
            .ok_or_else(|| invalid("local WS relay requires confirmed 4-digit WYSIWYS SAS"))?;
        intent.verify_sas_confirmation(sas)?;

        let params = json!({
            "action": request.action,
            "relayUri": self.config.relay_uri,
            "allowedOrigins": self.config.allowed_origins,
            "intentId": intent.intent_id.as_str(),
            "payloadSha256Hex": intent.payload_sha256_hex
        });
        run_extension_in_sandbox(
            runner,
            policy,
            HostBridgeDriverKind::LocalWsRelay,
            params,
            &request.body_bytes,
        )
    }
}

/// Facade routing Host Crypto/TLS Bridge operations across the 3 drivers over [`OsSandboxRunner`].
pub struct HostCryptoBridge {
    runner: Arc<dyn OsSandboxRunner>,
    policy: OsSandboxPolicy,
    driver: Box<dyn HostCryptoBridgeDriver>,
}

impl HostCryptoBridge {
    /// Builds a sandboxed bridge for `config` and verifies both driver and OS sandbox policies.
    pub fn from_config(
        runner: Arc<dyn OsSandboxRunner>,
        policy: OsSandboxPolicy,
        config: HostBridgeDriverConfig,
    ) -> Result<Self, ProblemDetails> {
        runner.verify_policy(&policy)?;
        let driver: Box<dyn HostCryptoBridgeDriver> = match config {
            HostBridgeDriverConfig::Pkcs11(cfg) => Box::new(Pkcs11BridgeDriver::new(cfg)?),
            HostBridgeDriverConfig::GostTlsProxy(cfg) => Box::new(GostTlsProxyDriver::new(cfg)?),
            HostBridgeDriverConfig::LocalWsRelay(cfg) => Box::new(LocalWsRelayDriver::new(cfg)?),
        };
        Ok(Self {
            runner,
            policy,
            driver,
        })
    }

    /// Returns the active driver kind.
    #[must_use]
    pub fn driver_kind(&self) -> HostBridgeDriverKind {
        self.driver.driver_kind()
    }

    /// Dispatches `request` inside the verified OS sandbox.
    pub fn execute(
        &self,
        request: &HostCryptoBridgeRequest,
    ) -> Result<HostCryptoBridgeResponse, ProblemDetails> {
        self.driver
            .execute_sandboxed(self.runner.as_ref(), &self.policy, request)
    }
}
