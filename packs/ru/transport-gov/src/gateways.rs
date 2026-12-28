//! RU government submission gateways implementing [`erp_sdk_submission::SubmissionGatewayPlugin`].

use std::sync::Arc;

use erp_sdk_submission::{
    DeliveryEndpoint, SubmissionGatewayPlugin, SubmissionGatewayReceipt, SubmissionGatewayRegistry,
    SubmissionGatewayRequest,
};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, EgressPort};

use crate::invalid;

/// Configuration for a pinned RU statutory submission gateway endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuGovGatewayConfig {
    /// Lowercase gateway code (`kontur_extern`, `astral_platform`, `sfr_sedo`, `fts_statform`).
    pub gateway_code: &'static str,
    /// Protocol family (`tks`, `sedo`, `eaeu`).
    pub protocol_family: &'static str,
    /// Upstream connector key passed on [`aifina_ports::EgressRequest`].
    pub connector_key: &'static str,
    /// Supported statutory form codes.
    pub supported_forms: &'static [&'static str],
    /// Optional pinned HTTPS endpoint (configured at runtime from host secrets/config).
    pub endpoint: Option<DeliveryEndpoint>,
}

/// Pinned RU government submission gateway plugin.
#[derive(Clone, Debug)]
pub struct RuGovGatewayPlugin {
    config: RuGovGatewayConfig,
}

impl RuGovGatewayPlugin {
    /// Creates a new RU government gateway plugin from `config`.
    #[must_use]
    pub const fn new(config: RuGovGatewayConfig) -> Self {
        Self { config }
    }
}

impl SubmissionGatewayPlugin for RuGovGatewayPlugin {
    fn gateway_code(&self) -> &str {
        self.config.gateway_code
    }

    fn protocol_family(&self) -> &str {
        self.config.protocol_family
    }

    fn supported_forms(&self) -> &[&str] {
        self.config.supported_forms
    }

    fn submit_signed_envelope<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: &'a SubmissionGatewayRequest,
        egress: &'a dyn EgressPort,
    ) -> BoxFuture<'a, Result<SubmissionGatewayReceipt, ProblemDetails>> {
        Box::pin(async move {
            if req.org_id != ctx.org_id {
                return Err(erp_sdk_submission::approval::forbidden());
            }
            let endpoint = self.config.endpoint.as_ref().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.submission.unconfigured_gateway",
                    format!(
                        "gateway `{}` endpoint is not configured",
                        self.config.gateway_code
                    ),
                )
                .with_status(503)
            })?;
            let egress_req = endpoint.request(
                &ctx.org_id,
                self.config.connector_key,
                &req.idempotency_key,
                req.payload_jcs.as_bytes().to_vec(),
            )?;
            let resp = egress.send_signed_or_pinned_request(&egress_req).await?;
            if !(200..300).contains(&resp.status_code) {
                return Err(invalid(format!(
                    "gateway `{}` rejected envelope with HTTP {}",
                    self.config.gateway_code, resp.status_code
                )));
            }
            Ok(SubmissionGatewayReceipt {
                gateway_code: self.config.gateway_code.to_owned(),
                submission_id: req.submission_id.clone(),
                external_docflow_id: format!("{}:{}", self.config.connector_key, req.submission_id),
                status_code: resp.status_code,
                accepted_at_epoch_seconds: jiff::Timestamp::now().as_second(),
                receipt_bytes: resp.body_bytes,
            })
        })
    }

    fn lookup_receipt<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        submission_id: &'a PrefixedUlid,
        egress: &'a dyn EgressPort,
    ) -> BoxFuture<'a, Result<Option<SubmissionGatewayReceipt>, ProblemDetails>> {
        Box::pin(async move {
            let Some(resp) = egress
                .lookup_delivery_receipt(&ctx.org_id, submission_id.as_str())
                .await?
            else {
                return Ok(None);
            };
            Ok(Some(SubmissionGatewayReceipt {
                gateway_code: self.config.gateway_code.to_owned(),
                submission_id: submission_id.clone(),
                external_docflow_id: format!("{}:{submission_id}", self.config.connector_key),
                status_code: resp.status_code,
                accepted_at_epoch_seconds: jiff::Timestamp::now().as_second(),
                receipt_bytes: resp.body_bytes,
            }))
        })
    }
}

/// Registers all RU government submission gateways (`kontur_extern`, `astral_platform`,
/// `sfr_sedo`, `fts_statform`) into `registry`.
pub fn register_ru_gov_gateways(registry: &mut SubmissionGatewayRegistry) {
    let specs = [
        RuGovGatewayConfig {
            gateway_code: "kontur_extern",
            protocol_family: "tks",
            connector_key: "KONTUR_EXTERN",
            supported_forms: &["1151001", "1152017", "1151006", "1151111", "0710099"],
            endpoint: None,
        },
        RuGovGatewayConfig {
            gateway_code: "astral_platform",
            protocol_family: "tks",
            connector_key: "ASTRAL_PLATFORM",
            supported_forms: &["1151001", "1152017", "1151006", "1151111", "0710099"],
            endpoint: None,
        },
        RuGovGatewayConfig {
            gateway_code: "sfr_sedo",
            protocol_family: "sedo",
            connector_key: "SFR_SEDO",
            supported_forms: &["10110", "32010", "EFS-1"],
            endpoint: None,
        },
        RuGovGatewayConfig {
            gateway_code: "fts_statform",
            protocol_family: "eaeu",
            connector_key: "FTS_STATFORM",
            supported_forms: &["PP891", "1151088"],
            endpoint: None,
        },
    ];
    for cfg in specs {
        registry.register(Arc::new(RuGovGatewayPlugin::new(cfg)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_all_ru_gov_gateways() {
        let mut reg = SubmissionGatewayRegistry::new();
        register_ru_gov_gateways(&mut reg);
        assert_eq!(
            reg.codes(),
            vec![
                "astral_platform",
                "fts_statform",
                "kontur_extern",
                "sfr_sedo"
            ]
        );
    }
}
