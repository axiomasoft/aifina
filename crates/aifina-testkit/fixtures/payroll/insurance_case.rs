//! Shared authenticated command sequence, operator and durable oracles for the two hosts.
use aifina_core::{
    ActorKind, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, DetachedCadesBesSignature, EgressPort, EgressRequest, EgressResponse,
    GostCertificateSummary, GostSignerPort, HumanActorProof, OneTimeSignChallenge, SigningSurface,
};
use aifina_store_sqlite::{
    adapters::payroll::{
        benefit_case::{EVENT, REPLY},
        delivery_claim::Admission,
    },
    engines::{
        sedo::{
            approval::{self, Authority},
            delivery::{Claim, DeliveryStore, deliver},
        },
        tks::delivery::OperatorEndpoint,
    },
};
use aifina_testkit::{
    document_scenario::Call, month_close_fixtures::rub_json, payroll_egress::ReceiptJournal,
};
use serde_json::json;
use std::sync::Arc;
pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) type Outcome = Result<bool, (u16, String)>;
pub(super) const DIR: &str = "dir_01J00000000000000000000011";
pub(super) const EMP: &str = "emp_01J00000000000000000000012";
pub(super) const ORDER: &str = "doc_01J00000000000000000000013";
const DENIED: &str = "aifina.auth.ai_execution_forbidden";
const CONFLICT: &str = "aifina.payroll.sedo_conflict";
pub(super) fn event(kind: &str, code: &str, id: &str) -> Call {
    Call::new(
        EVENT,
        id,
        json!({"event":kind,"messageType":code,"snilsHmacSha256Hex":"b".repeat(64),"messageId":id,"externalCaseId":"insured-1","receivedOn":"2026-06-12",
        "custodyRef":"vault://certificate","absentFrom":"2026-12-05","absentThrough":"2026-12-11"}),
    )
}
pub(super) fn certified() -> Call {
    let mut c = event("certificate.close", "10910", "certified");
    c.body["benefit"] = json!({"cause":"01","years":[rub_json(222500001),rub_json(275900000)],"tenureMonths":96,"priorDays":0});
    c
}
pub(super) async fn inbound(
    ctx: &TenantCtx,
    call: Call,
    send: &impl AsyncFn(Call) -> Outcome,
) -> Outcome {
    Admission::Gateway(jcs_sha256_hex(&call.body).unwrap())
        .run(ctx.clone(), send(call))
        .await
}
pub(super) fn denied() -> Outcome {
    Err((403, DENIED.into()))
}
pub(super) async fn open(ctx: &TenantCtx, send: &impl AsyncFn(Call) -> Outcome) {
    let c = event("certificate.open", "10910", "opened");
    assert_eq!(send(c.clone()).await, denied());
    let mut wrong = ctx.clone();
    wrong.org_id = aifina_core::OrgId::generate();
    assert_eq!(inbound(&wrong, c.clone(), send).await, denied());
    assert_eq!(inbound(ctx, c, send).await, Ok(false));
}
pub(super) async fn request(ctx: &TenantCtx, send: &impl AsyncFn(Call) -> Outcome) {
    let mut c = certified();
    assert_eq!(inbound(ctx, c.clone(), send).await, Ok(false));
    c.idempotency.push_str("-duplicate");
    assert_eq!(inbound(ctx, c.clone(), send).await, Ok(false));
    c.body["benefit"]["priorDays"] = json!(1);
    c.idempotency.push_str("-changed");
    assert_eq!(inbound(ctx, c, send).await, Err((409, CONFLICT.into())));
    for (kind, code) in [
        ("request", "10010"),
        ("prefill", "32210"),
        ("earnings.request", "32010"),
        ("earnings.response", "32110"),
    ] {
        assert_eq!(inbound(ctx, event(kind, code, code), send).await, Ok(false));
    }
    let vacation = Call::new(
        "payroll.average_earnings.post",
        "leave",
        json!({"sourceId":ORDER}),
    );
    assert_eq!(send(vacation).await, Ok(false));
}

struct Hardware;
impl GostSignerPort for Hardware {
    fn list_available_certificates(
        &self,
    ) -> BoxFuture<'_, Result<Vec<GostCertificateSummary>, ProblemDetails>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn sign_detached_cades_bes<'a>(
        &'a self,
        thumb: &'a str,
        _: &'a [u8],
        _: SigningSurface,
        _: &'a OneTimeSignChallenge,
        proof: &'a HumanActorProof,
    ) -> BoxFuture<'a, Result<DetachedCadesBesSignature, ProblemDetails>> {
        Box::pin(async move {
            Ok(DetachedCadesBesSignature {
                cert_thumbprint_stribog: thumb.into(),
                cms_bytes: include_bytes!(
                    "../../../aifina-client-bridge/tests/fixtures/tax_return_signature.der"
                )
                .to_vec(),
                signed_at_epoch_seconds: proof.issued_at_epoch_seconds,
            })
        })
    }
}
pub(super) async fn reply(
    ctx: &TenantCtx,
    case: &PrefixedUlid,
    correction: bool,
    send: &impl AsyncFn(Call) -> Outcome,
) -> Check<PrefixedUlid> {
    let key = PrefixedUlid::generate("eff")?;
    let payload =
        json!({"caseId":case,"messageId":key,"custodyRef":"vault://signed","mandate":"m"});
    let call = Call::new(REPLY, key.as_str(), payload);
    assert_eq!(send(call.clone()).await, denied());
    let bytes = canonicalize_jcs_bytes(&json!({"caseId":case,"corrected":correction}))?;
    let op = approval::operation(ctx, case, &key, "m", &bytes)?;
    let now = jiff::Timestamp::now().as_second();
    let proof = serde_json::from_value(
        json!({"actorUserId":ctx.actor_id,"sessionId":ctx.session_id,"proofToken":"factor","issuedAtEpochSeconds":now-1,"maxAgeSeconds":300}),
    )?;
    let evidence = serde_json::from_value(
        json!({"actorUserId":ctx.actor_id,"sessionId":ctx.session_id,"factorKind":"gost_ukep","verified":true,"issuedAtEpochSeconds":now-1,"boundOperation":op}),
    )?;
    let cert = serde_json::from_value(
        json!({"thumbprintStribog":"thumb","subjectCn":"Representative","inn":"7702","validFromEpochSeconds":now-5,"validToEpochSeconds":now+300,"surface":"desktop_pkcs11_ffi"}),
    )?;
    let challenge = serde_json::from_value(
        json!({"challengeId":PrefixedUlid::generate("chl")?,"jwsCompact":"challenge","issuedAtEpochSeconds":now,"ttlSeconds":60}),
    )?;
    for fault in ["missing", "ai", "delegated", "expired", "mismatch", "valid"] {
        let mut actor = ctx.clone();
        if fault == "ai" {
            actor.actor_kind = ActorKind::Ai;
        }
        let until = if fault == "expired" {
            "2025-01-02"
        } else {
            "2029-12-31"
        };
        let mandate = serde_json::from_value(
            json!({"mchdGuid":"m","principalInn":"7701","representativeInn":"7702","representativeSnils":"s","validFrom":"2025-01-01","validTo":until,"authorityCodes":["sign"]}),
        )?;
        let authority = Authority {
            principal: "7701",
            authority_code: "sign",
            certificate: &cert,
            mandate: &mandate,
        };
        let signed = approval::sign(
            &actor,
            case,
            &key,
            if fault == "mismatch" {
                b"other"
            } else {
                &bytes
            },
            authority,
            (fault != "missing").then_some((&proof, &evidence)),
            fault == "delegated",
            (&Hardware, &challenge),
            now,
        )
        .await;
        if fault == "valid" {
            assert_eq!(
                Admission::Signed(Arc::new(signed?))
                    .run(ctx.clone(), send(call))
                    .await,
                Ok(false)
            );
            break;
        }
        let e = signed.err().ok_or("unsigned reply")?;
        assert_eq!((e.status, e.code.as_str()), (403, DENIED));
    }
    Ok(key)
}
pub(super) async fn replay(ctx: &TenantCtx, send: &impl AsyncFn(Call) -> Outcome, code: &str) {
    assert_eq!(inbound(ctx, certified(), send).await, Ok(true));
    let mut mismatch = certified();
    mismatch.body["benefit"]["priorDays"] = json!(1);
    assert_eq!(
        inbound(ctx, mismatch, send).await,
        Err((
            aifina_testkit::document_scenario::idempotency_mismatch_status(code),
            code.into()
        ))
    );
}
pub(super) const REJECTED: &str = "SELECT count(*) FROM pay_sedo_eln_case WHERE status='Requested' AND revision=8 AND deadline='2026-06-17' AND certified AND NOT awaiting_earnings";
pub(super) async fn verdict(ctx: &TenantCtx, accept: bool, send: &impl AsyncFn(Call) -> Outcome) {
    let mut c = event("receipt", "10510", if accept { "accepted" } else { "flk" });
    c.body["accepted"] = json!(accept);
    assert_eq!(inbound(ctx, c, send).await, Ok(false));
    if accept {
        assert_eq!(
            inbound(ctx, event("certificate.cancel", "10910", "late"), send).await,
            Err((409, CONFLICT.into()))
        );
        for (kind, id) in [
            ("certificate.open", "second"),
            ("certificate.cancel", "annul"),
        ] {
            let mut c = event(kind, "10910", id);
            c.body["externalCaseId"] = json!("insured-2");
            assert_eq!(inbound(ctx, c, send).await, Ok(false));
        }
    }
}

struct Fault<'a>(u16, Option<&'a ReceiptJournal>);
impl EgressPort for Fault<'_> {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        self.1
            .expect("lookup may never send")
            .send_signed_or_pinned_request(r)
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        _: &'a aifina_core::OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            let other = PrefixedUlid::generate("eff").unwrap();
            let id = if self.0 == 200 { other.as_str() } else { key };
            Ok((self.0 != 0).then(|| EgressResponse {
                status_code: self.0,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&json!({"effectKey":id})).unwrap(),
            }))
        })
    }
}
fn endpoint() -> OperatorEndpoint {
    OperatorEndpoint {
        uri: "https://operator.test/inbox".into(),
        pin: "7".repeat(64),
    }
}
pub(super) async fn restricted(
    ctx: &TenantCtx,
    key: &PrefixedUlid,
    store: &impl DeliveryStore,
) -> Check {
    let err = store
        .claim(&ctx.org_id, key)
        .await
        .err()
        .ok_or("claim outside scope")?;
    let expected = if ctx.read_sensitive {
        (409, "aifina.payroll.conflict")
    } else {
        (403, DENIED)
    };
    assert_eq!((err.status, err.code.as_str()), expected);
    Ok(())
}
pub(super) async fn race(
    store: &impl DeliveryStore,
    ctx: &TenantCtx,
    key: &PrefixedUlid,
    operator: &ReceiptJournal,
) -> Check {
    let org = &ctx.org_id;
    let wrong = store
        .claim(&aifina_core::OrgId::generate(), key)
        .await
        .err()
        .ok_or("wrong organization")?;
    assert_eq!((wrong.status, wrong.code.as_str()), (403, DENIED));
    let barrier = tokio::sync::Barrier::new(2);
    let worker = async || {
        barrier.wait().await;
        let e = deliver(store, org, key, &endpoint(), &Fault(0, Some(operator)))
            .await
            .unwrap_err();
        (e.status, e.code)
    };
    let (a, b) = tokio::join!(worker(), worker());
    let mut failures = [a, b];
    failures.sort();
    assert_eq!(
        failures,
        [
            (409, CONFLICT.into()),
            (503, "aifina.infra.upstream_unavailable".into())
        ]
    );
    assert!(matches!(store.claim(org, key).await?, Claim::Lookup));
    for status in [0, 200, 503] {
        let e = deliver(store, org, key, &endpoint(), &Fault(status, None))
            .await
            .unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (409, CONFLICT));
    }
    Ok(())
}
pub(super) async fn reconcile(
    store: &impl DeliveryStore,
    ctx: &TenantCtx,
    key: &PrefixedUlid,
    operator: &ReceiptJournal,
) -> Check {
    let org = &ctx.org_id;
    deliver(store, org, key, &endpoint(), operator).await?;
    let ack = operator
        .lookup_delivery_receipt(org, key.as_str())
        .await?
        .ok_or("no operator evidence")?;
    store.acknowledge(org, key, &ack.body_bytes).await?;
    assert!(matches!(store.claim(org, key).await?, Claim::Complete));
    Ok(())
}
