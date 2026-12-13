//! Deploy-time registry allowlist, mTLS gateway and dossier signing identity.
use crate::adapters::payroll_egress::PayrollGateway;
use aifina_core::ProblemDetails;
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::art54_1_ru_registries::{RegistryConfig, RegistryHost};
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    registry: RegistryConfig,
    gateway_config: PathBuf,
    signing_key: PathBuf,
}
struct Gateway(PayrollGateway, RegistryConfig);
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            if !self.1.approves(r) {
                return Err(unavailable());
            }
            self.0.forward(r).await
        })
    }
}
/// Missing deployment configuration closes refresh while stored results remain readable.
pub fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "Due diligence registry is unavailable",
    )
    .with_status(503)
}
/// Open the host's configured registry. Standalone can supply its approved local egress port.
pub fn configured(
    local: Option<Arc<dyn EgressPort>>,
) -> Result<Option<Arc<RegistryHost>>, ProblemDetails> {
    let Some(path) = std::env::var_os("AIFINA_DILIGENCE_CONFIG").map(PathBuf::from) else {
        return Ok(None);
    };
    let config: Config = serde_json::from_slice(&std::fs::read(&path).map_err(|_| unavailable())?)
        .map_err(|_| unavailable())?;
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    let gateway = match local {
        Some(g) => g,
        None => Arc::new(Gateway(
            PayrollGateway::open(&dir.join(config.gateway_config))?,
            config.registry.clone(),
        )),
    };
    let signer = crate::pii_vault_runtime::load_or_init_external_signing_key(
        &dir.join(config.signing_key),
        false,
    )
    .map_err(|e| e.to_problem_details())?;
    Ok(Some(Arc::new(RegistryHost {
        config: config.registry,
        gateway,
        signer,
    })))
}

pub use aifina_store_pg::adapters::legal_evidence::seal;
