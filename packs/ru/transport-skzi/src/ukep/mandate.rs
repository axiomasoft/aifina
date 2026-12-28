//! FNS CPRR MChD `003` mandate verification client implementing [`MandateVerifierPort`].

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    Money, OrgId, PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes, scan_json_strict,
};
use aifina_ports::{
    BoxFuture, CadesLevel, CmsSignature, CryptoProvider, CustodyBlobRef, EgressHttpMethod,
    EgressPort, EgressRequest, FileCustodyPort, MandateVerificationRequest,
    MandateVerificationVerdict, MandateVerifierPort, VerificationReport, XsdValidator,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::mchd_003_validator::{
    CprrStatus, CprrThreeFieldEvidence, Mchd003ValidationInput, Mchd003Verdict, MchdParentLink,
    validate_mchd_003,
};

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.skzi.invalid_mandate", detail.to_string()).with_status(422)
}

fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "FNS CPRR mandate registry service unavailable",
    )
    .with_status(503)
}

/// Pinned HTTPS endpoint configuration for the FNS CPRR MChD registry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CprrGatewayConfig {
    /// Pinned HTTPS CPRR registry URL.
    pub cprr_url: String,
    /// 64-character hex SHA-256 SPKI pin.
    pub cprr_tls_pin_sha256: String,
    /// Schema identifier registered in [`XsdValidator`] (`"EMCHD_1_003"`).
    pub schema_id: String,
}

impl CprrGatewayConfig {
    /// Validates HTTPS scheme, non-empty host, zero userinfo, and 64-hex SPKI pin.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let parsed = url::Url::parse(&self.cprr_url).map_err(invalid)?;
        if parsed.scheme() != "https"
            || parsed.host().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || hex::decode(&self.cprr_tls_pin_sha256).map_or(true, |b| b.len() != 32)
            || self.schema_id.trim().is_empty()
        {
            return Err(invalid("invalid CPRR gateway URL, schema_id, or TLS pin"));
        }
        Ok(())
    }
}

/// Parent link in a trusted sub-delegation chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MandateParentRef {
    /// Parent MChD GUID.
    pub guid: String,
    /// Whether parent permits sub-delegation.
    pub allows_subdelegation: bool,
    /// Authority codes granted by the parent.
    pub authority_codes: Vec<String>,
}

/// Trusted mandate references provisioned for a verified envelope digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustedMandateBinding {
    /// Internal mandate identifier.
    pub id: PrefixedUlid,
    /// External hyphenated MChD GUID.
    pub guid: String,
    /// Principal organization INN.
    pub principal_inn: String,
    /// Representative HR PII vault identifier.
    pub representative_vault_id: PrefixedUlid,
    /// Custody ref to original `EMCHD_1` XML.
    pub xml: CustodyBlobRef,
    /// Custody ref to grantor detached QES signature.
    pub grantor_signature: CustodyBlobRef,
    /// Required ESNSI authority code.
    pub authority_code: String,
    /// Required ESNSI authority display name.
    pub authority_name: String,
    /// Optional authorized document amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_amount: Option<Money>,
    /// Parent delegation chain (`<= 8` hops).
    #[serde(default)]
    pub parents: Vec<MandateParentRef>,
}

impl TrustedMandateBinding {
    /// Returns `true` iff this mandate binding matches the expected principal INN and vault ID.
    #[must_use]
    pub fn matches_signer(&self, principal_inn: &str, vault_id: &PrefixedUlid) -> bool {
        self.principal_inn == principal_inn && self.representative_vault_id == *vault_id
    }
}

/// Result of checking a [`TrustedMandateBinding`] against FNS CPRR and 7-step MChD `003`.
#[derive(Clone, Debug)]
pub enum MandateRegistryOutcome {
    /// Mandate passed all 7 steps and active CPRR check.
    Valid {
        /// Original binding.
        mandate: Box<TrustedMandateBinding>,
        /// Verified 3-field CPRR response.
        evidence: Box<CprrThreeFieldEvidence>,
        /// Structured 7-step MChD verdict.
        verdict: Box<Mchd003Verdict>,
    },
    /// Mandate is cryptographically invalid or revoked (triggers `US 2007` hold).
    Hold {
        /// Original binding.
        mandate: Box<TrustedMandateBinding>,
        /// CPRR evidence confirming invalidity or revocation.
        evidence: Box<CprrThreeFieldEvidence>,
        /// Refusal reason.
        reason: String,
    },
    /// Registry unreachable or transient `503`; must fail closed and retry later.
    Pending,
}

impl MandateRegistryOutcome {
    /// Canonical EDO hold/verified state code for this outcome.
    #[must_use]
    pub const fn state_label(&self) -> &'static str {
        match self {
            Self::Valid { .. } => "MCHD_VERIFIED",
            Self::Hold { .. } => "IN_HOLD_MCHD_2007",
            Self::Pending => "IN_PENDING_CPRR_RETRY",
        }
    }
}

/// FNS CPRR mandate verification adapter implementing [`MandateVerifierPort`].
pub struct CprrMandateClient {
    config: CprrGatewayConfig,
    egress: Arc<dyn EgressPort>,
    xsd: Arc<dyn XsdValidator>,
    crypto: Arc<dyn CryptoProvider>,
}

impl CprrMandateClient {
    /// Constructs a validated CPRR client backed by pinned [`EgressPort`], [`XsdValidator`], and [`CryptoProvider`].
    pub fn new(
        config: CprrGatewayConfig,
        egress: Arc<dyn EgressPort>,
        xsd: Arc<dyn XsdValidator>,
        crypto: Arc<dyn CryptoProvider>,
    ) -> Result<Self, ProblemDetails> {
        config.validate()?;
        Ok(Self {
            config,
            egress,
            xsd,
            crypto,
        })
    }

    /// Queries FNS CPRR for canonical JCS 3-field evidence bound to `request_id`.
    pub async fn fetch_cprr_evidence(
        &self,
        org_id: &OrgId,
        mchd_guid: &str,
        principal_inn: &str,
        representative_inn: &str,
        request_id: &PrefixedUlid,
    ) -> Result<CprrThreeFieldEvidence, ProblemDetails> {
        let query = json!({
            "requestId": request_id,
            "mchdGuid": mchd_guid,
            "principalInn": principal_inn,
            "representativeInn": representative_inn
        });
        let reply = self
            .egress
            .send_signed_or_pinned_request(&EgressRequest {
                org_id: org_id.clone(),
                connector_key: "fns_cprr".to_owned(),
                method: EgressHttpMethod::Post,
                target_uri: self.config.cprr_url.clone(),
                headers: BTreeMap::from([(
                    "Content-Type".to_owned(),
                    "application/json".to_owned(),
                )]),
                body_bytes: Some(canonicalize_jcs_bytes(&query).map_err(invalid)?),
                enforce_draft_only_payload_guard: false,
                tls_pin_sha256: Some(self.config.cprr_tls_pin_sha256.clone()),
            })
            .await
            .map_err(|_| unavailable())?;
        if reply.status_code != 200 {
            return Err(unavailable());
        }
        scan_json_strict(&reply.body_bytes).map_err(|_| unavailable())?;
        let parsed: Value = serde_json::from_slice(&reply.body_bytes).map_err(|_| unavailable())?;
        if canonicalize_jcs_bytes(&parsed).map_err(|_| unavailable())? != reply.body_bytes {
            return Err(unavailable());
        }
        let evidence: CprrThreeFieldEvidence =
            serde_json::from_value(parsed).map_err(|_| unavailable())?;
        if evidence.request_id != *request_id
            || evidence.mchd_guid != mchd_guid
            || evidence.principal_inn != principal_inn
            || evidence.representative_inn != representative_inn
        {
            return Err(unavailable());
        }
        Ok(evidence)
    }

    /// Evaluates a [`TrustedMandateBinding`] against custody blobs, CPRR, and 7-step MChD `003`.
    pub async fn check_binding(
        &self,
        org_id: &OrgId,
        binding: TrustedMandateBinding,
        custody: &dyn FileCustodyPort,
        report: &VerificationReport,
        now_ms: i64,
    ) -> Result<MandateRegistryOutcome, ProblemDetails> {
        if !report.valid || report.status_code != 0 {
            return Err(invalid("invalid document signature report"));
        }
        if !crate::tks::mchd_envelope::is_hyphenated_guid(&binding.guid)
            || binding.authority_code.trim().is_empty()
            || binding.authority_name.trim().is_empty()
        {
            return Err(invalid("invalid mandate identity or scope"));
        }
        let t_sig_ms = report
            .trusted_tsp_gen_time_ms
            .ok_or_else(|| invalid("missing trusted TSP signature timestamp"))?;
        let xml_bytes = custody
            .get_blob_stream(org_id, &binding.xml, None, None)
            .await?;
        let grantor_sig = CmsSignature {
            detached: true,
            level: CadesLevel::CadesXLongType1,
            der_bytes: custody
                .get_blob_stream(org_id, &binding.grantor_signature, None, None)
                .await?,
        };
        let req_id = PrefixedUlid::generate("req").map_err(invalid)?;
        let evidence = match self
            .fetch_cprr_evidence(
                org_id,
                &binding.guid,
                &binding.principal_inn,
                &report.signer_inn,
                &req_id,
            )
            .await
        {
            Ok(ev) => ev,
            Err(_) => return Ok(MandateRegistryOutcome::Pending),
        };
        let parents: Vec<MchdParentLink> = binding
            .parents
            .iter()
            .map(|p| MchdParentLink {
                guid: p.guid.clone(),
                allows_subdelegation: p.allows_subdelegation,
                authority_codes: p.authority_codes.clone(),
            })
            .collect();
        let input = Mchd003ValidationInput {
            xml_bytes: &xml_bytes,
            schema_id: &self.config.schema_id,
            grantor_signature: &grantor_sig,
            signer_inn: &report.signer_inn,
            signer_snils: report.signer_snils.as_deref().unwrap_or_default(),
            required_authority_code: &binding.authority_code,
            required_authority_name: &binding.authority_name,
            t_sig_ms,
            now_ms,
            request_id: Some(&req_id),
            document_amount: binding.document_amount,
            is_tax_declaration: false,
            cprr_evidence: Some(&evidence),
            parent_chain: &parents,
        };
        let mut claimed = false;
        match validate_mchd_003(&input, self.xsd.as_ref(), self.crypto.as_ref(), &mut |id| {
            if id == &req_id && !claimed {
                claimed = true;
                Ok(true)
            } else {
                Ok(false)
            }
        }) {
            Ok(verdict) => Ok(MandateRegistryOutcome::Valid {
                mandate: Box::new(binding),
                evidence: Box::new(evidence),
                verdict: Box::new(verdict),
            }),
            Err(err) if err.code == "aifina.edo.mchd_invalid_or_revoked" => {
                Ok(MandateRegistryOutcome::Hold {
                    mandate: Box::new(binding),
                    evidence: Box::new(evidence),
                    reason: err.detail,
                })
            }
            Err(err) if err.status == 503 => Ok(MandateRegistryOutcome::Pending),
            Err(err) => Err(err),
        }
    }
}

impl MandateVerifierPort for CprrMandateClient {
    fn verify_mandate<'a>(
        &'a self,
        request: &'a MandateVerificationRequest,
    ) -> BoxFuture<'a, Result<MandateVerificationVerdict, ProblemDetails>> {
        Box::pin(async move {
            let req_id = PrefixedUlid::generate("req").map_err(invalid)?;
            let evidence = self
                .fetch_cprr_evidence(
                    &request.org_id,
                    &request.mandate_id,
                    &request.principal_tax_id,
                    &request.signer_tax_id,
                    &req_id,
                )
                .await?;
            let evidence_sha256_hex = hex::encode(Sha256::digest(
                canonicalize_jcs_bytes(&evidence).map_err(invalid)?,
            ));
            let grantor_sig = CmsSignature {
                detached: true,
                level: CadesLevel::CadesXLongType1,
                der_bytes: request.mandate_signature_bytes.clone(),
            };
            let required_code = request
                .required_authority_codes
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            let now_ms = request.evaluated_at_epoch_seconds.saturating_mul(1000);
            let input = Mchd003ValidationInput {
                xml_bytes: &request.mandate_payload_bytes,
                schema_id: &self.config.schema_id,
                grantor_signature: &grantor_sig,
                signer_inn: &request.signer_tax_id,
                signer_snils: "",
                required_authority_code: required_code,
                required_authority_name: "",
                t_sig_ms: now_ms,
                now_ms,
                request_id: Some(&req_id),
                document_amount: None,
                is_tax_declaration: false,
                cprr_evidence: Some(&evidence),
                parent_chain: &[],
            };
            let mut claimed = false;
            let revoked = matches!(
                evidence.status,
                CprrStatus::Revoked | CprrStatus::RevocationPending
            );
            match validate_mchd_003(&input, self.xsd.as_ref(), self.crypto.as_ref(), &mut |id| {
                if id == &req_id && !claimed {
                    claimed = true;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }) {
                Ok(verdict) => {
                    let expires = verdict
                        .valid_to
                        .to_utc_midnight_ms()
                        .ok()
                        .map(|ms| ms / 1000 + 86_399);
                    Ok(MandateVerificationVerdict {
                        valid: true,
                        mandate_id: verdict.mchd_guid,
                        revoked: false,
                        expires_at_epoch_seconds: expires,
                        granted_authority_codes: verdict.authority_codes,
                        evidence_sha256_hex,
                        refusal_reason: None,
                    })
                }
                Err(err) if err.code == "aifina.edo.mchd_invalid_or_revoked" => {
                    Ok(MandateVerificationVerdict {
                        valid: false,
                        mandate_id: request.mandate_id.clone(),
                        revoked,
                        expires_at_epoch_seconds: None,
                        granted_authority_codes: Vec::new(),
                        evidence_sha256_hex,
                        refusal_reason: Some(err.detail),
                    })
                }
                Err(err) => Err(err),
            }
        })
    }
}
