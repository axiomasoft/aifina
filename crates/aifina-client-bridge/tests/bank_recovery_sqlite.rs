//! The native host activates the sealed worker on open, before any command replay.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "Use the historical account and command inputs")]
#[path = "../../aifina-api/tests/support/bank_lease.rs"]
mod bank_lease;
#[expect(dead_code, reason = "Use only the organization fixture")]
#[path = "../../aifina-api/tests/support/refresh_catalog.rs"]
mod catalog;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use aifina_client_bridge::{BANK_CONNECTOR, api::*};
use aifina_core::{ProblemDetails, TenantId, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::{proxyma::Proxyma, storage::CONNECTIONS};
use bank_lease::{CONN, Check, qr};
use journal_host::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
const PASSWORD: &str = "StoreTesting#2026!";

struct Bank(String, AtomicUsize, tokio::sync::Notify);
impl EgressPort for Bank {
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
            assert_eq!(r.headers["Idempotency-Key"], self.0);
            assert_eq!(body["operation"], "qr.register");
            assert_eq!(body["dispatchFence"], 1);
            assert_eq!(
                body["data"]["amount"],
                json!({"minor":"215","currency":"USD"})
            );
            self.1.fetch_add(1, SeqCst);
            self.2.notify_one();
            Ok(EgressResponse{status_code:200,headers:Default::default(),body_bytes:canonicalize_jcs_bytes(&json!({
                "qrcId":"Q18","payloadUrl":"https://qr.nspk.ru/Q18","expiresAtEpochSeconds":4000000000_i64,
                "amount":{"currency":"USD","minor":"215"}})).map_err(|_| invalid_request())?})
        })
    }
}

#[tokio::test]
async fn sealed_open_recovers_queue_and_reopen_ignores_completed_job() -> Check {
    let (_root, dir, seal, org, init) = initialize().await?;
    let close = async |core| -> Check {
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        Ok(())
    };
    close(init.core).await?;
    let reopen = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };
    let tenant = format!("{}_{}", TenantId::PREFIX, &org.as_str()[4..]);
    encrypted_connection::with_encrypted_conn(dir.as_ref(), |db| {
        let run = || -> Check {
            let tx = aifina_store_sqlite::rusqlite::Transaction::new_unchecked(
                db,
                aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate,
            )?;
            tx.execute(catalog::USD, [])?;
            tx.execute(catalog::ORGANIZATION, [org.as_str(), &tenant])?;
            tx.execute_batch(&bank_lease::parents(org.as_str()))?;
            tx.execute(
                "UPDATE bnk_connection SET expires_at_ms=4000000000000 WHERE org_id=?1",
                [org.as_str()],
            )?;
            tx.commit()?;
            Ok(())
        };
        run().map_err(|e| e.to_string())
    })?;
    let core = reopen().await?;
    let receipt = dispatch_command(&core, envelope(&org, qr("startup"))?).await?;
    close(core).await?;
    let bank = Arc::new(Bank(
        receipt.aggregate_id,
        AtomicUsize::new(0),
        Default::default(),
    ));
    let proxy = Arc::new(Proxyma {
        egress: bank.clone(),
        endpoint: "https://bank.test/drafts".into(),
        pin: "ab".repeat(32),
    });
    for first in [true, false] {
        let core = BANK_CONNECTOR.scope(proxy.clone(), reopen()).await?;
        if first {
            tokio::time::timeout(std::time::Duration::from_secs(8), bank.2.notified()).await?;
        }
        let read: Result<Value, String> = (callbacks!(query, core))(CONNECTIONS, json!({})).await;
        assert_eq!(read?, json!([{"id":CONN,"provider":"tochka"}]));
        let replay = dispatch_command(&core, envelope(&org, qr("startup"))?).await?;
        assert!(replay.idempotency_replayed);
        assert_eq!(replay.cmd_receipt_id, receipt.cmd_receipt_id);
        close(core).await?;
        encrypted_connection::with_encrypted_conn(dir.as_ref(), |db| {
            let n:i64=db.query_row("SELECT count(*) FROM bnk_sync_job j JOIN bnk_sbp_qr q ON q.org_id=j.org_id AND q.id=j.id
             WHERE j.org_id=?1 AND j.id=?2 AND j.state='DONE' AND j.dispatch_fence=1 AND q.qrc_id='Q18' AND q.amount_minor=215 AND q.currency_code='USD'",
             [org.as_str(),&bank.0],|r|r.get(0)).map_err(|e|e.to_string())?;
            assert_eq!(n, 1);
            Ok(())
        })?;
    }
    assert_eq!(bank.1.load(SeqCst), 1);
    Ok(())
}
