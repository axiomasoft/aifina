//! TaxSubmissionPort over the tenant's CQRS, [`SubmissionApprovalGuard`], and durable operator delivery.

use super::{
    ABILITY, SUBMIT,
    delivery::{self, DeliveryStore, Operators},
    forbidden,
};
use aifina_authz::TrustedMfaEvidence;
use erp_sdk_submission::SubmissionApprovalGuard;
use base64::{Engine, engine::general_purpose::STANDARD};
use aifina_core::{
    BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_bytes,
    jcs_sha256_hex,
};
use aifina_ports::*;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::invalid;

/// Bound exclusively to the authenticated session and selected sealed return.
pub struct TksOperator<'a, S> {
    /// Admitted principal.
    pub ctx: &'a TenantCtx,
    /// Sealed return (the prepare handle).
    pub snapshot: &'a TaxId,
    /// Four-digit receiving office.
    pub authority: &'a str,
    /// Previously signed MChD selected by the taxpayer.
    pub mchd: Option<&'a MchdAttachment>,
    /// Trusted server-side evidence, separate from the caller's proof.
    pub evidence: &'a TrustedMfaEvidence,
    /// Delegation state of the authenticated session.
    pub delegated_by_ai: bool,
    /// Clock provided by the composition root.
    pub clock: fn() -> i64,
    /// Production command and read ports.
    pub commands: &'a dyn CommandBus,
    /// Production semantic reader.
    pub reads: &'a dyn SemanticQuery,
    /// Fenced post-commit store.
    pub store: &'a S,
    /// Configured primary/standby destinations.
    pub operators: &'a Operators,
    /// Controlled egress gateway.
    pub egress: &'a dyn EgressPort,
    /// Immutable receipt custody.
    pub custody: &'a dyn FileCustodyPort,
}

impl<S> TksOperator<'_, S> {
    fn org(&self, id: &OrgId) -> Result<(), ProblemDetails> {
        if id != &self.ctx.org_id {
            return Err(forbidden());
        }
        Ok(())
    }

    async fn read(&self, key: &str, filters: Value) -> Result<Value, ProblemDetails> {
        Ok(self
            .reads
            .execute(
                self.ctx,
                QueryRequest {
                    view_key: key.into(),
                    filters,
                    cursor: None,
                    limit: 100,
                },
            )
            .await?
            .data)
    }

    async fn operator_read<T: DeserializeOwned>(
        &self,
        org: &OrgId,
        body: Value,
    ) -> Result<T, ProblemDetails> {
        self.org(org)?;
        let (code, endpoint) = if let Some(e) = &self.operators.astral {
            ("ASTRAL_PLATFORM", e)
        } else {
            ("KONTUR_EXTERN", &self.operators.kontur)
        };
        let mut headers = std::collections::BTreeMap::new();
        headers.insert(
            "Idempotency-Key".into(),
            jcs_sha256_hex(&body).map_err(invalid)?,
        );
        let request = EgressRequest {
            org_id: org.clone(),
            connector_key: code.into(),
            method: EgressHttpMethod::Post,
            target_uri: endpoint.uri.clone(),
            headers,
            body_bytes: Some(canonicalize_jcs_bytes(&body).map_err(invalid)?),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some(endpoint.pin.clone()),
        };
        let resp = self.egress.send_signed_or_pinned_request(&request).await?;
        if !(200..300).contains(&resp.status_code) {
            return Err(invalid("operator query failed"));
        }
        serde_json::from_slice(&resp.body_bytes).map_err(invalid)
    }
}

impl<S: DeliveryStore + Send + Sync> TaxSubmissionPort for TksOperator<'_, S> {
    fn prepare_transport_container<'a>(
        &'a self,
        org: &'a OrgId,
        agency: TaxAgency,
        knd: &'a str,
        xml: &'a [u8],
        mchd: Option<&'a MchdAttachment>,
    ) -> BoxFuture<'a, Result<PreparedTksSubmission, ProblemDetails>> {
        Box::pin(async move {
            self.org(org)?;
            let prepared = self
                .read("ru.tks.prepare", json!({"returnId": self.snapshot}))
                .await?;
            if agency != TaxAgency::Fns
                || mchd != self.mchd
                || prepared["formKnd"] != knd
                || prepared["xmlB64"] != STANDARD.encode(xml)
            {
                return Err(invalid("request differs from sealed return"));
            }
            Ok(PreparedTksSubmission {
                submission_id: self.snapshot.as_prefixed().clone(),
                transport_container_bytes: xml.to_vec(),
                digest_to_sign_bytes: aifina_crypto_gost::streebog_256(xml).to_vec(),
                digest_algorithm_oid: "1.2.643.7.1.1.2.2".into(),
            })
        })
    }

    fn submit_signed_container<'a>(
        &'a self,
        org: &'a OrgId,
        id: &'a PrefixedUlid,
        proof: &'a HumanActorProof,
        sig: &'a [u8],
    ) -> BoxFuture<'a, Result<TksPdoReceipt, ProblemDetails>> {
        Box::pin(async move {
            self.org(org)?;
            if id != self.snapshot.as_prefixed() {
                return Err(invalid("unknown prepared submission"));
            }
            let mchd = self.mchd.map(|m| {
                json!({
                    "mchdGuid": m.mchd_guid,
                    "formatVersion": m.format_version,
                    "xmlB64": STANDARD.encode(&m.xml_bytes),
                    "signatureB64": STANDARD.encode(&m.signature_bytes)
                })
            });
            let payload = json!({
                "returnId": id,
                "submissionId": id,
                "authorityCode": self.authority,
                "signatureB64": STANDARD.encode(sig),
                "mchd": mchd
            });
            let axioma_evidence = self.evidence.to_axioma();
            let approval = SubmissionApprovalGuard::verify(
                self.ctx,
                ABILITY,
                &payload,
                proof.clone(),
                &axioma_evidence,
                self.delegated_by_ai,
                (self.clock)() / 1000,
            )?;
            let cmd = CommandEnvelope {
                command_key: SUBMIT.into(),
                idempotency_key: jcs_sha256_hex(&payload).map_err(invalid)?,
                payload,
            };
            let receipt = approval.run(self.commands.dispatch(self.ctx, cmd)).await?;
            let result = receipt.data.get("data").unwrap_or(&receipt.data);
            let queued = TaxId::parse(
                result["aggregateId"]
                    .as_str()
                    .ok_or_else(|| invalid("missing queue receipt"))?,
            )
            .map_err(invalid)?;
            delivery::deliver(
                self.store,
                self.ctx,
                &queued,
                self.operators,
                self.egress,
                self.custody,
                (self.clock)(),
            )
            .await?;
            let pdo = self
                .read("ru.tks.pdo", json!({"submissionId": queued}))
                .await?;
            serde_json::from_value(pdo).map_err(invalid)
        })
    }

    fn poll_docflow_and_demands<'a>(
        &'a self,
        org: &'a OrgId,
        cursor: &'a str,
    ) -> BoxFuture<'a, Result<TksDocflowDelta, ProblemDetails>> {
        Box::pin(async move {
            self.operator_read(
                org,
                json!({"operation": "pollDocflowAndDemands", "cursorToken": cursor}),
            )
            .await
        })
    }

    fn request_ens_ion_reconciliation<'a>(
        &'a self,
        org: &'a OrgId,
        date: BusinessDate,
        xml: &'a [u8],
    ) -> BoxFuture<'a, Result<EnsIonResponseXml, ProblemDetails>> {
        Box::pin(async move {
            if xml.is_empty() {
                return Err(invalid("signed ION request required"));
            }
            let body = json!({
                "operation": "urn:docflow:fns534-ion",
                "asOfDate": date,
                "signedRequestB64": STANDARD.encode(xml)
            });
            let reply: EnsIonResponseXml = self.operator_read(org, body.clone()).await?;
            if reply.as_of_date != date
                || reply.balance_certificate_1160082_xml.is_empty()
                || reply.payment_allocation_1120502_xml.is_empty()
            {
                return Err(invalid("incomplete or unrelated ENS reply"));
            }
            let payload = serde_json::to_value(&reply).map_err(invalid)?;
            let cmd = CommandEnvelope {
                command_key: "ru.tks.record_ion".into(),
                idempotency_key: jcs_sha256_hex(&body).map_err(invalid)?,
                payload,
            };
            self.commands.dispatch(self.ctx, cmd).await?;
            Ok(reply)
        })
    }
}
