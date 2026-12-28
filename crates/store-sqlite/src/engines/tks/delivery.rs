//! Claim the signed effect under the writer fence, then perform network I/O after commit.
#[cfg(test)]
#[path = "tests/delivery_reconciliation.rs"]
mod delivery_reconciliation;
mod reservation;
use super::{invalid, submission_orchestrator::TOPIC};
use aifina_authz::{PersonaId, ability_catalog::lookup_ability};
use aifina_core::{ActorKind, OrgId, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    CustodyHoldMode, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
    TksPdoReceipt,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::BTreeMap;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

/// TLS-pinned operator ingress, provisioned by the host.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorEndpoint {
    /// Allowlisted HTTPS URI of the operator's signed-container gateway.
    pub uri: String,
    /// Configured SHA-256 SPKI pin.
    pub pin: String,
}
/// Ordered endpoints; disable the primary before the first attempt for planned failover.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operators {
    /// Primary Astral gateway when healthy.
    pub astral: Option<OperatorEndpoint>,
    /// Kontur Extern standby gateway.
    pub kontur: OperatorEndpoint,
    /// Hex Ed25519 public keys by provider and CALENDAR, from trusted host configuration.
    #[serde(default, rename = "verificationKeys")]
    pub verification_keys: BTreeMap<String, String>,
}
impl Operators {
    pub(super) fn selected(&self) -> (&'static str, &OperatorEndpoint) {
        self.astral
            .as_ref()
            .map_or(("KONTUR_EXTERN", &self.kontur), |e| ("ASTRAL_PLATFORM", e))
    }
}
/// Evidence is created only after verifying the primary's signed refusal.
#[derive(Clone)]
pub struct Refusal {
    org: OrgId,
    id: TaxId,
    digest: String,
}
impl Operators {
    /// Check the operator-level reply, then prepare the exact same request for standby.
    pub fn standby(
        &self,
        ctx: &TenantCtx,
        id: &TaxId,
        request: &EgressRequest,
        reply: &EgressResponse,
    ) -> Result<Option<(Transition, EgressRequest)>, ProblemDetails> {
        if reply.status_code != 503 || request.connector_key != "ASTRAL_PLATFORM" {
            return Ok(None);
        }
        let bytes = request
            .body_bytes
            .as_deref()
            .ok_or_else(|| invalid("missing signed payload"))?;
        let digest = hex::encode(Sha256::digest(bytes));
        let expected = json!({"orgId":ctx.org_id,"deliveryKey":id,"operatorName":"ASTRAL_PLATFORM",
            "outcome":"DEFINITIVELY_NOT_ACCEPTED","payloadSha256":digest,"status":503});
        if !self.astral.as_ref().is_some_and(|e| {
            request.target_uri == e.uri && request.tls_pin_sha256.as_ref() == Some(&e.pin)
        }) || request.org_id != ctx.org_id
            || request.headers.get("Idempotency-Key").map(String::as_str) != Some(id.as_str())
            || self.authenticate("ASTRAL_PLATFORM", &reply.body_bytes)? != expected
        {
            return Err(super::demands::forbidden());
        }
        let retry =
            self.kontur
                .request(&ctx.org_id, id.as_str(), "KONTUR_EXTERN", bytes.to_vec())?;
        Ok(Some((
            Transition::Refused(Refusal {
                org: ctx.org_id.clone(),
                id: id.clone(),
                digest,
            }),
            retry,
        )))
    }
}
/// One short transaction on the admitted writer.
#[derive(Clone)]
pub enum Transition {
    /// Read immutable signed material before claiming the network call.
    Inspect,
    /// Reserve a single send. Acquiring an existing reservation permits status lookup only.
    Claim(&'static str),
    /// Switch the single reservation on definitive primary non-acceptance.
    Refused(Refusal),
    /// Persist the operator receipt and custody reference.
    Acknowledge(TksPdoReceipt, String),
}
/// Claim result returned only after transaction commit.
pub enum Claim {
    /// Single winning claim owns the network call.
    Send(String),
    /// A previous send has an unknown outcome.
    Lookup,
    /// Operator receipt is already durable.
    Complete,
}
/// Execute one transition under a current SQLite or PG writer fence.
pub trait DeliveryStore {
    /// Caller returns after committing the transition and releasing the connection.
    fn transition(
        &self,
        ctx: &TenantCtx,
        id: &TaxId,
        change: Transition,
        now: i64,
    ) -> impl Future<Output = Result<Claim, ProblemDetails>> + Send;
}
fn resolve_persona(ctx: &TenantCtx) -> Option<PersonaId> {
    if ctx.active_role_id == "standalone_owner" {
        Some(PersonaId::ChiefAccountant)
    } else {
        PersonaId::parse(&ctx.active_role_id)
    }
}

fn require_ability(ctx: &TenantCtx, ability: &str) -> Result<(), ProblemDetails> {
    let allowed = resolve_persona(ctx).is_some_and(|persona| {
        let mask = persona.spec().ability_mask;
        lookup_ability(ability).is_some_and(|spec| mask.contains_bit(spec.bit_index))
    });
    if !allowed {
        return Err(super::authority::denied());
    }
    Ok(())
}

fn require_send_admission(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.actor_kind != ActorKind::Human {
        return Err(super::approval::forbidden());
    }
    require_ability(ctx, super::approval::ABILITY)
}

fn require_reconcile_admission(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.actor_kind == ActorKind::Ai {
        return Err(super::authority::denied());
    }
    let allowed = resolve_persona(ctx).is_some_and(|persona| {
        let spec = persona.spec();
        !spec.read_only
            && lookup_ability("tax.register.read")
                .is_some_and(|ability| spec.ability_mask.contains_bit(ability.bit_index))
    });
    if !allowed {
        return Err(super::authority::denied());
    }
    Ok(())
}

/// Shared SQL state machine. A crash in SENT requires reconciling the original delivery key.
pub async fn transition(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &TaxId,
    change: Transition,
    now: i64,
) -> Result<Claim, ProblemDetails> {
    require_reconcile_admission(ctx)?;
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    db.lock(org, id.as_str()).await?;
    // A filing uses its submission ID. Prepared archive responses have no submission FK.
    let event = || vec![org.into(), id.as_str().into(), TOPIC.into()];
    let rows = db
        .rows(
            "SELECT d.state,d.operator_name,e.payload_jcs FROM ru_tks_docflow d
         JOIN sys_outbox e ON e.org_id=d.org_id AND e.event_id=d.id
         WHERE d.org_id=$1 AND d.id=$2 AND e.topic=$3
           AND (d.submission_id IS NULL OR d.submission_id=d.id)",
            event(),
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Err(invalid("unknown signed effect"));
    };
    let get = |k| {
        row.get(k)
            .map(String::as_str)
            .ok_or_else(|| invalid("invalid stored effect"))
    };
    match (get("state")?, change) {
        (
            "DELIVERED_OPERATOR"
            | "RECEIVED_FNS"
            | "ACCEPTED"
            | "REJECTED"
            | "CLARIFICATION_REQUESTED",
            change,
        ) => {
            if let Transition::Acknowledge(pdo, _) = change
                && (pdo.operator_name != get("operator_name")?
                    || pdo.submission_id != *id.as_prefixed())
            {
                return Err(invalid("unrelated late PDO"));
            }
            Ok(Claim::Complete)
        }
        ("SENT", Transition::Refused(proof)) => {
            require_send_admission(ctx)?;
            let raw = get("payload_jcs")?;
            if proof.org != ctx.org_id
                || proof.id != *id
                || proof.digest != hex::encode(Sha256::digest(raw.as_bytes()))
            {
                return Err(invalid("refusal does not match signed effect"));
            }
            let changed=db.execute("UPDATE ru_tks_docflow SET operator_name='KONTUR_EXTERN',updated_at_ms=$3
                WHERE org_id=$1 AND id=$2 AND state='SENT' AND operator_name='ASTRAL_PLATFORM'
                AND EXISTS (SELECT 1 FROM sys_outbox WHERE org_id=$1 AND event_id=$2 AND topic=$4 AND status='PENDING' AND payload_jcs=$5)",
                vec![org.into(),id.as_str().into(),now.into(),TOPIC.into(),raw.into()]).await?;
            match changed {
                1 => Ok(Claim::Send(raw.to_owned())),
                0 if get("operator_name")? == "KONTUR_EXTERN" => Ok(Claim::Lookup),
                _ => Err(invalid("could not reserve standby")),
            }
        }
        ("QUEUED", Transition::Inspect) => Ok(Claim::Send(get("payload_jcs")?.to_owned())),
        ("SENT", Transition::Inspect) => Ok(Claim::Lookup),
        ("SENT", Transition::Claim(_)) => Ok(Claim::Lookup),
        ("QUEUED", Transition::Claim(provider)) => {
            require_send_admission(ctx)?;
            if db.execute("UPDATE ru_tks_docflow SET state='SENT',operator_name=$3,updated_at_ms=$4 WHERE org_id=$1 AND id=$2 AND state='QUEUED'",vec![org.into(),id.as_str().into(),provider.into(),now.into()]).await?!=1{return Err(invalid("claim lost"));}
            Ok(Claim::Send(get("payload_jcs")?.to_owned()))
        }
        ("SENT", Transition::Acknowledge(pdo, custody)) => {
            if pdo.submission_id.as_str() != id.as_str()
                || pdo.operator_name != get("operator_name")?
                || pdo.docflow_id.trim().is_empty()
            {
                return Err(invalid(
                    "PDO does not match the reserved operator and submission",
                ));
            }
            let accepted = pdo
                .accepted_at_epoch_seconds
                .checked_mul(1000)
                .ok_or_else(|| invalid("invalid PDO timestamp"))?;
            let flows = db
                .execute(
                    "UPDATE ru_tks_docflow
                 SET state='DELIVERED_OPERATOR',operator_docflow_id=$3,updated_at_ms=$4
                 WHERE org_id=$1 AND id=$2 AND state='SENT' AND operator_name=$5",
                    vec![
                        org.into(),
                        id.as_str().into(),
                        pdo.docflow_id.as_str().into(),
                        accepted.into(),
                        pdo.operator_name.as_str().into(),
                    ],
                )
                .await?;
            if flows != 1 {
                return Err(invalid("expected one reserved docflow"));
            }
            let events = db
                .execute(
                    "UPDATE sys_outbox SET status='SENT'
                 WHERE org_id=$1 AND event_id=$2 AND topic=$3 AND status='PENDING'",
                    event(),
                )
                .await?;
            if events != 1 {
                return Err(invalid("expected one pending signed event"));
            }
            crate::engines::archive::submission::acknowledge(db, ctx, id, accepted).await?;
            let receipt = canonicalize_jcs_string(&json!({"pdo":pdo,"custodyRef":custody}))
                .map_err(invalid)?;
            let inserted = db.execute(
                "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
                 VALUES($1,$2,'ru.tks.pdo',$3,'SENT',$4,$4)",
                vec![TaxId::generate().to_string().into(),org.into(),receipt.into(),now.into()],
            ).await?;
            if inserted != 1 {
                return Err(invalid("expected one PDO event"));
            }
            Ok(Claim::Complete)
        }
        _ => Err(invalid("invalid TKS delivery transition")),
    }
}
// A slow claim or a signed primary refusal can outlive a single-use registry lookup.
struct AuthorizedRelay<'a> {
    ctx: &'a TenantCtx,
    id: &'a TaxId,
    primary: &'a str,
    gateway: &'a dyn EgressPort,
    custody: &'a dyn FileCustodyPort,
    registry: Option<crate::engines::ukep::RegistryCheck>,
}
impl EgressPort for AuthorizedRelay<'_> {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        request: &'a EgressRequest,
    ) -> aifina_ports::BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            require_send_admission(self.ctx)?;
            if request.org_id != self.ctx.org_id
                || request.headers.get("Idempotency-Key").map(String::as_str)
                    != Some(self.id.as_str())
            {
                return Err(invalid("claim differs from verified signed effect"));
            }
            let at = jiff::Timestamp::now().as_millisecond();
            if request.connector_key != self.primary
                || self.registry.as_ref().is_some_and(|r| !r.fresh_at(at))
            {
                let raw = std::str::from_utf8(
                    request
                        .body_bytes
                        .as_deref()
                        .ok_or_else(super::authority::denied)?,
                )
                .map_err(invalid)?;
                super::authority::verify_send(self.ctx, self.id, self.custody, raw, at).await?;
            }
            self.gateway.send_signed_or_pinned_request(request).await
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> aifina_ports::BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            require_reconcile_admission(self.ctx)?;
            if org != &self.ctx.org_id || key != self.id.as_str() {
                return Err(super::authority::denied());
            }
            self.gateway.lookup_delivery_receipt(org, key).await
        })
    }
}
/// Dispatch one authorized, committed event. Unknown ACKs stay reserved across providers.
pub async fn deliver(
    store: &impl DeliveryStore,
    ctx: &TenantCtx,
    id: &TaxId,
    ops: &Operators,
    egress: &dyn EgressPort,
    custody: &dyn FileCustodyPort,
    now: i64,
) -> Result<(), ProblemDetails> {
    require_reconcile_admission(ctx)?;
    let (provider, endpoint) = ops.selected();
    let (claim, request, registry) =
        match store.transition(ctx, id, Transition::Inspect, now).await? {
            Claim::Complete => return Ok(()),
            Claim::Lookup => (Claim::Lookup, None, None),
            Claim::Send(raw) => {
                require_send_admission(ctx)?;
                let check = super::authority::verify_send(ctx, id, custody, &raw, now).await?;
                let req = endpoint.request(&ctx.org_id, id.as_str(), provider, raw.into_bytes())?;
                let claim = store
                    .transition(ctx, id, Transition::Claim(provider), now)
                    .await?;
                (claim, Some((ops, req)), check)
            }
        };
    let Some(response) = reservation::dispatch(
        store,
        ctx,
        id,
        &AuthorizedRelay {
            ctx,
            id,
            primary: provider,
            gateway: egress,
            custody,
            registry,
        },
        now,
        claim,
        request,
    )
    .await?
    else {
        return Ok(());
    };
    if !(200..300).contains(&response.status_code) {
        return Err(invalid("operator acceptance unresolved"));
    }
    aifina_core::scan_json_strict(&response.body_bytes).map_err(invalid)?;
    let pdo: TksPdoReceipt = serde_json::from_slice(&response.body_bytes).map_err(invalid)?;
    if aifina_core::canonicalize_jcs_bytes(&pdo).map_err(invalid)? != response.body_bytes {
        return Err(invalid("noncanonical operator receipt"));
    }
    if pdo.submission_id != *id.as_prefixed() {
        return Err(invalid("operator returned an unrelated receipt"));
    }
    let blob = custody
        .put_immutable_blob(
            &ctx.org_id,
            &response.body_bytes,
            "application/json",
            id.as_str(),
        )
        .await?;
    let sha = hex::encode(Sha256::digest(&response.body_bytes));
    if blob.sha256_hex != sha
        || blob.blob_ref.0 != format!("vault://sha256/{sha}")
        || blob.size_bytes != response.body_bytes.len() as u64
        || custody
            .get_blob_stream(&ctx.org_id, &blob.blob_ref, None, None)
            .await?
            != response.body_bytes
    {
        return Err(invalid("operator receipt custody mismatch"));
    }
    let until = (now / 1000)
        .checked_add(6 * 366 * 86400)
        .ok_or_else(|| invalid("retention timestamp overflow"))?;
    let hold = custody
        .apply_retention_hold(
            &ctx.org_id,
            &blob.blob_ref,
            CustodyHoldMode::LegalHold,
            until,
        )
        .await?;
    if hold.blob_ref != blob.blob_ref
        || hold.mode != CustodyHoldMode::LegalHold
        || !hold.locked_http_423
        || hold.retain_until_epoch_seconds < until
    {
        return Err(invalid("operator receipt hold failed"));
    }
    store
        .transition(ctx, id, Transition::Acknowledge(pdo, blob.blob_ref.0), now)
        .await?;
    Ok(())
}
pub(crate) async fn send(
    egress: &dyn EgressPort,
    org: &OrgId,
    key: &str,
    provider: &str,
    endpoint: &OperatorEndpoint,
    body: Vec<u8>,
) -> Result<EgressResponse, ProblemDetails> {
    let request = endpoint.request(org, key, provider, body)?;
    egress.send_signed_or_pinned_request(&request).await
}

impl OperatorEndpoint {
    pub(crate) fn validate(&self) -> Result<(), ProblemDetails> {
        let syntax_violation = Cell::new(false);
        let valid_url = url::Url::options()
            .syntax_violation_callback(Some(&|_| syntax_violation.set(true)))
            .parse(&self.uri)
            .is_ok_and(|url| url.has_host() && url.fragment().is_none());
        if !self.uri.starts_with("https://")
            || !valid_url
            || syntax_violation.get()
            || self.pin.len() != 64
            || !self.pin.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("invalid pinned operator endpoint"));
        }
        Ok(())
    }

    pub(crate) fn request(
        &self,
        org: &OrgId,
        key: &str,
        provider: &str,
        body: Vec<u8>,
    ) -> Result<EgressRequest, ProblemDetails> {
        self.validate()?;
        Ok(EgressRequest {
            org_id: org.clone(),
            connector_key: provider.into(),
            method: EgressHttpMethod::Post,
            target_uri: self.uri.clone(),
            headers: BTreeMap::from([
                ("Idempotency-Key".into(), key.into()),
                ("Content-Type".into(), "application/json".into()),
            ]),
            body_bytes: Some(body),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some(self.pin.clone()),
        })
    }
}

// Polling advances docflow timestamps. The immutable PDO event retains the acceptance time.
pub(super) async fn pdo(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    let filter: serde_json::Value = serde_json::from_str(filters).map_err(invalid)?;
    let id: TaxId = serde_json::from_value(filter["submissionId"].to_owned()).map_err(invalid)?;
    let rows=db.rows("SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='ru.tks.pdo' AND replace(payload_jcs,$2,'')<>payload_jcs",vec![ctx.org_id.as_str().into(),format!(r#""submissionId":"{id}""#).into()]).await?;
    let [row] = rows.as_slice() else {
        return Err(invalid("PDO is not yet available"));
    };
    let event: serde_json::Value = serde_json::from_str(&row["payload_jcs"]).map_err(invalid)?;
    canonicalize_jcs_string(&event["pdo"]).map_err(invalid)
}
