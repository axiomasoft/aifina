//! End-to-end signed seller worker with synthetic producer, durable prefix and bus.
#![cfg(test)]
#![forbid(unsafe_code)]
use aifina_api::{
    ApiConfig, ApiState,
    workers::finbridge::{FinBridgeTransport, Subscription},
};
use aifina_bridges::finbridge::{
    ACK_OUTCOME_SCHEMA, AckOwner, EXPIRES_HEADER, NONCE_HEADER, REQUEST_SCHEMA, SellerRoute,
    SubscriptionSource, seller_profile,
};
use aifina_core::{
    ActorKind, CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EgressHttpMethod, EgressPort,
    EgressRequest, EgressResponse, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::adapters::finbridge::fixtures::{facts::signed_payload, service};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI64, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

const SIGNATURE: &str = "x-axioma-wire-signature";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    Direct,
    Lost,
    NotRecorded,
    Frozen,
    Moved,
    WrongSeller,
}

struct Producer {
    signer: SigningKey,
    source: SubscriptionSource,
    scenario: Scenario,
    nonces: Mutex<BTreeSet<String>>,
    posts: AtomicUsize,
    confirmed: AtomicI64,
}

impl Producer {
    fn receipt(&self, attempt: &str) -> Value {
        let mut receipt = json!(self.source.ack_receipt_envelope());
        receipt["ownerRef"] = json!("primary");
        receipt["generation"] = json!("1");
        receipt["attemptRef"] = json!(attempt);
        receipt["requestedSeq"] = json!("42");
        receipt["acceptedSeq"] = json!("42");
        receipt
    }

    fn lookup(&self, attempt: &str) -> Value {
        let mut wire = json!(self.source.envelope(ACK_OUTCOME_SCHEMA));
        let found = self.scenario != Scenario::NotRecorded;
        wire["attemptRef"] = json!(attempt);
        wire["found"] = json!(found);
        wire["currentThroughSeq"] = json!(if found { "42" } else { "41" });
        wire["admission"] = json!({
            "state": if self.scenario==Scenario::Frozen {"frozen"} else {"active"},
            "generation": if self.scenario==Scenario::Moved {"2"} else {"1"},
            "ownerRef":"primary","previousOwnerRef":null,"lastOperationRef":"assign"
        });
        if self.scenario == Scenario::WrongSeller {
            wire["sellerRef"] = json!("other");
        }
        wire["outcome"] = if found {
            json!({
                "attemptRef":attempt,"ownerRef":"primary","generation":"1",
                "requestedSeq":"42","acceptedSeq":"42"
            })
        } else {
            Value::Null
        };
        wire
    }

    fn verify_frame(&self, req: &EgressRequest, method: &str, target: &str, input: &Value) {
        let nonce = &req.headers[NONCE_HEADER];
        assert_eq!(nonce.len(), 32);
        assert!(
            nonce
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(self.nonces.lock().unwrap().insert(nonce.clone()));
        let expiry = &req.headers[EXPIRES_HEADER];
        assert!(expiry.ends_with('Z'));
        let ttl = expiry.parse::<jiff::Timestamp>().unwrap().as_second()
            - jiff::Timestamp::now().as_second();
        assert!((1..=60).contains(&ttl));
        let frame = json!({
            "schema":REQUEST_SCHEMA,"nonce":nonce,"expiresAt":expiry,"method":method,
            "tenantRef":"ten_01J00000000000000000000000","installationRef":"inst_cloud_ru1","environment":"test",
            "sellerRef":"seller:school:1","target":target,"idempotencyKey":req.headers.get("idempotency-key"),
            "requestSha256":format!("sha256:{}",jcs_sha256_hex(input).unwrap()),
        });
        let signature =
            SigningKey::from_bytes(&[1; 32]).sign(&canonicalize_jcs_bytes(&frame).unwrap());
        assert_eq!(
            req.headers[SIGNATURE],
            format!(
                "ed25519;kid=billing;sig={}",
                URL_SAFE_NO_PAD.encode(signature.to_bytes())
            )
        );
    }
}

impl EgressPort for Producer {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let route = SellerRoute::default();
            let target = req
                .target_uri
                .strip_prefix("https://subledger.test")
                .unwrap();
            let seller = &self.source.source.seller_ref;
            let ack = route.ack_target(seller).unwrap();
            assert!(target.contains("/seller%3Aschool%3A1/"));
            let parsed = reqwest::Url::parse(&req.target_uri).unwrap();
            assert_eq!(parsed.as_str(), req.target_uri);
            let attempt = self.source.ack_attempt(42).unwrap();
            let response = match req.method {
                EgressHttpMethod::Post => {
                    assert_eq!(target, ack);
                    assert_eq!(req.headers["idempotency-key"], attempt);
                    let mut wire = json!(self.source.ack_envelope());
                    wire["ownerRef"] = json!("primary");
                    wire["generation"] = json!("1");
                    wire["attemptRef"] = json!(attempt);
                    wire["ackedCursorSeq"] = json!("42");
                    self.verify_frame(req, "POST", target, &wire);
                    assert_eq!(
                        req.body_bytes.as_ref().unwrap(),
                        &canonicalize_jcs_bytes(&wire).unwrap()
                    );
                    let prior = self.posts.fetch_add(1, Ordering::SeqCst);
                    if prior == 0 && self.scenario != Scenario::Direct {
                        return Err(ProblemDetails::from_code(
                            "aifina.infra.upstream_unavailable",
                            "lost ACK response",
                        )
                        .with_status(503));
                    }
                    self.receipt(&attempt)
                }
                EgressHttpMethod::Get => {
                    assert!(
                        !req.headers.contains_key("idempotency-key") && req.body_bytes.is_none()
                    );
                    let mut wire = json!(self.source.request_envelope());
                    wire["method"] = json!("GET");
                    wire["target"] = json!(target);
                    self.verify_frame(req, "GET", target, &wire);
                    if target == format!("{ack}/outcome?attemptRef={attempt}") {
                        self.lookup(&attempt)
                    } else {
                        assert_eq!(self.confirmed.load(Ordering::Acquire), 42);
                        assert_eq!(target, route.facts_target(seller, 42, 2).unwrap());
                        let mut page = json!(self.source.envelope(&seller_profile().page_schema));
                        page["afterCursor"] = json!("42");
                        page["throughCursor"] = json!("42");
                        page["limit"] = json!(2);
                        page["count"] = json!(0);
                        page["facts"] = json!([]);
                        page
                    }
                }
                _ => panic!("unexpected outbound method"),
            };
            let signed = signed_payload(&self.signer, 0, &response);
            Ok(EgressResponse {
                status_code: 200,
                headers: [(
                    SIGNATURE.into(),
                    signed["signature"].as_str().unwrap().into(),
                )]
                .into(),
                body_bytes: canonicalize_jcs_bytes(&response).unwrap(),
            })
        })
    }
}

impl SemanticQuery for Producer {
    fn execute<'a>(
        &'a self,
        _: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let data = if req.filters.get("progressOnly").is_some() {
                json!({"processed":"42","pending":"42","confirmed":self.confirmed.load(Ordering::Acquire).to_string()})
            } else {
                Value::Null
            };
            Ok(QueryPage {
                data,
                next_cursor: None,
            })
        })
    }
}

impl CommandBus for Producer {
    fn dispatch<'a>(
        &'a self,
        _: &'a TenantCtx,
        env: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(env.command_key, "finbridge.confirm_ack");
            assert_eq!(env.payload["cursor"], "42");
            self.source
                .verify_ack(
                    42,
                    env.payload["body"].as_str().unwrap().as_bytes(),
                    env.payload["signature"].as_str().unwrap(),
                )
                .unwrap();
            assert_eq!(self.confirmed.swap(42, Ordering::SeqCst), 41);
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 200,
                idempotency_replayed: false,
                data: json!({"outcome":"CONFIRMED"}),
            })
        })
    }
}

#[tokio::test]
async fn recover_pending_seller_ack_only_with_verified_active_owner() {
    for (scenario, success, posts, requests) in [
        (Scenario::Direct, true, 1, 2),
        (Scenario::Lost, true, 1, 3),
        (Scenario::NotRecorded, true, 2, 4),
        (Scenario::Frozen, false, 1, 2),
        (Scenario::Moved, false, 1, 2),
        (Scenario::WrongSeller, false, 1, 2),
    ] {
        let ctx = TenantCtx {
            actor_kind: ActorKind::Service,
            ..aifina_testkit::human_ctx("chief_accountant")
        };
        let signer = SigningKey::from_bytes(&[19; 32]);
        let mut svc = service(&ctx, &signer);
        let source = &mut Arc::get_mut(&mut svc).unwrap().source;
        source.tenant_ref = "ten_01J00000000000000000000000".into();
        source.source.seller_ref = "seller:school:1".into();
        source.source.environment = "test".into();
        source.profile = seller_profile()
            .with_ack_owner(AckOwner::new("primary", "1").unwrap())
            .unwrap();
        let producer = Arc::new(Producer {
            source: svc.source.clone(),
            scenario,
            signer,
            nonces: Default::default(),
            posts: 0.into(),
            confirmed: 41.into(),
        });
        let transport = FinBridgeTransport::new(
            "https://subledger.test",
            "ab".repeat(32),
            "billing".into(),
            SigningKey::from_bytes(&[1; 32]),
            producer.clone(),
        )
        .unwrap();
        let sub = Arc::new(Subscription::new(svc, ctx, transport, 2).unwrap());
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        state.command_bus = producer.clone();
        state.semantic_query = producer.clone();
        state
            .wire_verifying_keys
            .insert("billing".into(), producer.signer.verifying_key());
        let state = state.with_finbridge(vec![sub.clone()]);
        let result = sub.tick(&state).await;
        assert_eq!(result.is_ok(), success, "{scenario:?} {result:?}");
        assert_eq!(
            producer.confirmed.load(Ordering::Acquire),
            if success { 42 } else { 41 }
        );
        assert_eq!(producer.posts.load(Ordering::Acquire), posts);
        assert_eq!(producer.nonces.lock().unwrap().len(), requests);
    }
}
