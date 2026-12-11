//! Approved registry gateway for the pack's consolidated counterparty extract.

use std::time::Duration;

use aifina_core::{
    BusinessDate, Money, OrgId, PartyId, ProblemDetails, WireMoney, canonicalize_jcs_bytes,
};
use aifina_parties::{domain::radar::*, ports::DueDiligenceRegistryPort};
use aifina_ports::{BoxFuture, EgressHttpMethod, EgressPort, EgressRequest, FileCustodyPort};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub mod dossier;

/// Only deployment configuration supplies these settings.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryConfig {
    /// Allowlisted HTTPS provider URI.
    pub uri: String,
    /// Expected provider SPKI fingerprint.
    pub pin: String,
    /// Inclusive large-deal threshold for this pack.
    pub threshold: Money,
}

impl RegistryConfig {
    /// Check the exact named endpoint before forwarding to the mTLS gateway.
    #[must_use]
    pub fn approves(&self, r: &EgressRequest) -> bool {
        r.connector_key == "ru_diligence_registry"
            && r.method == EgressHttpMethod::Post
            && r.target_uri == self.uri
            && r.tls_pin_sha256.as_ref() == Some(&self.pin)
            && self.pin.len() == 64
            && self.pin.bytes().all(|b| b.is_ascii_hexdigit())
            && self.uri.starts_with("https://")
    }
}

/// Gateway and artifact custody are supplied by the active host.
pub struct Registry<'a> {
    /// Pack-owned provider policy.
    pub config: &'a RegistryConfig,
    /// Controlled egress proxy.
    pub gateway: &'a dyn EgressPort,
    /// Tenant-scoped immutable extracts.
    pub custody: &'a dyn FileCustodyPort,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Extract {
    org: OrgId,
    party: PartyId,
    observed_on: BusinessDate,
    fresh_through: BusinessDate,
    status: Option<RegistryStatus>,
    age_months: Option<u32>,
    staff: Option<u32>,
    changes: Option<RecentChanges>,
    risk: Option<ComplianceRisk>,
    block: Option<AccountBlock>,
    debt: Option<WireMoney>,
    bad_supplier: Option<bool>,
}

pub(crate) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()).with_status(422)
}

pub(crate) fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "Registry evidence or custody unavailable",
    )
    .with_status(503)
}

fn evidence<T>(v: Option<T>, extract: &RegistryExtract) -> Evidence<T> {
    v.map_or(Evidence::Unavailable, |value| Evidence::Observed {
        value,
        extract: extract.clone(),
    })
}

impl DueDiligenceRegistryPort for Registry<'_> {
    fn fetch<'a>(
        &'a self,
        org: &'a OrgId,
        party: &'a PartyId,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<RegistryManifest, ProblemDetails>> {
        Box::pin(async move {
            let r = EgressRequest {
                org_id: org.clone(),
                connector_key: "ru_diligence_registry".into(),
                method: EgressHttpMethod::Post,
                target_uri: self.config.uri.clone(),
                headers: Default::default(),
                body_bytes: Some(
                    canonicalize_jcs_bytes(
                        &serde_json::json!({"org": org, "party": party, "asOf": as_of}),
                    )
                    .map_err(invalid)?,
                ),
                enforce_draft_only_payload_guard: false,
                tls_pin_sha256: Some(self.config.pin.clone()),
            };
            if !self.config.approves(&r) {
                return Err(unavailable());
            }
            static REGISTRY_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
            let _permit = REGISTRY_SLOTS.try_acquire().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.infra.rate_limited",
                    "Registry concurrency quota exhausted",
                )
                .with_status(429)
            })?;
            let reply = tokio::time::timeout(
                Duration::from_secs(5),
                self.gateway.send_signed_or_pinned_request(&r),
            )
            .await
            .map_err(|_| unavailable())??;
            if reply.status_code != 200 || reply.body_bytes.len() > 256 * 1024 {
                return Err(unavailable());
            }
            aifina_core::scan_json_strict(&reply.body_bytes).map_err(invalid)?;
            let x: Extract = serde_json::from_slice(&reply.body_bytes).map_err(invalid)?;
            if &x.org != org || &x.party != party || x.observed_on > x.fresh_through {
                return Err(unavailable());
            }
            let digest = Sha256::digest(&reply.body_bytes);
            let hex = hex::encode(digest);
            let put = self
                .custody
                .put_immutable_blob(org, &reply.body_bytes, "application/json", &hex)
                .await?;
            if put.sha256_hex != hex
                || put.blob_ref.0 != format!("vault://sha256/{hex}")
                || put.size_bytes != reply.body_bytes.len() as u64
            {
                return Err(unavailable());
            }
            let extract = RegistryExtract {
                source_ref: put.blob_ref.0,
                sha256: digest.into(),
                observed_on: x.observed_on,
                fresh_through: x.fresh_through,
            };
            Ok(RegistryManifest {
                org: x.org,
                party: x.party,
                status: evidence(x.status, &extract),
                age_months: evidence(x.age_months, &extract),
                staff: evidence(x.staff, &extract),
                changes: evidence(x.changes, &extract),
                risk: evidence(x.risk, &extract),
                block: evidence(x.block, &extract),
                debt: evidence(x.debt, &extract),
                bad_supplier: evidence(x.bad_supplier, &extract),
            })
        })
    }
}

/// Host bindings shared by the standalone and server command buses.
pub struct RegistryHost {
    /// Trusted provider settings.
    pub config: RegistryConfig,
    /// Host-approved provider transport.
    pub gateway: std::sync::Arc<dyn EgressPort>,
    /// Deployment dossier attestation key.
    pub signer: ed25519_dalek::SigningKey,
}
