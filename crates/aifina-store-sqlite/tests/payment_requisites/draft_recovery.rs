use super::*;
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::proxyma::Proxyma;
use aifina_treasury::sync_worker::sweep;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[derive(Default)]
struct Journal(AtomicUsize);
impl EgressPort for Journal {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let invalid_request =
                || ProblemDetails::from_code("aifina.bank.upstream", "invalid gateway fixture");
            let body: Value =
                serde_json::from_slice(r.body_bytes.as_deref().ok_or_else(invalid_request)?)
                    .map_err(|_| invalid_request())?;
            assert_eq!(body["operation"], "draft.status");
            assert_eq!(body["data"]["requestKey"], ID);
            assert!(body.get("secretRef").is_none());
            let i = self.0.fetch_add(1, SeqCst);
            let fence = [2, 3, 4][i];
            assert_eq!(body["data"]["fence"], fence);
            let outcome = match i {
                0 => json!({"status":"unknown"}),
                1 => json!({"status":"unused","fencedThrough":1}),
                _ => json!({"status":"unused","fencedThrough":3}),
            };
            let ack = json!({"orgId":r.org_id,"provider":"tochka","connectionId":"pay_01J00000000000000000000052",
                "jobId":ID,"fence":fence,"outcome":outcome});
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&ack).map_err(|_| invalid_request())?,
            })
        })
    }
}

pub(super) async fn unused(
    store: &SqliteBankStore,
    c: &mut TenantCtx,
    dir: &std::path::Path,
    party: &PartyId,
) -> Test {
    let calls = Arc::new(Journal::default());
    let proxy = Proxyma {
        egress: calls.clone(),
        endpoint: "https://bank.test/drafts".into(),
        pin: "ab".repeat(32),
    };
    for now in [16999, 17000, 32000, 47000, 62000] {
        let result = sweep(store, &proxy, c, &mut None, || now).await;
        if matches!(now, 17000 | 32000) {
            let e = result.err().ok_or("cannot release")?;
            assert_eq!((e.status, e.code.as_str()), (502, "aifina.bank.upstream"));
        } else {
            result?;
        }
        assert!(matches!(
            store
                .apply(c, Transition::Claim("upload".into()), now)
                .await?,
            Progress::Idle
        ));
    }
    assert_eq!(calls.0.load(SeqCst), 3);
    let tx = store.0.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(db.query_row("SELECT count(*) FROM bnk_sync_job WHERE state='QUEUED' AND dispatch_fence=4
        AND dispatch_until_ms=47000 AND request_key='upload' AND request_jcs NOT LIKE '%mfa-step-up-token%'",[],|r|r.get::<_,i64>(0))?,1);
    for issued in [1, 47, 63] {
        c.correlation_id = CommandReceiptId::generate();
        let mut a = approval(dir, c, party)?;
        a.proof.issued_at_epoch_seconds = issued;
        a.evidence.issued_at_epoch_seconds = issued;
        let result = DRAFT_APPROVAL.sync_scope(Some(a), || {
            tax::command(db, c, DRAFT, &json!({"orderId":ID}), "fresh", 63000)
        });
        if issued == 63 {
            assert_eq!(
                result?,
                r#"{"aggregateId":"pay_01J00000000000000000000041","status":"QUEUED"}"#
            );
        } else {
            let e = result.err().ok_or("pre-confirmation factor")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (409, "aifina.bank.payment_order_conflict")
            );
        }
    }
    tx.commit()?;
    let Progress::Ready(fresh) = store
        .apply(c, Transition::Claim("fresh".into()), 63000)
        .await?
    else {
        return Err("missing fresh claim".into());
    };
    assert_eq!(fresh.dispatch_fence, 5);
    assert_eq!(fresh.job.as_str(), ID);
    assert!(matches!(fresh.operation, Operation::Draft { .. }));
    Ok(())
}
