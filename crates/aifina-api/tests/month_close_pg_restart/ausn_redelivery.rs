//! An accepted POST can lose its acknowledgement before the relay persists SENT.
use super::{
    regimes_contention::{TOPIC, TestResult, install, markup, reader},
    *,
};
use aifina_core::{OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_pack_ru_transport_gov::ausn_bank_markup_outbox::{
    AusnBankMarkupOutboxDispatcher, AusnOutboxRelayStore,
};
use aifina_ports::{
    BoxFuture, CommandBus, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, OutboxEvent,
};
use aifina_store_pg::{PerOrgTokenBucket, PgPool, adapters::ru_regimes::PgAusnOutboxRelay};
use aifina_store_sqlite::engines::regimes::AusnOutboxRelayStore as EngineStore;
use std::{collections::BTreeSet, sync::Mutex};

struct Relay<'a>(PgAusnOutboxRelay<'a>);
impl AusnOutboxRelayStore for Relay<'_> {
    async fn load_pending_events(
        &mut self,
        org: &OrgId,
        topic: &str,
    ) -> Result<Vec<OutboxEvent>, ProblemDetails> {
        EngineStore::load_pending_events(&mut self.0, org, topic).await
    }
    async fn mark_event_sent(
        &mut self,
        org: &OrgId,
        event: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        EngineStore::mark_event_sent(&mut self.0, org, event).await
    }
}

#[derive(Default)]
struct Journal {
    attempts: Vec<EgressRequest>,
    effects: BTreeSet<(String, String)>,
}

#[derive(Default)]
struct Bank(Mutex<Journal>);

impl EgressPort for Bank {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let mut j = self.0.lock().unwrap_or_else(|e| e.into_inner());
            j.attempts.push(r.clone());
            j.effects.insert((
                r.org_id.to_string(),
                r.headers["Idempotency-Key"].to_owned(),
            ));
            if j.attempts.len() == 1 {
                return Err(ProblemDetails::from_code("bank.ack_lost", "accepted").with_status(504));
            }
            Ok(EgressResponse {
                status_code: 202,
                headers: Default::default(),
                body_bytes: b"{}".to_vec(),
            })
        })
    }
}

async fn event(pool: &PgPool, c: &TenantCtx, id: &str, status: &str) -> TestResult<String> {
    let mut tx = reader(pool, c).await?;
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT event_id,status,payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic=$2",
    )
    .bind(c.org_id.as_str())
    .bind(TOPIC)
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let [(actual, state, body)] = rows.as_slice() else {
        return Err("expected exactly one markup event".into());
    };
    assert_eq!(actual, id);
    assert_eq!(state, status);
    Ok(body.to_owned())
}

#[tokio::test]
async fn lost_ack_retries_only_the_original_committed_event() -> TestResult {
    let pg = shared_pg()?;
    let c = ctx();
    let sibling = TenantCtx {
        tenant_id: c.tenant_id.clone(),
        ..ctx()
    };
    let contexts = [&c, &sibling];
    let admin = ensure_schema_and_orgs(pg, &contexts, 15, 3).await?;
    let (pool, bus, reads) = open_with_payroll(pg, &contexts, Arc::default()).await?;
    let bank = Arc::new(Bank::default());
    let router = placement(&pool, &contexts);
    let admission = PerOrgTokenBucket::new();
    let poll = async || {
        let mut relay = Relay(PgAusnOutboxRelay::new(&router, &admission, &c));
        AusnBankMarkupOutboxDispatcher::new(
            bank.clone(),
            "ausn_bank",
            "https://bank.invalid/markup",
            None,
        )
        .relay_pending(&mut relay, &c.org_id)
        .await
    };
    let unit = install(&admin, &bus, &c, false).await?;
    let fault: aifina_store_pg::PgTx2Hook = Arc::new(|_| {
        Box::pin(async {
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code("test.late_abort", "rollback").with_status(503),
            ))
        })
    });
    let aborted = with_pg_tx_hook(
        fault,
        bus.dispatch(&c, markup(&unit, "2026-04", "abort", true)),
    )
    .await
    .expect_err("rollback");
    assert_eq!(aborted.code, "test.late_abort");
    assert_eq!(
        query(&reads, &c, "ru.regimes.ausn_settlement", json!({})).await?["settlements"],
        json!([])
    );
    assert!(poll().await?.is_empty());
    assert!(bank.0.lock().expect("journal").attempts.is_empty());

    let other = install(&admin, &bus, &sibling, false).await?;
    let sentinel = bus
        .dispatch(&sibling, markup(&other, "2026-03", "sibling", true))
        .await?;
    let sentinel = sentinel.data["outboxEventId"].as_str().ok_or("sentinel")?;
    let before = event(&pool, &sibling, sentinel, "PENDING").await?;
    let win = bus
        .dispatch(&c, markup(&unit, "2026-03", "winning-key", true))
        .await?;
    let id = win.data["outboxEventId"].as_str().ok_or("event id")?;
    let body = event(&pool, &c, id, "PENDING").await?;
    let payload: Value = serde_json::from_str(&body)?;
    assert_eq!(canonicalize_jcs_string(&payload)?, body);
    assert_eq!(payload["idempotencyKey"], "winning-key");
    assert_eq!(payload["settlementId"], win.data["settlementId"]);
    assert_eq!(payload["periodMonth"], "2026-03");
    assert_eq!(payload["protocolVersion"], "1.3.3");
    assert_eq!(payload["localProjectedTax"], rub_json(3_000_000));
    assert_eq!(poll().await.expect_err("lost ack").code, "bank.ack_lost");
    assert_eq!(event(&pool, &c, id, "PENDING").await?, body);
    assert_eq!(poll().await?, [PrefixedUlid::parse(id)?]);
    assert_eq!(event(&pool, &c, id, "SENT").await?, body);
    assert!(poll().await?.is_empty());
    assert_eq!(event(&pool, &sibling, sentinel, "PENDING").await?, before);
    let j = bank.0.lock().expect("journal");
    assert_eq!(j.attempts.len(), 2);
    assert_eq!(
        j.effects,
        BTreeSet::from([(c.org_id.to_string(), id.to_owned())])
    );
    for r in &j.attempts {
        assert_eq!(r.method, EgressHttpMethod::Post);
        assert_eq!(r.org_id, c.org_id);
        assert_eq!(r.headers["X-Ausn-Protocol"], "1.3.3");
        assert_eq!(r.headers["Content-Type"], "application/json");
        assert_eq!(r.headers["Idempotency-Key"], id);
        assert_eq!(r.body_bytes.as_deref(), Some(body.as_bytes()));
    }
    Ok(())
}
