use super::*;
use crate::{FinBridgeBootStatus, boot_finbridge};
use aifina_api::ApiConfig;
use aifina_api::workers::finbridge::FinBridgePollStatus;
use aifina_core::{CommandReceiptId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::adapters::finbridge::fixtures::{facts::signed_payload, service};
use ed25519_dalek::SigningKey;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_rustls::{
    TlsAcceptor,
    rustls::{self, pki_types::PrivatePkcs8KeyDer},
};
use tokio_util::sync::CancellationToken;

struct StubBus;
impl CommandBus for StubBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _env: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 200,
                idempotency_replayed: false,
                data: json!({"outcome": "OK"}),
            })
        })
    }
}

struct ReadyQuery;
impl SemanticQuery for ReadyQuery {
    fn execute<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let data = if req.filters.get("chartOn").is_some() {
                json!({"ready": true, "stockVersion": "3"})
            } else if req.filters.get("progressOnly").is_some() {
                json!({"processed": "0", "pending": "0", "confirmed": "0"})
            } else {
                json!(null)
            };
            Ok(QueryPage {
                data,
                next_cursor: None,
            })
        })
    }
}

fn base_state(with_admission: bool) -> ApiState {
    let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
    state.command_bus = Arc::new(StubBus);
    state.semantic_query = Arc::new(ReadyQuery);
    state.production_fail_closed = std::sync::atomic::AtomicBool::new(!with_admission);
    state
}

async fn spawn_tls_producer(
    donor_key: SigningKey,
) -> (
    String,
    String,
    String,
    Arc<AtomicUsize>,
    Arc<Notify>,
    CancellationToken,
) {
    let key_pair = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .self_signed(&key_pair)
        .unwrap();
    let pin = spki_sha256_hex(cert.der()).unwrap();
    let ca_pem = cert.pem();
    let private = PrivatePkcs8KeyDer::from(key_pair.serialize_der());
    #[expect(
        deprecated,
        reason = "test listener uses ring backend explicitly like LAN Hub"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], private.into())
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let origin = format!("https://127.0.0.1:{port}");
    let hits = Arc::new(AtomicUsize::new(0));
    let hit_notify = Arc::new(Notify::new());
    let stop = CancellationToken::new();

    let hits_srv = hits.clone();
    let notify_srv = hit_notify.clone();
    let stop_srv = stop.clone();
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                () = stop_srv.cancelled() => break,
                res = listener.accept() => match res {
                    Ok(pair) => pair,
                    Err(_) => break,
                }
            };
            let acceptor = acceptor.clone();
            let donor_key = donor_key.clone();
            let hits_srv = hits_srv.clone();
            let notify_srv = notify_srv.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(accepted.0).await else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let Ok(n) = tls.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let page = json!({
                    "schema": aifina_api::workers::finbridge::seller_profile().page_schema,
                    "tenantRef": "tenant",
                    "subscriberRef": "accounting",
                    "installationRef": "inst_cloud_ru1",
                    "environment": "prod",
                    "sellerRef": "seller_example_ooo",
                    "afterCursor": "0",
                    "throughCursor": "0",
                    "limit": 3,
                    "count": 0,
                    "facts": []
                });
                let signed = signed_payload(&donor_key, 0, &page);
                let body = canonicalize_jcs_bytes(&page).unwrap();
                let sig = signed["signature"].as_str().unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-axioma-wire-signature: {sig}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = tls.write_all(response.as_bytes()).await;
                let _ = tls.write_all(&body).await;
                let _ = tls.shutdown().await;
                hits_srv.fetch_add(1, Ordering::AcqRel);
                notify_srv.notify_waiters();
            });
        }
    });

    (origin, pin, ca_pem, hits, hit_notify, stop)
}

fn write_config_bundle(
    dir: &Path,
    origin: &str,
    pin: &str,
    ca_pem: &str,
    donor_key: &SigningKey,
    route_profile: Option<&str>,
) -> PathBuf {
    let ca_path = dir.join("producer-ca.pem");
    std::fs::write(&ca_path, ca_pem).unwrap();

    let subscriber_key = SigningKey::from_bytes(&[7; 32]);
    let sub_key_path = dir.join("subscriber.key");
    std::fs::write(&sub_key_path, hex::encode(subscriber_key.to_bytes())).unwrap();

    let dummy_ctx = TenantCtx {
        tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
        actor_kind: aifina_core::ActorKind::Service,
        session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let svc = service(&dummy_ctx, donor_key);
    let donor_pub_b64 = STANDARD.encode(donor_key.verifying_key().as_bytes());
    let mut entry = json!({
        "tenantId": dummy_ctx.tenant_id.as_str(),
        "orgId": dummy_ctx.org_id.as_str(),
        "actorId": svc.actor.as_str(),
        "role": svc.role,
        "tenantRef": svc.source.tenant_ref,
        "subscriberRef": svc.source.subscriber_ref,
        "installationRef": svc.source.source.installation_ref,
        "environment": svc.source.source.environment,
        "sellerRef": svc.source.source.seller_ref,
        "ackOwner":{"ownerRef":"primary","generation":"1"},
        "donorKeys": { "billing": donor_pub_b64 },
        "origin": origin,
        "tlsPinSha256": pin,
        "caPem": "producer-ca.pem",
        "subscriberKid": "sub-1",
        "subscriberSigningKeyFile": "subscriber.key",
        "currencies": ["RUB"],
        "earliestDate": "2026-01-01",
        "limit": 3,
        "vatRules": svc.vat_rules,
    });
    if let Some(rp) = route_profile {
        entry["routeProfile"] = json!(rp);
    }
    let cfg_path = dir.join("finbridge.json");
    std::fs::write(&cfg_path, json!({ "subscriptions": [entry] }).to_string()).unwrap();
    cfg_path
}

#[tokio::test]
async fn config_loader_wires_disabled_empty_invalid_denied_and_live_tls_polling() {
    let dir = tempfile::tempdir().unwrap();
    let donor_key = SigningKey::from_bytes(&[23; 32]);
    let (origin, pin, ca_pem, hits, hit_notify, tls_stop) =
        spawn_tls_producer(donor_key.clone()).await;

    // 1. Disabled ignores missing config path and reports «Обмен выключен».
    let (disabled_state, loaded) = install_finbridge_from_config(
        base_state(true),
        false,
        Some(&dir.path().join("absent.json")),
    )
    .unwrap();
    assert_eq!(loaded.configured, 0);
    let (status, handle) =
        boot_finbridge(Arc::new(disabled_state), false, CancellationToken::new()).await;
    assert_eq!(status, FinBridgeBootStatus::Disabled);
    assert_eq!(status.label(), "Обмен выключен");
    handle.await.unwrap();

    // 2. Enabled with no config path or empty subscriptions reports «Подписка не настроена».
    let (empty_state, loaded_none) =
        install_finbridge_from_config(base_state(true), true, None).unwrap();
    assert_eq!(loaded_none.configured, 0);
    let (status, handle) =
        boot_finbridge(Arc::new(empty_state), true, CancellationToken::new()).await;
    assert_eq!(status, FinBridgeBootStatus::NotConfigured);
    assert_eq!(status.label(), "Подписка не настроена");
    handle.await.unwrap();

    let empty_cfg = dir.path().join("empty.json");
    std::fs::write(&empty_cfg, r#"{"subscriptions":[]}"#).unwrap();
    let (empty_file_state, loaded_empty) =
        install_finbridge_from_config(base_state(true), true, Some(&empty_cfg)).unwrap();
    assert_eq!(loaded_empty.configured, 0);
    assert!(empty_file_state.finbridge.is_empty());

    // 3. Invalid config cases fail closed instead of silently leaving an empty registry.
    assert!(
        install_finbridge_from_config(
            base_state(true),
            true,
            Some(&dir.path().join("absent.json"))
        )
        .is_err()
    );

    let bad_field_cfg = dir.path().join("bad-field.json");
    std::fs::write(&bad_field_cfg, r#"{"subscriptions":[],"unexpected":1}"#).unwrap();
    assert!(install_finbridge_from_config(base_state(true), true, Some(&bad_field_cfg)).is_err());

    let http_cfg = write_config_bundle(
        dir.path(),
        "http://127.0.0.1:9999",
        &pin,
        &ca_pem,
        &donor_key,
        None,
    );
    assert!(install_finbridge_from_config(base_state(true), true, Some(&http_cfg)).is_err());

    let wrong_pin_cfg = write_config_bundle(
        dir.path(),
        &origin,
        &"ff".repeat(32),
        &ca_pem,
        &donor_key,
        None,
    );
    assert!(install_finbridge_from_config(base_state(true), true, Some(&wrong_pin_cfg)).is_err());

    let removed_rp_cfg = write_config_bundle(
        dir.path(),
        &origin,
        &pin,
        &ca_pem,
        &donor_key,
        Some("legacy_aifina_v1"),
    );
    assert!(install_finbridge_from_config(base_state(true), true, Some(&removed_rp_cfg)).is_err());

    // Valid config bundle used for denied, key-conflict, and admitted checks.
    let valid_cfg = write_config_bundle(
        dir.path(),
        &origin,
        &pin,
        &ca_pem,
        &donor_key,
        Some("seller_accounting_v1"),
    );

    let bad_owner_cfg = dir.path().join("bad-owner.json");
    for invalid_owner in [
        json!(null),
        json!({"ownerRef":"primary","generation":"0"}),
        json!({"ownerRef":"primary","generation":"01"}),
        json!({"ownerRef":"primary","generation":1}),
        json!({"ownerRef":"","generation":"1"}),
    ] {
        let mut cfg: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&valid_cfg).unwrap()).unwrap();
        cfg["subscriptions"][0]["ackOwner"] = invalid_owner;
        std::fs::write(&bad_owner_cfg, cfg.to_string()).unwrap();
        assert!(
            install_finbridge_from_config(base_state(true), true, Some(&bad_owner_cfg)).is_err()
        );
    }
    // 3b. Conflicting donor kid in ApiState::wire_verifying_keys is refused.
    let mut conflict_state = base_state(true);
    conflict_state.wire_verifying_keys.insert(
        "billing".to_owned(),
        SigningKey::from_bytes(&[99; 32]).verifying_key(),
    );
    assert!(install_finbridge_from_config(conflict_state, true, Some(&valid_cfg)).is_err());

    // 4. Registered via config with production_fail_closed = true -> AdmissionDenied, 0 TLS hits.
    let (denied_state, loaded_denied) =
        install_finbridge_from_config(base_state(false), true, Some(&valid_cfg)).unwrap();
    assert_eq!(loaded_denied.configured, 1);
    assert_eq!(loaded_denied.route_profiles, vec!["seller_accounting_v1"]);
    let denied_stop = CancellationToken::new();
    let (denied_status, denied_handle) =
        boot_finbridge(Arc::new(denied_state), true, denied_stop.clone()).await;
    assert_eq!(denied_status.label(), "Нет доступа");
    assert!(matches!(
        denied_status,
        FinBridgeBootStatus::AdmissionDenied { count: 1, ref reasons }
            if reasons == &vec!["aifina.authz.access_denied".to_owned()]
    ));
    denied_stop.cancel();
    denied_handle.await.unwrap();
    assert_eq!(hits.load(Ordering::Acquire), 0);

    // 5. Registered via config with admission -> polls real pinned TLS server with zero wakeup.
    let (admitted_state, loaded_admitted) =
        install_finbridge_from_config(base_state(true), true, Some(&valid_cfg)).unwrap();
    assert_eq!(loaded_admitted.configured, 1);
    let sub = admitted_state.finbridge[0].clone();
    assert_eq!(sub.route_profile(), "seller_accounting_v1");
    let admitted_stop = CancellationToken::new();
    let (admitted_status, admitted_handle) =
        boot_finbridge(Arc::new(admitted_state), true, admitted_stop.clone()).await;
    assert_eq!(admitted_status.label(), "Допущено", "{admitted_status:?}");
    assert_eq!(
        admitted_status,
        FinBridgeBootStatus::Admitted {
            admitted: 1,
            denied: 0,
            reasons: Vec::new(),
        }
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while hits.load(Ordering::Acquire) == 0 {
            hit_notify.notified().await;
        }
    })
    .await
    .expect("configured subscription must poll real TLS endpoint without wakeup");
    tokio::time::timeout(Duration::from_secs(3), async {
        while sub.last_poll_status().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("poll status must be recorded");
    assert_eq!(
        sub.last_poll_status(),
        Some(FinBridgePollStatus {
            label: "Нет новых данных",
            last_successful_cursor: Some(0),
            last_page_count: Some(0),
            last_error_code: None,
            last_error_reason: None,
        })
    );
    admitted_stop.cancel();
    admitted_handle.await.unwrap();
    tls_stop.cancel();
}

#[tokio::test]
async fn pinned_egress_rejects_duplicate_wire_signature_header() {
    let key_pair = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .self_signed(&key_pair)
        .unwrap();
    let pin = spki_sha256_hex(cert.der()).unwrap();
    let ca_pem = cert.pem();
    let private = PrivatePkcs8KeyDer::from(key_pair.serialize_der());
    let tls_cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], private.into())
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("https://127.0.0.1:{}", addr.port());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(stream).await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tls.read(&mut buf).await.unwrap();
        let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                    x-axioma-wire-signature: sig-a\r\n\
                    x-axioma-wire-signature: sig-b\r\n\
                    Content-Length: 2\r\nConnection: close\r\n\r\n{}";
        tls.write_all(resp.as_bytes()).await.unwrap();
        tls.shutdown().await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("ca.pem");
    std::fs::write(&ca_path, ca_pem.as_bytes()).unwrap();
    let egress =
        PinnedFinBridgeEgress::open(origin.clone(), pin.clone(), &ca_path, 5000, 1024 * 1024)
            .unwrap();
    let err = egress
        .send(&EgressRequest {
            org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            connector_key: "finbridge".to_owned(),
            target_uri: format!(
                "{origin}{}",
                aifina_api::workers::finbridge::SellerRoute::default()
                    .facts_target("seller_example_ooo", 0, 1)
                    .unwrap()
            ),
            method: EgressHttpMethod::Get,
            headers: BTreeMap::new(),
            body_bytes: None,
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some(pin),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, "aifina.finbridge.invalid_contract");
    assert_eq!(err.status, 422);
    server.await.unwrap();
}
