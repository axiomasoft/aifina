//! Exercise the production adapter against an ephemeral gateway requiring a trusted client certificate.

use super::*;
use aifina_core::{ActorId, OrgId, PrefixedUlid};
use aifina_ports::EgressHttpMethod;
use axum::body::Body;
use http_body_util::BodyExt;
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair,
};
use serde_json::json;
use std::{error::Error, sync::Arc};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        RootCertStore, ServerConfig, pki_types::PrivatePkcs8KeyDer, server::WebPkiClientVerifier,
    },
};

type TestError = Box<dyn Error + Send + Sync>;

fn leaf(
    issuer: &Issuer<'_, KeyPair>,
    name: &str,
    usage: ExtendedKeyUsagePurpose,
) -> Result<(Certificate, KeyPair), TestError> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(vec![name.to_owned()])?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.extended_key_usages.push(usage);
    Ok((params.signed_by(&key, issuer)?, key))
}

async fn serve(request: Request<Incoming>) -> Result<Response<Body>, TestError> {
    let resp = EgressResponse {
        status_code: 202,
        headers: Default::default(),
        body_bytes: b"accepted".to_vec(),
    };
    let raw = canonicalize_jcs_bytes(&resp)?;
    if request.method() == hyper::Method::GET {
        let q = request.uri().query().ok_or("missing receipt lookup key")?;
        assert!(
            q.starts_with("orgId=org_") && q.contains("&deliveryKey=org_") && q.contains("%2Fefs_"),
            "{q}"
        );
        return Ok(Response::new(Body::from(raw)));
    }
    assert_eq!(request.uri().path(), "/dispatch");
    assert_eq!(request.method(), hyper::Method::POST);
    let bytes = request.into_body().collect().await?.to_bytes();
    let envelope: EgressRequest = serde_json::from_slice(&bytes)?;
    assert_eq!(canonicalize_jcs_bytes(&envelope)?, bytes);
    let id = envelope
        .target_uri
        .rsplit('/')
        .next()
        .ok_or("missing provider path")?;
    let expected_pin = if envelope.connector_key == "fns_npd" {
        "aa"
    } else {
        "bb"
    };
    assert_eq!(envelope.tls_pin_sha256, Some(expected_pin.repeat(32)));
    Ok(match id {
        "redirect" => Response::builder()
            .status(307)
            .header("Location", "/moved")
            .body(Body::empty())?,
        "oversize" => Response::new(Body::from(vec![b'x'; 513])),
        "noncanonical" => Response::new(Body::from([raw, b"\n".to_vec()].concat())),
        _ => Response::new(Body::from(raw)),
    })
}

#[tokio::test]
async fn verifies_mtls_pins_allowlist_size_and_receipt_lookup() -> Result<(), TestError> {
    let dir = tempfile::tempdir()?;
    let ca_key = KeyPair::generate()?;
    let mut cp = CertificateParams::new(Vec::new())?;
    cp.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    cp.distinguished_name
        .push(DnType::CommonName, "payroll test CA");
    let ca = cp.self_signed(&ca_key)?;
    let issuer = Issuer::new(cp, ca_key);
    let (client_cert, client_key) = leaf(&issuer, "client", ExtendedKeyUsagePurpose::ClientAuth)?;
    let (server_cert, server_key) =
        leaf(&issuer, "127.0.0.1", ExtendedKeyUsagePurpose::ServerAuth)?;
    let mut roots = RootCertStore::empty();
    roots.add(ca.der().clone())?;
    let verifier = WebPkiClientVerifier::builder(Arc::new(roots)).build()?;
    let acceptor = TlsAcceptor::from(Arc::new(
        ServerConfig::builder()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![server_cert.der().clone()],
                PrivatePkcs8KeyDer::from(server_key.serialize_der()).into(),
            )?,
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("https://{}/dispatch", listener.local_addr()?);
    std::fs::write(dir.path().join("ca.pem"), ca.pem())?;
    std::fs::write(
        dir.path().join("client.pem"),
        format!("{}{}", client_cert.pem(), client_key.serialize_pem()),
    )?;
    let cfg = dir.path().join("gateway.json");
    std::fs::write(
        &cfg,
        canonicalize_jcs_bytes(
            &json!({"gatewayUrl":url,"gatewayCaPem":"ca.pem","identityPem":"client.pem","fnsNpdPinSha256":"AA".repeat(32),"sfrEfs1PinSha256":"bb".repeat(32),"timeoutMs":3000,"maxResponseBytes":512}),
        )?,
    )?;
    let gateway = PayrollGateway::open(&cfg)?;
    let server = tokio::spawn(async move {
        for _ in 0..6 {
            let (socket, _) = listener.accept().await?;
            let tls = acceptor.accept(socket).await?;
            assert_eq!(
                tls.get_ref().1.peer_certificates().map(|chain| &chain[0]),
                Some(client_cert.der())
            );
            http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(tls), service_fn(serve))
                .await?;
        }
        Ok::<(), TestError>(())
    });
    let org = OrgId::generate();
    let mut req = EgressRequest {
        org_id: org.clone(),
        connector_key: "fns_npd".into(),
        method: EgressHttpMethod::Get,
        target_uri: "https://other.invalid".into(),
        headers: Default::default(),
        body_bytes: None,
        enforce_draft_only_payload_guard: false,
        tls_pin_sha256: None,
    };
    assert_eq!(
        gateway
            .send_signed_or_pinned_request(&req)
            .await
            .err()
            .ok_or("forbidden request accepted")?
            .status,
        403
    );
    req.target_uri = format!("{}receipt-ok", egress_routes::NPD_RECEIPTS);
    assert_eq!(
        gateway
            .send_signed_or_pinned_request(&req)
            .await?
            .status_code,
        202
    );
    for id in ["redirect", "oversize", "noncanonical"] {
        req.target_uri = format!("{}{id}", egress_routes::NPD_RECEIPTS);
        assert!(
            gateway.send_signed_or_pinned_request(&req).await.is_err(),
            "{id}"
        );
    }
    let event = PrefixedUlid::generate("efs")?;
    let key = format!("{org}/{event}");
    req.connector_key = "sfr_efs1".into();
    req.method = EgressHttpMethod::Post;
    req.target_uri = egress_routes::EFS1_SUBMIT.into();
    req.body_bytes = Some(canonicalize_jcs_bytes(
        &json!({"actorId":ActorId::generate(),"efs1Id":event,"xmlVaulterRef":"signed-container"}),
    )?);
    req.headers.insert("Idempotency-Key".into(), key.clone());
    assert_eq!(
        gateway
            .send_signed_or_pinned_request(&req)
            .await?
            .status_code,
        202
    );
    assert_eq!(
        gateway
            .lookup_delivery_receipt(&org, &key)
            .await?
            .ok_or("receipt unavailable")?
            .status_code,
        202
    );
    tokio::time::timeout(Duration::from_secs(5), server).await???;
    Ok(())
}

#[test]
fn rejects_ambiguous_urls_missing_pins_and_unbounded_limits() -> Result<(), TestError> {
    let source = json!({"gatewayUrl":"https://gateway.test/dispatch","gatewayCaPem":"ca.pem","identityPem":"client.pem","fnsNpdPinSha256":"a".repeat(64),"sfrEfs1PinSha256":"b".repeat(64),"timeoutMs":1000,"maxResponseBytes":512});
    for (field, bad) in [
        ("gatewayUrl", json!("http://gateway.test")),
        ("gatewayUrl", json!("https://user@gateway.test")),
        ("gatewayUrl", json!("https://gateway.test/?to=other")),
        ("fnsNpdPinSha256", json!("a")),
        ("sfrEfs1PinSha256", json!("z".repeat(64))),
        ("timeoutMs", json!(0)),
        ("maxResponseBytes", json!(4_194_305)),
    ] {
        let mut cfg = source.clone();
        cfg[field] = bad;
        let config: GatewayConfig = serde_json::from_value(cfg)?;
        assert!(config.validate().is_err(), "{field}");
    }
    Ok(())
}
