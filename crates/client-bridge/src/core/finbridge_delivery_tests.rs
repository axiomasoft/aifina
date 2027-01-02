//! The HTTP handler, periodic worker and archive importer use the encrypted native buses.
use super::*;
use aifina_api::{
    ApiConfig, ApiState,
    workers::finbridge::{FinBridgeTransport, Subscription},
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{
    BoxFuture, CommandEnvelope, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse,
};
use aifina_store_sqlite::adapters::finbridge::fixtures::Database;
use aifina_store_sqlite::adapters::finbridge::service::{CONFIRM, SignedCollection, WAKEUP};
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[path = "finbridge_wakeup_tests.rs"]
mod wakeup;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HISTORY: &str = "SELECT signature_evidence_jcs FROM finbridge_delivery ORDER BY cursor_seq";

type Exchange = (EgressHttpMethod, String, Value, Option<EgressResponse>);

#[derive(Default)]
struct Gateway(Mutex<VecDeque<Exchange>>);

impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let (method, target, wire, reply) = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected egress");
            assert_eq!(r.method, method);
            assert_eq!(r.connector_key, "subledger");
            assert_eq!(r.tls_pin_sha256, Some("ab".repeat(32)));
            assert_eq!(r.target_uri, format!("https://subledger.test{target}"));
            let bytes = canonicalize_jcs_string(&wire).unwrap();
            let expected = signed_payload(&SigningKey::from_bytes(&[1; 32]), 0, &wire);
            assert_eq!(r.headers["x-axioma-wire-signature"], expected["signature"]);
            assert_eq!(
                r.body_bytes,
                (method == EgressHttpMethod::Post).then(|| bytes.into_bytes())
            );
            reply.ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "remote ACK applied, response lost",
                )
            })
        })
    }
}

impl Gateway {
    fn expect(
        &self,
        svc: &Service,
        after: i64,
        facts: Option<&[Value]>,
        reply: Option<Value>,
        signer: &SigningKey,
    ) {
        let (method, target, wire, reply) = if let Some(facts) = facts {
            let target = aifina_api::workers::finbridge::SellerRoute::default()
                .facts_target(&svc.source.source.seller_ref, after, 3)
                .unwrap();
            let mut wire = json!(svc.source.request_envelope());
            wire["method"] = json!("GET");
            wire["target"] = json!(target);
            let mut page = range(svc, after, facts);
            page["facts"] = json!(facts);
            (EgressHttpMethod::Get, target, wire, Some(page))
        } else {
            let mut ack = json!(svc.source.ack_envelope());
            ack["ackedCursorSeq"] = json!(after.to_string());
            (
                EgressHttpMethod::Post,
                aifina_api::workers::finbridge::SellerRoute::default()
                    .ack_target(&svc.source.source.seller_ref)
                    .unwrap(),
                ack,
                reply,
            )
        };
        let res = reply.map(|v| {
            let bytes = canonicalize_jcs_string(&v).unwrap().into_bytes();
            let kid = svc.source.source.keys.keys().next().unwrap();
            let sig = URL_SAFE_NO_PAD.encode(signer.sign(&bytes).to_bytes());
            EgressResponse {
                status_code: 200,
                headers: [(
                    "X-Axioma-Wire-Signature".into(),
                    format!("ed25519;kid={kid};sig={sig}"),
                )]
                .into(),
                body_bytes: bytes,
            }
        });
        self.0
            .lock()
            .unwrap()
            .push_back((method, target, wire, res));
    }
}

fn archive(svc: &Service, key: &SigningKey, facts: &[Value]) -> SignedCollection {
    use sha2::{Digest, Sha256};
    let body: String = facts
        .iter()
        .map(|f| format!("{}\n", canonicalize_jcs_string(f).unwrap()))
        .collect();
    let mut manifest = range(svc, 0, facts);
    manifest["schema"] = json!("finbridge.accounting.archive.v1");
    manifest["sha256"] = json!(format!("sha256:{:x}", Sha256::digest(body.as_bytes())));
    let signed = signed_payload(key, 0, &manifest);
    SignedCollection {
        after: 0,
        limit: 3,
        body,
        manifest: Some(URL_SAFE_NO_PAD.encode(signed["body"].as_str().unwrap())),
        signature: signed["signature"].as_str().unwrap().into(),
    }
}
async fn import(
    core: &crate::frb_generated::RustOpaque<crate::api::AifinaLocalCore>,
    a: &SignedCollection,
) -> Result<String, crate::api::ProblemDetailsDto> {
    crate::api::import_finbridge_archive(
        core,
        a.after.to_string(),
        a.limit,
        a.body.clone(),
        a.manifest.clone().unwrap(),
        a.signature.clone(),
    )
    .await
}
async fn seed(engine: &crate::core::LocalCoreEngine) -> TestResult<TenantCtx> {
    let mut ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    ctx.actor_kind = ActorKind::Service;
    ctx.active_role_id = "chief_accountant".into();
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
    tx.commit()?;
    Ok(ctx)
}
fn host(
    engine: &crate::core::LocalCoreEngine,
    svc: &Arc<Service>,
    ctx: &TenantCtx,
    gateway: &Arc<Gateway>,
) -> TestResult<(ApiState, Arc<Subscription>)> {
    let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state
        .wire_verifying_keys
        .extend(svc.source.source.keys.clone());
    state.command_bus = engine.command_bus.clone();
    state.semantic_query = Arc::new(NativeSemanticQuery(engine.host.clone()));
    let transport = FinBridgeTransport::new(
        "https://subledger.test",
        "ab".repeat(32),
        "billing".into(),
        SigningKey::from_bytes(&[1; 32]),
        gateway.clone(),
    )?;
    let sub = Arc::new(Subscription::new(svc.clone(), ctx.clone(), transport, 3)?);
    state.finbridge.push(sub.clone());
    Ok((state, sub))
}
fn receipt(svc: &Service, cursor: i64) -> Value {
    let mut reply = json!(svc.source.ack_receipt_envelope());
    reply["ackedCursorSeq"] = json!(cursor.to_string());
    reply
}
#[tokio::test]
async fn periodic_pull_retries_only_the_signed_committed_prefix_after_reopen() -> TestResult {
    let (_temp, dir, seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = seed(engine).await?;
    let key = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &key);
    let gateway = Arc::new(Gateway::default());
    let mut unmapped = ctx.clone();
    unmapped.org_id = aifina_core::OrgId::generate();
    let (unmapped_state, unmapped_worker) =
        host(engine, &service(&unmapped, &key), &unmapped, &gateway)?;
    assert!(unmapped_worker.tick(&unmapped_state).await.is_err());
    let (state, sub) = host(engine, &svc, &ctx, &gateway)?;
    let facts = [
        member(&key, 2, false),
        member(&key, 8, true),
        member(&key, 19, false),
    ];
    for missing in [true, false] {
        gateway.expect(&svc, 0, Some(&facts), None, &key);
        {
            let mut queue = gateway.0.lock().unwrap();
            let headers = &mut queue.front_mut().unwrap().3.as_mut().unwrap().headers;
            if missing {
                headers.clear();
            } else {
                headers.insert("x-axioma-wire-signature".into(), "ambiguous".into());
            }
        }
        assert!(sub.tick(&state).await.is_err());
        assert!(
            svc.inspect(state.semantic_query.as_ref(), &ctx, json!({}))
                .await?
                .data
                .is_null()
        );
    }
    gateway.expect(&svc, 0, Some(&facts), None, &key);
    gateway.expect(&svc, 2, None, None, &key);
    let stop = CancellationToken::new();
    tokio::select! {
        result = sub.run(&state,std::time::Duration::from_secs(3600),stop.clone()) => panic!("worker ended: {result:?}"),
        () = async {
            tokio::time::timeout(std::time::Duration::from_secs(4),async{
                while !gateway.0.lock().unwrap().is_empty(){tokio::task::yield_now().await;}
            }).await.unwrap();
        } => (),
    }
    let before = svc
        .inspect(state.semantic_query.as_ref(), &ctx, json!({}))
        .await?
        .data;
    assert_eq!(before["processed"], "2");
    assert_eq!(before["pending"], "2");
    assert_eq!(before["confirmed"], "0");
    assert_eq!(before["effectVersion"], "1");
    let tx = engine.host.begin_immediate_write().await?;
    let evidence: String = tx.conn()?.query_row(
        "SELECT payload FROM sync_inbox WHERE item_type='finbridge.signed_collection'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        serde_json::from_str::<Value>(&evidence)?["refusal"]["index"],
        1
    );
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM finbridge_delivery", [], |r| r
                .get::<_, i64>(0))?,
        1
    );
    tx.commit()?;
    drop(state);
    crate::api::shutdown_graceful(&init.core, 5000).await?;
    let core = crate::api::open_local_core(
        dir,
        org.to_string(),
        "in_memory_test".into(),
        crate::api::KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    let (mut state, sub) = host(&core.engine, &svc, &ctx, &gateway)?;
    let reply = receipt(&svc, 2);
    let mut foreign = reply.clone();
    foreign["subscriberRef"] = json!("other");
    for (r, k) in [
        (foreign, &key),
        (receipt(&svc, 8), &key),
        (reply.clone(), &SigningKey::from_bytes(&[7; 32])),
    ] {
        gateway.expect(&svc, 2, None, Some(r), k);
        assert!(sub.tick(&state).await.is_err());
        assert_eq!(
            svc.prefix(state.semantic_query.as_ref(), &ctx)
                .await?
                .confirmed,
            0
        );
    }
    let tx = core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("CREATE TRIGGER reject_ack BEFORE UPDATE OF confirmed_ack_cursor ON finbridge_stream BEGIN SELECT RAISE(ABORT,'receipt commit fault'); END;")?;
    tx.commit()?;
    gateway.expect(&svc, 2, None, Some(reply.clone()), &key);
    assert!(sub.tick(&state).await.is_err());
    let tx = core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("DROP TRIGGER reject_ack")?;
    tx.commit()?;
    assert_eq!(
        svc.inspect(state.semantic_query.as_ref(), &ctx, json!({}))
            .await?
            .data,
        before
    );
    gateway.expect(&svc, 2, None, Some(reply.clone()), &key);
    // A changed signed page cannot use a later member to jump the refused position.
    gateway.expect(&svc, 2, Some(&facts[2..]), None, &key);
    assert_eq!(sub.tick(&state).await.unwrap_err().status, 409);
    let p = svc.prefix(state.semantic_query.as_ref(), &ctx).await?;
    assert_eq!((p.processed, p.pending, p.confirmed), (2, 2, 2));
    let tx = core.engine.host.begin_immediate_write().await?;
    let evidence: String =
        tx.conn()?
            .query_row("SELECT ack_receipt_jcs FROM finbridge_stream", [], |r| {
                r.get(0)
            })?;
    let evidence: Value = serde_json::from_str(&evidence)?;
    let expected = signed_payload(&key, 0, &reply);
    assert_eq!(evidence["body"], expected["body"]);
    assert_eq!(evidence["signature"], expected["signature"]);
    tx.commit()?;
    let mut foreign = ctx.clone();
    foreign.active_role_id = "owner".into();
    assert_eq!(
        svc.dispatch(
            state.command_bus.as_ref(),
            &foreign,
            CONFIRM,
            evidence.clone()
        )
        .await
        .unwrap_err()
        .status,
        403
    );
    let direct = CommandEnvelope {
        command_key: CONFIRM.into(),
        idempotency_key: "forged-confirmation".into(),
        payload: evidence,
    };
    assert_eq!(
        state
            .command_bus
            .dispatch(&ctx, direct)
            .await
            .unwrap_err()
            .status,
        403
    );
    state.finbridge.clear();
    assert_eq!(sub.tick(&state).await.unwrap_err().status, 403);
    assert_eq!(gateway.0.lock().unwrap().len(), 1); // Offered replacement was never fetched.
    Ok(())
}
#[path = "finbridge_archive_tests.rs"]
mod offline;

#[path = "finbridge_retained_tests.rs"]
mod retained;

use aifina_store_sqlite::adapters::finbridge::fixtures::retained as scenario;
use scenario::{member, range};
#[path = "finbridge_legacy_tests.rs"]
pub(super) mod legacy;

#[tokio::test]
async fn admitted_daily_checkpoint_and_native_pending_survive_worker_shutdown() -> TestResult {
    use aifina_core::CurrencyCode;
    use aifina_store_sqlite::adapters::finbridge::service::SignedCheckpoint;
    let (_temp, _, _, _, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = seed(engine).await?;
    super::matrix_native::provision(engine).await?;
    let signer = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&ctx, &signer);
    svc.revoke();
    let gateway = Arc::new(Gateway::default());
    let (mut state, worker) = host(engine, &svc, &ctx, &gateway)?;
    let keys = std::mem::take(&mut state.wire_verifying_keys);
    assert!(worker.prepare(&state).await.is_err());
    let declared = svc
        .inspect(
            state.semantic_query.as_ref(),
            &ctx,
            json!({"currency":"RUB"}),
        )
        .await?
        .data;
    assert_eq!(declared["syncStatus"], "SUBLEDGER_SYNC_STALE");
    assert_eq!(worker.tick(&state).await.unwrap_err().status, 403);
    state.wire_verifying_keys = keys;
    worker.prepare(&state).await?;
    let payment = delivery(&signer, 0, |f| {
        f["cursorSeq"] = json!("2");
        f["money"]["amount"] = json!("100000.00");
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    });
    let fact: Value = serde_json::from_str(payment["body"].as_str().unwrap())?;
    let batch = archive(&svc, &signer, &[fact]);
    assert_eq!(
        crate::FINBRIDGE_ARCHIVE
            .scope(svc.clone(), import(&init.core, &batch))
            .await
            .map_err(|e| format!("{e:?}"))?,
        "2"
    );
    let target = SignedCheckpoint::target_for_profile(
        Default::default(),
        &svc.source.source.seller_ref,
        2,
        CurrencyCode::RUB,
    )?;
    let mut request = json!(svc.source.request_envelope());
    request["method"] = json!("GET");
    request["target"] = json!(target);
    let mut ck = json!({"atCursorSeq":"2","currency":"RUB","schema":"finbridge.reconciliation.subledger_balance.v1","openReceivablesMinor":"0","unappliedCashMinor":"10000000","openExposuresMinor":"0"});
    ck["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&ck)?));
    let signed = signed_payload(&signer, 0, &ck);
    let response = EgressResponse {
        status_code: 200,
        headers: [(
            "x-axioma-wire-signature".into(),
            signed["signature"].as_str().unwrap().into(),
        )]
        .into(),
        body_bytes: signed["body"].as_str().unwrap().as_bytes().to_vec(),
    };
    // Both intervals fire on startup. Poll retries the pending ACK before reconciliation.
    gateway.expect(&svc, 2, None, None, &signer);
    gateway
        .0
        .lock()
        .unwrap()
        .push_back((EgressHttpMethod::Get, target, request, Some(response)));
    let state = Arc::new(state);
    let stop = CancellationToken::new();
    let runner = aifina_api::workers::finbridge::start_finbridge(state.clone(), stop.clone()).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        // The gateway dequeues GET before the worker commits its checkpoint.
        loop {
            if gateway.0.lock().unwrap().is_empty() {
                let result = svc
                    .inspect(
                        state.semantic_query.as_ref(),
                        &ctx,
                        json!({"currency":"RUB"}),
                    )
                    .await?;
                if result.data["syncStatus"] == "VERIFIED" {
                    return Ok::<(), ProblemDetails>(());
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await??;
    stop.cancel();
    runner.await?;
    assert_eq!(worker.tick(&state).await.unwrap_err().status, 403);
    let prefix = svc.prefix(state.semantic_query.as_ref(), &ctx).await?;
    assert_eq!((prefix.pending, prefix.confirmed), (2, 0));
    let data = svc
        .inspect(
            state.semantic_query.as_ref(),
            &ctx,
            json!({"currency":"RUB"}),
        )
        .await?
        .data;
    assert_eq!(data["checkpoint"]["gl_cash"], "10000000");
    assert_eq!(data["syncStatus"], "VERIFIED");
    for (opening, covered) in [((2, 1), true), ((1, 1), false)] {
        let mut restored = service(&ctx, &signer);
        Arc::get_mut(&mut restored)
            .unwrap()
            .checkpoint_route
            .as_mut()
            .unwrap()
            .opening = Some(opening);
        let (host, sub) = host(engine, &restored, &ctx, &gateway)?;
        assert_eq!(sub.prepare(&host).await.is_ok(), covered);
        if !covered {
            assert_eq!(sub.tick(&host).await.unwrap_err().status, 403);
        }
    }
    let mut state = Arc::try_unwrap(state).ok().unwrap();
    state.wire_verifying_keys.clear();
    assert!(worker.prepare(&state).await.is_err());
    assert!(
        crate::FINBRIDGE_ARCHIVE
            .scope(svc, import(&init.core, &batch))
            .await
            .is_err()
    );
    Ok(())
}

#[path = "finbridge_chart_tests.rs"]
mod chart;
