//! Same QR attempt schedule after the pending refresh has been resolved on either engine.
use super::{CONN, Check, KEY};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::proxyma::Proxyma;
use aifina_treasury::sync_worker::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

#[derive(Default)]
struct Journal(AtomicUsize);
impl EgressPort for Journal {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body: Value =
                serde_json::from_slice(r.body_bytes.as_deref().ok_or_else(super::unavailable)?)
                    .map_err(|_| super::unavailable())?;
            let data = &body["data"];
            let job = data["jobId"].as_str().ok_or_else(super::unavailable)?;
            assert_eq!(body["operation"], "qr.status");
            assert_eq!(body["connectionId"], CONN);
            assert!(body.get("secretRef").is_none());
            assert_eq!(data["requestKey"], job);
            let i = self.0.fetch_add(1, SeqCst);
            let fence = [3, 4, 5][i];
            assert_eq!(data["fence"], fence);
            assert_eq!(
                r.headers["Idempotency-Key"],
                format!("{job}-status-{fence}")
            );
            let ticket = json!({"qrcId":"Q18","payloadUrl":"https://qr.nspk.ru/Q18",
                "amount":{"currency":"USD","minor":"215"},"expiresAtEpochSeconds":900});
            let outcome = if i == 0 {
                json!({"status":"unknown"})
            } else {
                json!({"status":"qr","ticket":ticket})
            };
            let ack = json!({"orgId":r.org_id,"provider":"tochka","connectionId":CONN,
                "jobId":job,"fence":if i==1 {3} else {fence},"outcome":outcome});
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&ack).map_err(|_| super::unavailable())?,
            })
        })
    }
}

pub(super) async fn run(store: &dyn BankWorkStore, c: &TenantCtx, job: &str) -> Check {
    // The first dispatch returned 401 before the generation schedule.
    let Progress::Ready(lost) = store
        .apply(c, Transition::Claim(KEY.into()), 300000)
        .await?
    else {
        return Err("claim".into());
    };
    assert_eq!(lost.job.as_str(), job);
    assert_eq!(lost.dispatch_fence, 2);
    assert!(matches!(lost.operation, Operation::Qr(_)));
    let journal = Arc::new(Journal::default());
    let proxy = Proxyma {
        egress: journal.clone(),
        endpoint: "https://bank.test/drafts".into(),
        pin: "ab".repeat(32),
    };
    let tick = async |at| sweep(store, &proxy, c, &mut None, || at).await;
    tick(314999).await?;
    assert_eq!(journal.0.load(SeqCst), 0);
    for (at, count) in [(315000, 1), (330000, 2)] {
        let e = tick(at).await.err().ok_or("unknown or mismatched status")?;
        assert_eq!((e.status, e.code.as_str()), (502, "aifina.bank.upstream"));
        assert_eq!(journal.0.load(SeqCst), count);
    }
    // Same generation and credential, stale job attempt. Even a late 401 cannot requeue it.
    assert!(matches!(
        store
            .apply(c, Transition::Complete(lost, Reply::Unauthorized), 330001)
            .await?,
        Progress::Idle
    ));
    let barrier = tokio::sync::Barrier::new(2);
    let race = async || {
        barrier.wait().await;
        tick(345000).await
    };
    tokio::try_join!(race(), race())?;
    tick(360000).await?;
    assert_eq!(journal.0.load(SeqCst), 3);
    assert!(
        matches!(store.apply(c,Transition::Scan(None),360000).await?,Progress::Page(p) if p.is_empty())
    );
    Ok(())
}
