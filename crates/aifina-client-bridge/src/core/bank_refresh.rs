//! Native dispatch must release the sealed writer before the gateway sees the job.
use super::journal_host::{envelope, initialize};
use crate::{BANK_CONNECTOR, api::dispatch_command};
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::{engines::bank::proxyma::Proxyma, treasury::SqliteBankStore};
use aifina_treasury::sync_worker::{BankWorkStore, Progress, Transition};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[expect(dead_code, reason = "Use just the historical bank parents and QR call")]
#[path = "../../../aifina-api/tests/support/bank_lease.rs"]
mod bank_lease;

struct LostAck(SqliteBankStore, TenantCtx, AtomicUsize);
impl EgressPort for LostAck {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(self.2.fetch_add(1, Ordering::SeqCst), 0);
            assert_eq!(
                r.headers["Idempotency-Key"],
                "pay_01J00000000000000000000052-refresh-7"
            );
            let body: serde_json::Value =
                serde_json::from_slice(r.body_bytes.as_deref().expect("request")).expect("JSON");
            assert_eq!(body["operation"], "oauth.refresh");
            assert_eq!(body["data"]["fence"], 10);
            let tx = self
                .0
                .0
                .begin_immediate_write()
                .await
                .expect("released writer");
            let job: String = tx.conn().expect("writer").query_row(
                "SELECT j.id FROM bnk_connection c JOIN bnk_sync_job j ON c.org_id=j.org_id AND c.refresh_job_id=j.id
                 WHERE c.org_id=?1 AND j.state='QUEUED' AND c.refresh_pending=1 AND c.token_generation=7 AND c.fencing_token_seq=10",
                [self.1.org_id.as_str()], |r| r.get(0)).expect("committed claim");
            assert_eq!(body["data"]["jobId"], job);
            tx.commit().expect("reader");
            Ok(EgressResponse {
                status_code: 504,
                headers: Default::default(),
                body_bytes: b"{}".to_vec(),
            })
        })
    }
}

#[tokio::test]
async fn lost_native_gateway_reply_keeps_one_committed_refresh() -> bank_lease::Check {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let c = engine.local_tenant_context(CommandReceiptId::generate())?;
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",
        [org.as_str(), c.tenant_id.as_str()])?;
    tx.conn()?
        .execute_batch(&bank_lease::parents(org.as_str()))?;
    tx.commit()?;
    let gateway = Arc::new(LostAck(
        SqliteBankStore(engine.host.clone(), engine.authority.clone()),
        c,
        AtomicUsize::new(0),
    ));
    let proxy = Arc::new(Proxyma {
        egress: gateway.clone(),
        endpoint: "https://bank.example/gateway".into(),
        pin: "a".repeat(64),
    });
    let call = bank_lease::qr("renew");
    let e = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        BANK_CONNECTOR.scope(proxy, dispatch_command(&init.core, envelope(&org, call)?)),
    )
    .await?
    .err()
    .ok_or("lost ACK")?;
    assert_eq!((e.status, e.code.as_str()), (502, "aifina.bank.upstream"));
    let replay = dispatch_command(&init.core, envelope(&org, bank_lease::qr("renew"))?).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(gateway.2.load(Ordering::SeqCst), 1);
    let p = gateway
        .0
        .apply(
            &gateway.1,
            Transition::Claim("metadata-contract-renew".into()),
            0,
        )
        .await?;
    assert!(matches!(p, Progress::Idle));
    Ok(())
}
