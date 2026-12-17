//! Real HTTPS over loopback. Registry, trust root and monotonic time are task-local.
use super::{DOC, Res, journal_host::ctx};
use aifina_core::{ExtensionId, OrgId, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_store_sqlite::adapters::metadata::pre_enrich::{
    prepare, scoped, test_fact, with_test_app,
};
use axum::body::Body;
use http_body_util::BodyExt;
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use tokio::sync::Barrier;
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

struct Meter {
    calls: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    entered: Barrier,
    release: Barrier,
}
impl Default for Meter {
    fn default() -> Self {
        Self {
            calls: 0.into(),
            active: 0.into(),
            peak: 0.into(),
            entered: Barrier::new(2),
            release: Barrier::new(2),
        }
    }
}
struct Gateway {
    url: String,
    root: reqwest::Certificate,
    at: Instant,
    meters: [Meter; 5],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reply {
    Good,
    Failed,
    Blocked,
    Hold,
    Late,
}
impl Gateway {
    async fn start() -> Res<Arc<Self>> {
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let root = reqwest::Certificate::from_der(cert.cert.der())?;
        let tls = TlsAcceptor::from(Arc::new(
            ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.cert.der().clone()],
                    PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
                )?,
        ));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let app = Arc::new(Self {
            url: format!("https://{}", socket.local_addr()?),
            root,
            at: Instant::now(),
            meters: Default::default(),
        });
        let server = app.clone();
        tokio::spawn(async move {
            while let Ok((conn, _)) = socket.accept().await {
                let tls = tls.clone();
                let server = server.clone();
                tokio::spawn(async move {
                    let Ok(stream) = tls.accept(conn).await else {
                        return;
                    };
                    // A cancelled client may disappear before the gated response.
                    let _ = http1::Builder::new()
                        .keep_alive(false)
                        .serve_connection(TokioIo::new(stream), service_fn(|req| server.serve(req)))
                        .await;
                });
            }
        });
        Ok(app)
    }
    async fn serve(
        &self,
        req: Request<Incoming>,
    ) -> Result<Response<Body>, Box<dyn std::error::Error + Send + Sync>> {
        let path = req.uri().path().to_owned();
        let mut fields = path.trim_start_matches('/').split('/');
        let slot = fields.next().ok_or("slot")?.parse::<usize>()?;
        let org = fields.next().ok_or("org")?;
        let key = req.headers()["idempotency-key"].to_str()?.to_owned();
        let bytes = req.into_body().collect().await?.to_bytes();
        assert_eq!(
            bytes,
            canonicalize_jcs_bytes(&json!({"docId":DOC,"orgId":org}))?
        );
        let meter = &self.meters[slot];
        meter.calls.fetch_add(1, SeqCst);
        meter
            .peak
            .fetch_max(meter.active.fetch_add(1, SeqCst) + 1, SeqCst);
        if matches!(key.as_str(), "Hold" | "Late" | "metadata-contract-recover") {
            meter.entered.wait().await;
            meter.release.wait().await;
        }
        meter.active.fetch_sub(1, SeqCst);
        let status = if key == "Failed" || key == "Hold" {
            503
        } else {
            200
        };
        Ok(Response::builder()
            .status(status)
            .body(Body::from(format!(r#"{{"slot":{slot}}}"#)))?)
    }
    async fn request(&self, c: &TenantCtx, slot: usize, seconds: u64, reply: Reply) -> Res {
        let ext = ExtensionId::from_parts(0, 0, if slot < 3 { 1 } else { slot as u64 });
        let record = |actor: &TenantCtx, n: usize| {
            json!({
                "tenantId":actor.tenant_id,"orgId":actor.org_id,"extensionId":ext,
                "url":format!("{}/{n}/{}",self.url,c.org_id)
            })
        };
        let registry = canonicalize_jcs_string(&[
            record(
                &TenantCtx {
                    org_id: OrgId::generate(),
                    ..c.clone()
                },
                4,
            ),
            record(
                &TenantCtx {
                    tenant_id: aifina_core::TenantId::generate(),
                    ..c.clone()
                },
                4,
            ),
            record(c, slot),
        ])?;
        let meter = &self.meters[slot];
        let before = meter.calls.load(SeqCst);
        with_test_app(
            registry,
            self.root.clone(),
            self.at + Duration::from_secs(seconds),
            scoped(async {
                assert_eq!(test_fact(&ext), None);
                let r = prepare(
                    c,
                    false,
                    "doc.primary.post",
                    &format!("{reply:?}"),
                    &json!({"docId":DOC}),
                )
                .await;
                if matches!(reply, Reply::Good | Reply::Late) {
                    r?;
                    assert_eq!(test_fact(&ext), Some(format!(r#"{{"slot":{slot}}}"#)));
                    scoped(async { assert_eq!(test_fact(&ext), None) }).await;
                } else {
                    let e = r.err().ok_or("rejected request succeeded")?;
                    assert_eq!(
                        (e.code.as_str(), e.status, e.retryable),
                        ("INFRA_RETRYABLE", 503, true),
                        "{e:?}"
                    );
                    assert_eq!(
                        e.detail == "App enrichment circuit open",
                        reply == Reply::Blocked
                    );
                    assert_eq!(test_fact(&ext), None);
                }
                Ok::<_, Box<dyn std::error::Error>>(())
            }),
        )
        .await?;
        assert_eq!(test_fact(&ext), None);
        assert_eq!(
            meter.calls.load(SeqCst),
            before
                + match reply {
                    Reply::Blocked => 0,
                    Reply::Late => 2,
                    _ => 1,
                }
        );
        Ok(())
    }
}

#[tokio::test]
async fn scoped_calls_window_and_half_open_cancellation() -> Res {
    use Reply::*;
    let app = Gateway::start().await?;
    let a = ctx();
    let sibling = TenantCtx {
        org_id: OrgId::generate(),
        ..a.clone()
    };
    // Even if two registries reuse a local org coordinate, tenant scopes are distinct.
    let other = TenantCtx {
        org_id: a.org_id.clone(),
        ..ctx()
    };
    // At 99 observations even 99 failures cannot open. All expire exactly at 300.
    for _ in 0..99 {
        app.request(&a, 3, 0, Failed).await?;
    }
    for n in 0..100 {
        app.request(&a, 3, 300, if n < 34 { Failed } else { Good })
            .await?;
    }
    app.request(&a, 3, 300, Good).await?;
    assert_eq!(app.meters[3].calls.load(SeqCst), 200);
    for n in 0..99 {
        app.request(&a, 0, 0, if n < 35 { Failed } else { Good })
            .await?;
    }
    // Both calls enter while closed. Completion 100 opens the breaker.
    // The older success is not a half-open trial and cannot close it.
    let gate = &app.meters[0];
    let last = async {
        gate.entered.wait().await;
        app.request(&a, 0, 299, Good).await?;
        gate.release.wait().await;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    tokio::try_join!(app.request(&a, 0, 299, Late), last)?;
    assert_eq!(gate.peak.swap(0, SeqCst), 2);
    app.request(&a, 0, 299, Blocked).await?;
    app.request(&a, 0, 418, Blocked).await?;
    assert_eq!(gate.calls.load(SeqCst), 101);
    let probes = async {
        gate.entered.wait().await;
        tokio::try_join!(
            app.request(&a, 0, 419, Blocked),
            app.request(&a, 0, 419, Blocked),
            app.request(&sibling, 1, 419, Good),
            app.request(&other, 2, 419, Good),
            app.request(&a, 3, 419, Good)
        )?;
        gate.release.wait().await;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    tokio::try_join!(app.request(&a, 0, 419, Hold), probes)?;
    app.request(&a, 0, 538, Blocked).await?;
    // Drop the admitted trial while the TLS peer still owns the response.
    let mut trial = Box::pin(app.request(&a, 0, 539, Hold));
    tokio::select! {
        _=&mut trial=>return Err("trial escaped barrier".into()),
        _=gate.entered.wait()=>{}
    }
    // Leave the client future unpolled while unblocking the server.
    gate.release.wait().await;
    drop(trial);
    app.request(&a, 0, 658, Blocked).await?;
    app.request(&a, 0, 659, Good).await?;
    app.request(&a, 0, 659, Good).await?;
    assert_eq!(gate.calls.load(SeqCst), 105);
    assert_eq!(gate.peak.load(SeqCst), 1);
    for slot in [1, 2] {
        assert_eq!(app.meters[slot].calls.load(SeqCst), 1);
    }
    assert_eq!(app.meters[4].calls.load(SeqCst), 0);
    // Cancel *after* facts were populated, then retry in the same task.
    let ext = ExtensionId::from_parts(0, 0, 1);
    let registry = canonicalize_jcs_string(&json!([{
        "tenantId":a.tenant_id,"orgId":a.org_id,"extensionId":ext,"url":format!("{}/0/{}",app.url,a.org_id)
    }]))?;
    let (ready, applied) = tokio::sync::oneshot::channel();
    let pending = with_test_app(
        registry,
        app.root.clone(),
        app.at + Duration::from_secs(660),
        scoped(async {
            prepare(&a, false, "doc.primary.post", "Good", &json!({"docId":DOC}))
                .await
                .expect("admitted");
            assert_eq!(test_fact(&ext).as_deref(), Some(r#"{"slot":0}"#));
            ready.send(()).expect("observer");
            std::future::pending::<()>().await;
        }),
    );
    tokio::select! {
        _=pending=>return Err("cancelled command completed".into()),
        r=applied=>r?,
    }
    assert_eq!(test_fact(&ext), None);
    app.request(&a, 0, 661, Good).await?;
    Ok(())
}

/// Block the actual outbound request, then cancel a dispatch with no checked-out writer.
pub(super) async fn cancel_before_writer(
    bus: &crate::pg_session::SessionBus,
    pool: &super::PgPool,
    c: &TenantCtx,
    post: &super::Call,
) -> Res {
    let app = Gateway::start().await?;
    let ext = ExtensionId::from_parts(0, 0, 1);
    let registry = canonicalize_jcs_string(
        &json!([{"tenantId":c.tenant_id,"orgId":c.org_id,"extensionId":ext,"url":format!("{}/0/{}",app.url,c.org_id)}]),
    )?;
    let gate = &app.meters[0];
    let command = with_test_app(
        registry,
        app.root.clone(),
        app.at,
        super::send(bus, c, post.clone()),
    );
    let mut command = Box::pin(command);
    tokio::select! {
        result=&mut command=>return Err(format!("expected pending pre-enrichment, success={}", result.is_ok()).into()),
        _=gate.entered.wait()=>{}
    }
    assert_eq!(pool.num_idle(), usize::try_from(pool.size())?);
    gate.release.wait().await;
    drop(command);
    assert_eq!(gate.calls.load(SeqCst), 1);
    assert_eq!(test_fact(&ext), None);
    super::check(pool, c, DOC, None).await?;
    Ok(())
}
