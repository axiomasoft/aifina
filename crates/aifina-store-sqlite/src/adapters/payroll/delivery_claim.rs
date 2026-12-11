//! Typed gateway admission and fenced, committed statutory reply delivery.
use super::adjustment::{Result, bind, conflict, invalid};
use aifina_core::{OrgId, PrefixedUlid, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_pack_ru_connector::sedo::{
    approval::SignedReply,
    delivery::{Claim, DeliveryStore},
};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use futures_util::FutureExt;
use serde_json::Value;
use std::sync::Arc;

/// Only the authenticated gateway path or bound hardware signing ceremony enters this scope.
pub enum Admission {
    /// Digest of the authenticated gateway envelope.
    Gateway(String),
    /// Opaque proof checked again during the business transaction.
    Signed(Arc<SignedReply>),
}
tokio::task_local! { static CURRENT: (TenantCtx, Admission); }
impl Admission {
    /// Bind the authenticated transport result to this command execution.
    pub async fn run<T>(self, ctx: TenantCtx, work: impl Future<Output = T>) -> T {
        CURRENT.scope((ctx, self), work).await
    }
    /// Reject unverified input through generic CommandBus entry points.
    pub fn check(
        ctx: &TenantCtx,
        payload: &Value,
        reply: bool,
    ) -> Result<Option<Arc<SignedReply>>> {
        CURRENT
            .try_with(|(bound, auth)| {
                if bound.org_id != ctx.org_id
                    || bound.tenant_id != ctx.tenant_id
                    || bound.actor_id != ctx.actor_id
                    || bound.session_id != ctx.session_id
                {
                    return Err(forbidden());
                }
                match auth {
                    Self::Gateway(hash)
                        if !reply && jcs_sha256_hex(payload).map_err(invalid)? == *hash =>
                    {
                        Ok(None)
                    }
                    Self::Signed(s) if reply => Ok(Some(s.clone())),
                    _ => Err(forbidden()),
                }
            })
            .map_err(|_| forbidden())?
    }
}

/// One atomic state transition shared with the PostgreSQL relay.
pub async fn claim_or_ack(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    org: &OrgId,
    key: &PrefixedUlid,
    receipt: Option<&[u8]>,
) -> Result<Claim> {
    if !ctx.read_sensitive || org != &ctx.org_id {
        return Err(forbidden());
    }
    verify_org(db, ctx).await?;
    db.lock(org.as_str(), key.as_str()).await?;
    let scope = ctx.visible_direction_ids.as_str();
    let rows = db
        .rows(
            "SELECT o.payload,o.status FROM sync_outbox o JOIN pay_sedo_message_log l
        ON o.org_id=l.org_id AND o.id=l.effect_key AND o.aggregate_id=l.case_id
        WHERE o.org_id=$1 AND o.id=$2 AND o.item_type='payroll.statutory.reply'
          AND ($3='*' OR replace(','||$3||',', ','||l.direction_id||',', '')<>','||$3||',')",
            bind![org.as_str(), key.as_str(), scope],
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Err(conflict("unknown signed reply in direction scope"));
    };
    let status = &row["status"];
    let result = match (status.as_str(), receipt) {
        ("DELIVERED", _) => return Ok(Claim::Complete),
        ("CLAIMED", None) => return Ok(Claim::Lookup),
        ("QUEUED", None) => Claim::Send(row["payload"].clone()),
        ("CLAIMED", Some(raw)) => {
            aifina_core::scan_json_strict(raw).map_err(invalid)?;
            let receipt: Value = serde_json::from_slice(raw).map_err(invalid)?;
            if receipt["effectKey"] != key.as_str() {
                return Err(conflict("unmatched delivery receipt"));
            }
            db.execute("INSERT INTO sync_inbox(org_id,id,idempotency_key,item_type,payload,created_at,received_at,status)
                VALUES($1,$2,$2,'payroll.statutory.receipt',$3,$4,$4,'APPLIED')",
                bind![org.as_str(),key.as_str(),canonicalize_jcs_string(&receipt).map_err(invalid)?,jiff::Timestamp::now().as_millisecond()]).await?;
            Claim::Complete
        }
        _ => return Err(conflict("invalid reply delivery state")),
    };
    let next = if receipt.is_some() {
        "DELIVERED"
    } else {
        "CLAIMED"
    };
    let n=db.execute("UPDATE sync_outbox SET status=$3 WHERE org_id=$1 AND id=$2 AND status=$4 AND item_type='payroll.statutory.reply'",
        bind![org.as_str(),key.as_str(),next,status.as_str()]).await?;
    if n != 1 {
        return Err(conflict("concurrent delivery transition"));
    }
    Ok(result)
}

/// Relay for the admitted local organization's writer.
pub struct LocalClaims<'a>(
    pub crate::adapters::ru_tks::SqliteDeliveryStore<'a>,
    pub &'a TenantCtx,
);
impl LocalClaims<'_> {
    async fn apply(
        &self,
        org: &OrgId,
        key: &PrefixedUlid,
        receipt: Option<&[u8]>,
    ) -> Result<Claim> {
        self.0
            .with_writer(|conn| {
                claim_or_ack(
                    &mut crate::adapters::tax::transaction::Transaction(conn),
                    self.1,
                    org,
                    key,
                    receipt,
                )
                .now_or_never()
                .ok_or_else(|| invalid("local claim yielded"))?
            })
            .await
    }
}
impl DeliveryStore for LocalClaims<'_> {
    async fn claim(&self, org: &OrgId, key: &PrefixedUlid) -> Result<Claim> {
        self.apply(org, key, None).await
    }
    async fn acknowledge(&self, org: &OrgId, key: &PrefixedUlid, receipt: &[u8]) -> Result<()> {
        self.apply(org, key, Some(receipt)).await.map(|_| ())
    }
}

use aifina_pack_ru_connector::tks::approval::forbidden;
use aifina_ports::{
    BoxFuture, DetachedCadesBesSignature, EgressPort, GostCertificateSummary, GostSignerPort,
    HumanActorProof, OneTimeSignChallenge, SigningSurface,
};
/// Managed mTLS gateway custody records are addressed by organization, purpose and immutable key.
pub async fn evidence(g: &dyn EgressPort, ctx: &TenantCtx, key: &str) -> Result<Value> {
    let r = g
        .lookup_delivery_receipt(&ctx.org_id, key)
        .await?
        .filter(|r| r.status_code == 200)
        .ok_or_else(|| conflict("gateway record unavailable"))?;
    let v: Value = serde_json::from_slice(&r.body_bytes).map_err(invalid)?;
    if aifina_core::canonicalize_jcs_bytes(&v).map_err(invalid)? != r.body_bytes
        || v["orgId"] != ctx.org_id.as_str()
        || v["tenantId"] != ctx.tenant_id.as_str()
        || v["key"] != key
    {
        return Err(forbidden());
    }
    Ok(v["data"].clone())
}

/// The qualified signing surface publishes a verified detached signature under its one-time
/// challenge. Fetch it only after the connector has admitted this precise operation and mandate.
pub struct Signer<'a> {
    /// Authenticated gateway to the hardware signing surface.
    pub gateway: &'a dyn EgressPort,
    /// Identity that completed the challenge.
    pub ctx: &'a TenantCtx,
    /// Assigned qualified certificate.
    pub cert: GostCertificateSummary,
    /// Approved action fingerprint.
    pub operation: &'a str,
}
impl GostSignerPort for Signer<'_> {
    fn list_available_certificates(&self) -> BoxFuture<'_, Result<Vec<GostCertificateSummary>>> {
        Box::pin(async { Ok(vec![self.cert.clone()]) })
    }
    fn sign_detached_cades_bes<'a>(
        &'a self,
        thumb: &'a str,
        bytes: &'a [u8],
        _: SigningSurface,
        challenge: &'a OneTimeSignChallenge,
        _: &'a HumanActorProof,
    ) -> BoxFuture<'a, Result<DetachedCadesBesSignature>> {
        Box::pin(async move {
            use sha2::{Digest, Sha256};
            let key = format!(
                "statutory.signature/{}/{}",
                self.operation, challenge.challenge_id
            );
            let v = evidence(self.gateway, self.ctx, &key).await?;
            if v["verified"] != true
                || v["containerSha256"] != hex::encode(Sha256::digest(bytes))
                || v["certificate"] != thumb
            {
                return Err(forbidden());
            }
            serde_json::from_value(v["signature"].clone()).map_err(invalid)
        })
    }
}
