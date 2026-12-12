//! Controlled Proxyma transport. The local deployment supplies the HTTPS route and TLS pin.
use crate::engines::bank::{BankProfile, QrRegistration};
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_core::{
    BusinessDate, DateRange, Money, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
    scan_json_strict,
};
use aifina_ports::{
    AcquiringSlipRegistry, BankConnectionId, BankConnectorPort, BankDraftUploadReceipt, BoxFuture,
    EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, HumanActorProof,
    RawBankStatementBatch, SbpDynamicQrTicket, ValidatedPaymentOrder58n,
};
use aifina_treasury::sync_worker::*;
use serde::{Serialize, de::DeserializeOwned};
use std::sync::Arc;

/// Trusted interactive evidence scoped to one admitted draft and its post-commit upload.
#[derive(Clone)]
pub struct Approval {
    /// Verified interactive factor.
    pub proof: HumanActorProof,
    /// Trusted evidence retained by the issuer.
    pub evidence: TrustedMfaEvidence,
    /// Deployment-managed payee registry, outside user-controlled storage.
    pub registry_dir: std::path::PathBuf,
}
tokio::task_local! {
    /// Authenticated evidence retained in memory across the short commit and dispatch.
    pub static DRAFT_APPROVAL: Option<Approval>;
}
pub(crate) fn approval(
    ctx: &TenantCtx,
    order: &ValidatedPaymentOrder58n,
    now: i64,
) -> Result<Approval, ProblemDetails> {
    let pair = DRAFT_APPROVAL
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "interactive draft approval required",
            )
            .with_status(403)
        })?;
    verify_order(ctx, &pair.proof, Some(&pair.evidence), order, now)?;
    Ok(pair)
}
fn verify_order(
    ctx: &TenantCtx,
    proof: &HumanActorProof,
    evidence: Option<&TrustedMfaEvidence>,
    order: &ValidatedPaymentOrder58n,
    now: i64,
) -> Result<(), ProblemDetails> {
    if ctx.actor_kind != aifina_core::ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "interactive bank draft required",
        )
        .with_status(403));
    }
    let binding = OperationProofBinding {
        payment_scope: order
            .order_id
            .as_str()
            .parse()
            .ok()
            .map(|id| (ctx.org_id.clone(), id)),
        ability_key: "bank.draft.push_unsigned".into(),
        amount_minor: Some(order.amount.minor),
        account: Some(order.payee_account20.clone()),
    };
    HumanActorProofVerifier::verify(
        Some(proof),
        evidence,
        &ctx.actor_id,
        &ctx.session_id,
        Some(&binding),
        now,
    )
}

/// Drain a committed command through refresh and provider quota admission.
pub async fn deliver(
    store: &dyn BankWorkStore,
    transport: &dyn BankTransport,
    ctx: &TenantCtx,
    key: &str,
) -> Result<(), ProblemDetails> {
    for _ in 0..6 {
        let now = jiff::Timestamp::now().as_millisecond();
        match process(store, transport, ctx, key, now).await? {
            Progress::Applied => continue,
            Progress::WaitUntil(t) => {
                tokio::time::sleep(std::time::Duration::from_millis(
                    t.saturating_sub(now).unsigned_abs().min(1000),
                ))
                .await
            }
            _ => break,
        }
    }
    Ok(())
}

/// Configured controlled egress, shared by the six registered bank profiles.
pub struct Proxyma {
    /// Deployment's authenticated gateway.
    pub egress: Arc<dyn EgressPort>,
    /// Fixed Proxyma bank connector endpoint.
    pub endpoint: String,
    /// Deployment-pinned destination.
    pub pin: String,
}
fn upstream() -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.upstream", "unconfirmed bank response").with_status(502)
}
fn https_url(raw: &str) -> Result<url::Url, ProblemDetails> {
    let url = url::Url::parse(raw).map_err(|_| upstream())?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(upstream());
    }
    Ok(url)
}
fn decode<T: DeserializeOwned>(response: &EgressResponse) -> Result<T, ProblemDetails> {
    if !(200..300).contains(&response.status_code) {
        return Err(upstream());
    }
    scan_json_strict(&response.body_bytes).map_err(|_| upstream())?;
    serde_json::from_slice(&response.body_bytes).map_err(|_| upstream())
}
fn decode_statement_batch(
    response: &EgressResponse,
) -> Result<RawBankStatementBatch, ProblemDetails> {
    let batch: RawBankStatementBatch = decode(response)?;
    for entry in &batch.entries {
        if entry.external_entry_id.trim().is_empty() || entry.amount.minor < 0 {
            return Err(upstream());
        }
        crate::engines::bank::tochka::validate_settlement_reference(entry)
            .map_err(|_| upstream())?;
    }
    Ok(batch)
}
/// Authority, connection and single-operation reservation supplied by the fenced host.
pub struct Connector<'a> {
    /// Configured authenticated gateway.
    pub proxy: &'a Proxyma,
    /// Authenticated caller.
    pub ctx: &'a TenantCtx,
    /// Committed store reservation.
    pub work: &'a Reservation,
    /// Verified MFA record available only to interactive draft uploads.
    pub evidence: Option<&'a TrustedMfaEvidence>,
    /// Injected current epoch milliseconds.
    pub now: i64,
}
impl Connector<'_> {
    fn profile(&self) -> Result<BankProfile, ProblemDetails> {
        crate::engines::bank::router()
            .select(&self.work.provider)
            .copied()
            .ok_or_else(upstream)
    }
    fn bind(&self, org: &OrgId, conn: &BankConnectionId) -> Result<(), ProblemDetails> {
        if org != &self.ctx.org_id || conn.0.as_str() != self.work.connection.as_str() {
            return Err(upstream());
        }
        Ok(())
    }
    async fn call(
        &self,
        operation: &str,
        data: &impl Serialize,
    ) -> Result<EgressResponse, ProblemDetails> {
        self.profile()?;
        let body=canonicalize_jcs_bytes(&serde_json::json!({"operation":operation,"provider":self.work.provider,"connectionId":self.work.connection,"secretRef":self.work.credential,"data":data})).map_err(|_|upstream())?;
        let key = if operation == "oauth.refresh" {
            format!(
                "{}-refresh-{}",
                self.work.connection, self.work.lease.expected_generation
            )
        } else {
            self.work.job.to_string()
        };
        self.proxy
            .egress
            .send_signed_or_pinned_request(&EgressRequest {
                org_id: self.ctx.org_id.clone(),
                connector_key: self.work.provider.clone(),
                method: EgressHttpMethod::Post,
                target_uri: self.proxy.endpoint.clone(),
                headers: [("Idempotency-Key".into(), key)].into(),
                body_bytes: Some(body),
                enforce_draft_only_payload_guard: operation == "draft.upload",
                tls_pin_sha256: Some(self.proxy.pin.clone()),
            })
            .await
            .map_err(|_| upstream())
    }
}
impl BankTransport for Proxyma {
    fn exchange<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        work: &'a Reservation,
        now: i64,
    ) -> BoxFuture<'a, Result<Reply, ProblemDetails>> {
        Box::pin(async move {
            let c = Connector {
                proxy: self,
                ctx,
                work,
                evidence: None,
                now,
            };
            let response=match &work.operation{
                Operation::Draft{order,..}=>{
                    let Approval {proof,evidence:ev,..}=approval(ctx,order,now/1000)?;
                    let connector=Connector{evidence:Some(&ev),..c};
                    return connector.push_payment_order_draft(&ctx.org_id,&BankConnectionId(work.connection.as_prefixed().clone()),&proof,order).await.map(Reply::Draft)
                }
                Operation::Refresh=>c.call("oauth.refresh",&serde_json::json!({"generation":work.lease.expected_generation,"fence":work.lease.fencing_token_seq})).await?,
                Operation::Qr(q)=>c.call("qr.register",q).await?,
                Operation::Poll(poll)=>c.call("statement.fetch",poll).await?,
                Operation::Statement(event)=>c.call("statement.fetch",&serde_json::json!({"eventId":event})).await?,
            };
            if response.status_code == 401 {
                return Ok(Reply::Unauthorized);
            }
            Ok(match &work.operation {
                Operation::Draft { .. } => return Err(upstream()),
                Operation::Refresh => Reply::Rotated(decode(&response)?),
                Operation::Qr(q) => Reply::Ticket(
                    decode::<QrRegistration>(&response)?
                        .into_ticket(q.amount, now / 1000)
                        .map_err(|_| upstream())?,
                ),
                Operation::Statement(_) | Operation::Poll(_) => {
                    Reply::Statement(Box::new(decode_statement_batch(&response)?))
                }
            })
        })
    }
}
impl BankConnectorPort for Connector<'_> {
    fn fetch_statement<'a>(
        &'a self,
        org: &'a OrgId,
        conn: &'a BankConnectionId,
        account: &'a str,
        period: DateRange,
    ) -> BoxFuture<'a, Result<RawBankStatementBatch, ProblemDetails>> {
        Box::pin(async move {
            self.bind(org, conn)?;
            decode_statement_batch(
                &self
                    .call(
                        "statement.fetch",
                        &serde_json::json!({"account20":account,"period":period}),
                    )
                    .await?,
            )
        })
    }
    fn fetch_acquiring_registry<'a>(
        &'a self,
        org: &'a OrgId,
        conn: &'a BankConnectionId,
        date: BusinessDate,
    ) -> BoxFuture<'a, Result<AcquiringSlipRegistry, ProblemDetails>> {
        Box::pin(async move {
            self.bind(org, conn)?;
            decode(&self.call("acquiring.registry", &date).await?)
        })
    }
    fn create_sbp_dynamic_qr<'a>(
        &'a self,
        org: &'a OrgId,
        conn: &'a BankConnectionId,
        amount: Money,
        purpose: &'a str,
        ttl: u64,
    ) -> BoxFuture<'a, Result<SbpDynamicQrTicket, ProblemDetails>> {
        Box::pin(async move {
            self.bind(org, conn)?;
            decode::<QrRegistration>(&self.call("qr.register",&serde_json::json!({"amount":amount,"paymentPurpose":purpose,"ttlSeconds":ttl})).await?)?.into_ticket(amount,self.now/1000).map_err(|_|upstream())
        })
    }
    fn push_payment_order_draft<'a>(
        &'a self,
        org: &'a OrgId,
        conn: &'a BankConnectionId,
        proof: &'a HumanActorProof,
        order: &'a ValidatedPaymentOrder58n,
    ) -> BoxFuture<'a, Result<BankDraftUploadReceipt, ProblemDetails>> {
        Box::pin(async move {
            self.bind(org, conn)?;
            verify_order(self.ctx, proof, self.evidence, order, self.now / 1000)?;
            let Operation::Draft {
                order: reserved,
                form_jcs,
            } = &self.work.operation
            else {
                return Err(upstream());
            };
            if **reserved != *order || self.work.job.as_str() != order.order_id.as_str() {
                return Err(upstream());
            }
            let status = self.profile()?.draft_status();
            let url = https_url(&self.proxy.endpoint)?;
            if url.query().is_some() {
                return Err(upstream());
            }
            let bytes =
                aifina_treasury::payments::draft_only_enforcer::DraftOnlyEgressEnforcer::prepare(
                    url.path(),
                    form_jcs.as_bytes(),
                    status,
                )
                .map_err(|_| upstream())?;
            let data: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| upstream())?;
            if serde_json::from_value::<ValidatedPaymentOrder58n>(data.clone())
                .map_err(|_| upstream())?
                != *order
            {
                return Err(upstream());
            }
            let receipt: BankDraftUploadReceipt = decode(&self.call("draft.upload", &data).await?)?;
            https_url(&receipt.bank_signoff_url)?;
            if receipt.bank_draft_id.trim().is_empty()
                || !matches!(receipt.bank_status.as_str(), "for-sign" | "CREATED")
            {
                return Err(upstream());
            }
            Ok(receipt)
        })
    }
}
