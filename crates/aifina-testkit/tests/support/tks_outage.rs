//! Exercise the post-signature relay, including a process loss between switch and send.
use super::*;
use aifina_core::canonicalize_jcs_bytes;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
#[path = "tks_evidence.rs"]
mod evidence;
use evidence::{operators, signed_by};

const STANDBY: &str = r#"{"acceptedAtEpochSeconds":1796000001,"docflowId":"secondary-731","operatorName":"KONTUR_EXTERN","submissionId":"tax_01J00000000000000000000731"}"#;
pub(crate) struct Provider {
    mode: &'static str,
    primary: AtomicUsize,
    accepted: AtomicUsize,
    lookups: AtomicUsize,
}
fn response(status_code: u16, body_bytes: Vec<u8>) -> EgressResponse {
    EgressResponse {
        status_code,
        body_bytes,
        headers: Default::default(),
    }
}
fn proof() -> Value {
    json!({"orgId":ORG,"deliveryKey":ID,"operatorName":"ASTRAL_PLATFORM","status":503,
        "outcome":"DEFINITIVELY_NOT_ACCEPTED","payloadSha256":hex::encode(Sha256::digest(signed()))})
}
impl EgressPort for Provider {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(r.org_id.as_str(), ORG);
            assert_eq!(r.headers["Idempotency-Key"], ID);
            assert_eq!(r.body_bytes.as_deref(), Some(signed().as_bytes()));
            if r.connector_key == "ASTRAL_PLATFORM" {
                assert_eq!(self.primary.fetch_add(1, SeqCst), 0);
                assert_eq!(r.target_uri, "https://original.test/submit");
                if self.mode == "bare" {
                    return Ok(response(503, vec![]));
                }
                return Ok(response(
                    503,
                    canonicalize_jcs_bytes(&signed_by(1, proof())?).map_err(evidence::invalid)?,
                ));
            }
            assert_eq!(r.connector_key, "KONTUR_EXTERN");
            assert_eq!(r.target_uri, "https://standby.test/submit");
            assert_eq!(r.tls_pin_sha256, Some("7".repeat(64)));
            assert_eq!(self.accepted.fetch_add(1, SeqCst), 0);
            Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "lost standby response",
            )
            .with_status(503))
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!((org.as_str(), key), (ORG, ID));
            self.lookups.fetch_add(1, SeqCst);
            Ok((self.accepted.load(SeqCst) == 1)
                .then(|| response(200, STANDBY.as_bytes().to_vec())))
        })
    }
}

struct Interrupt<'a, S>(&'a S);
impl<S: DeliveryStore + Sync> DeliveryStore for Interrupt<'_, S> {
    async fn transition(
        &self,
        ctx: &TenantCtx,
        id: &TaxId,
        change: Transition,
        now: i64,
    ) -> Result<Claim, ProblemDetails> {
        if matches!(change, Transition::Refused(_)) {
            let other = change.clone();
            let pair = tokio::try_join!(
                self.0.transition(ctx, id, change, now),
                self.0.transition(ctx, id, other, now)
            )?;
            assert!(matches!(
                pair,
                (Claim::Lookup, Claim::Send(_)) | (Claim::Send(_), Claim::Lookup)
            ));
            return Err(
                ProblemDetails::from_code("test.interrupted", "commit before send")
                    .with_status(503),
            );
        }
        self.0.transition(ctx, id, change, now).await
    }
}
impl Case {
    pub(crate) async fn outage(
        &self,
        store: &(impl DeliveryStore + Sync),
        mode: &'static str,
    ) -> TestResult<Provider> {
        let ops = operators();
        let provider = Provider {
            mode,
            primary: 0.into(),
            accepted: 0.into(),
            lookups: 0.into(),
        };
        let winner = self.race(store).await?;
        let req = self.request();
        for field in [
            "orgId",
            "deliveryKey",
            "operatorName",
            "payloadSha256",
            "outcome",
        ] {
            let mut bad = proof();
            bad[field] = json!("unrelated");
            let reply = response(503, canonicalize_jcs_bytes(&signed_by(1, bad)?)?);
            refusal(
                ops.standby(&self.ctx, &self.id, &req, &reply),
                403,
                "aifina.tks.untrusted_evidence",
            )?;
        }
        let result = timeout(WAIT, async {
            let args = Some((&ops, req));
            if mode == "switched" {
                reservation::dispatch(
                    &Interrupt(store),
                    &self.ctx,
                    &self.id,
                    &provider,
                    CLAIM_AT,
                    winner,
                    args,
                )
                .await
            } else {
                reservation::dispatch(
                    store, &self.ctx, &self.id, &provider, CLAIM_AT, winner, args,
                )
                .await
            }
        })
        .await?;
        let (status, code) = match mode {
            "bare" => (403, "aifina.tks.untrusted_evidence"),
            "switched" => (503, "test.interrupted"),
            _ => (503, "aifina.infra.upstream_unavailable"),
        };
        refusal(result, status, code)?;
        assert_eq!(provider.primary.load(SeqCst), 1);
        assert_eq!(
            provider.accepted.load(SeqCst),
            usize::from(mode == "standby")
        );
        Ok(provider)
    }

    pub(crate) async fn resume(
        &self,
        store: &impl DeliveryStore,
        vault: &dyn FileCustodyPort,
        provider: &Provider,
    ) -> TestResult {
        if provider.mode != "bare" {
            self.reject(
                store,
                ack()?,
                "PDO does not match the reserved operator and submission",
            )
            .await?;
        }
        let ops = operators();
        for config in [&self.standby, &ops] {
            let result = deliver(store, &self.ctx, &self.id, config, provider, vault, ACK_AT).await;
            if provider.mode == "standby" {
                result?;
                self.reject(store, ack()?, "unrelated late PDO").await?;
            } else {
                refusal(result, 409, "aifina.tks.ack_unresolved")?;
            }
        }
        assert_eq!(provider.primary.load(SeqCst), 1);
        assert_eq!(
            provider.accepted.load(SeqCst),
            usize::from(provider.mode == "standby")
        );
        assert_eq!(
            provider.lookups.load(SeqCst),
            if provider.mode == "standby" { 1 } else { 2 }
        );
        Ok(())
    }
}
pub(crate) const STATE: &str = "SELECT operator_name||'/'||state||'/'||(SELECT count(*) FROM sys_outbox WHERE org_id=$1 AND topic='ru.tks.pdo') FROM ru_tks_docflow WHERE org_id=$1 AND id=$2";
pub(crate) fn expected(mode: &str) -> &'static str {
    match mode {
        "standby" => "KONTUR_EXTERN/DELIVERED_OPERATOR/1",
        "switched" => "KONTUR_EXTERN/SENT/0",
        _ => "ASTRAL_PLATFORM/SENT/0",
    }
}
