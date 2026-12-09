//! Authenticated transport to the deployment's controlled payroll egress gateway.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use aifina_config_payroll::application::egress_routes;
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use reqwest::{Certificate, Client, Identity, Url};
use serde::Deserialize;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GatewayConfig {
    gateway_url: String,
    gateway_ca_pem: PathBuf,
    identity_pem: PathBuf,
    fns_npd_pin_sha256: String,
    sfr_efs1_pin_sha256: String,
    timeout_ms: u64,
    max_response_bytes: usize,
}

fn unavailable(message: &'static str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", message).with_status(503)
}

impl GatewayConfig {
    fn validate(&self) -> Result<Url, ProblemDetails> {
        let url = Url::parse(&self.gateway_url)
            .map_err(|_| unavailable("Invalid payroll gateway HTTPS URL"))?;
        if url.scheme() != "https"
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(unavailable(
                "Payroll gateway requires a fixed HTTPS endpoint",
            ));
        }
        for pin in [&self.fns_npd_pin_sha256, &self.sfr_efs1_pin_sha256] {
            if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(unavailable(
                    "Each payroll provider requires a SHA-256 TLS pin (64 hex digits)",
                ));
            }
        }
        if !(1..=120_000).contains(&self.timeout_ms)
            || !(1..=4_194_304).contains(&self.max_response_bytes)
        {
            return Err(unavailable(
                "Payroll gateway timeout must be 1..120000 ms and response limit 1..4194304 bytes",
            ));
        }
        Ok(url)
    }
}

/// The HTTP peer is the single configured mTLS gateway. Provider URIs are envelope data.
pub(crate) struct PayrollGateway {
    client: Client,
    url: Url,
    config: GatewayConfig,
}

impl PayrollGateway {
    pub(crate) fn open(path: &Path) -> Result<Self, ProblemDetails> {
        let raw =
            std::fs::read(path).map_err(|_| unavailable("Cannot read payroll gateway config"))?;
        scan_json_strict(&raw).map_err(|_| unavailable("Invalid payroll gateway JSON"))?;
        let config: GatewayConfig = serde_json::from_slice(&raw)
            .map_err(|_| unavailable("Invalid payroll gateway configuration fields"))?;
        let url = config.validate()?;
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let ca = std::fs::read(dir.join(&config.gateway_ca_pem))
            .map_err(|_| unavailable("Cannot read payroll gateway CA PEM"))?;
        let roots = Certificate::from_pem_bundle(&ca)
            .map_err(|_| unavailable("Invalid payroll gateway CA PEM"))?;
        if roots.is_empty() {
            return Err(unavailable(
                "Payroll gateway CA PEM contains no certificates",
            ));
        }
        let pem = Zeroizing::new(
            std::fs::read(dir.join(&config.identity_pem))
                .map_err(|_| unavailable("Cannot read payroll mTLS identity PEM"))?,
        );
        let identity = Identity::from_pem(&pem)
            .map_err(|_| unavailable("Invalid payroll mTLS client certificate and key PEM"))?;
        let mut builder = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .tls_built_in_root_certs(false)
            .identity(identity)
            .timeout(Duration::from_millis(config.timeout_ms));
        for root in roots {
            builder = builder.add_root_certificate(root);
        }
        let client = builder
            .build()
            .map_err(|_| unavailable("Cannot configure payroll gateway TLS"))?;
        Ok(Self {
            client,
            url,
            config,
        })
    }
    pub(crate) async fn forward(
        &self,
        request: &EgressRequest,
    ) -> Result<EgressResponse, ProblemDetails> {
        let body = canonicalize_jcs_bytes(request)
            .map_err(|_| unavailable("Cannot encode payroll gateway request"))?;
        let response = self
            .client
            .post(self.url.clone())
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| unavailable("Payroll gateway request failed"))?;
        if !response.status().is_success() {
            return Err(unavailable("Payroll gateway rejected the request"));
        }
        self.decode(response).await
    }
    async fn decode(
        &self,
        mut response: reqwest::Response,
    ) -> Result<EgressResponse, ProblemDetails> {
        let limit = self.config.max_response_bytes;
        let mut reply = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| unavailable("Incomplete payroll gateway response"))?
        {
            if chunk.len() > limit - reply.len() {
                return Err(unavailable(
                    "Payroll gateway response exceeds the configured limit",
                ));
            }
            reply.extend_from_slice(&chunk);
        }
        scan_json_strict(&reply)
            .map_err(|_| unavailable("Invalid payroll gateway response JSON"))?;
        let envelope: EgressResponse = serde_json::from_slice(&reply)
            .map_err(|_| unavailable("Invalid payroll gateway response fields"))?;
        if canonicalize_jcs_bytes(&envelope)
            .map_err(|_| unavailable("Invalid payroll gateway response"))?
            != reply
        {
            return Err(unavailable(
                "Payroll gateway response must be canonical JCS",
            ));
        }
        Ok(envelope)
    }
}

impl EgressPort for PayrollGateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        request: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            if !egress_routes::allows(request) {
                return Err(ProblemDetails::from_code(
                    "aifina.payroll.egress_route_denied",
                    "Unsupported payroll egress route",
                )
                .with_status(403));
            }
            let mut outbound = request.clone();
            let pin = if outbound.connector_key == "fns_npd" {
                &self.config.fns_npd_pin_sha256
            } else {
                &self.config.sfr_efs1_pin_sha256
            };
            outbound.tls_pin_sha256 = Some(pin.to_ascii_lowercase());
            self.forward(&outbound).await
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a aifina_core::OrgId,
        delivery_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            let response = self
                .client
                .get(self.url.clone())
                .query(&[("orgId", org.as_str()), ("deliveryKey", delivery_key)])
                .send()
                .await
                .map_err(|_| unavailable("Payroll gateway receipt lookup failed"))?;
            match response.status() {
                reqwest::StatusCode::NOT_FOUND => Ok(None),
                reqwest::StatusCode::OK => self.decode(response).await.map(Some),
                _ => Err(unavailable("Payroll gateway receipt status unavailable")),
            }
        })
    }
}

pub(crate) struct PinnedGateway(pub(crate) PayrollGateway);
impl EgressPort for PinnedGateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(self.0.forward(r))
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a aifina_core::OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        self.0.lookup_delivery_receipt(org, key)
    }
}

#[cfg(test)]
mod tests;
