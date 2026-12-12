//! Bank-date income and live quarter balances through competing PG19 sessions.
#![forbid(unsafe_code)]
#[path = "support/finbridge_host.rs"]
mod finbridge_host;
pub mod support;
use support::metadata_database;
use support::metadata_database as database;
const DB: &str = "settle";
#[expect(
    dead_code,
    reason = "The licensed host uses only placement and command helpers"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/signed_setup.rs"]
mod signed_setup;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{PgStoreError, PgTx2Hook, with_pg_tx_hook};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{Case, Database, facts::*, service, sql},
    service::{INGEST, Service},
};
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    sync::Barrier,
    time::{Duration, timeout},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Outcome = Result<CommandReceipt, ProblemDetails>;

struct Cash {
    host: Host,
    svc: Arc<Service>,
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[13; 32])
}

fn maximum(after: i64, revision: &str, amount: &str) -> Value {
    delivery(&key(), after, |f| {
        change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J9");
        f["externalLegalDocId"] = json!("9007199254741211");
        f["cursorSeq"] = json!((after + 1).to_string());
        f["specRevision"] = json!(revision);
        f["money"]["amount"] = json!(amount);
    })
}

const MAXIMUM: &str = "9999999999999.99";
fn split() -> Value {
    maximum(10406, "2026-12", MAXIMUM)
}

fn ordinary(revision: &str) -> Value {
    delivery(&key(), 10405, |f| {
        change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9JB");
        f["externalLegalDocId"] = json!("9007199254741214");
        f["cursorSeq"] = json!("10406");
        f["specRevision"] = json!(revision);
    })
}

fn accepted(r: &CommandReceipt, outcome: &str, replayed: bool) {
    assert_eq!(r.status_code, 201);
    assert_eq!(r.data["outcome"], outcome);
    assert_eq!(r.idempotency_replayed, replayed);
}

impl Cash {
    fn bind(mut host: Host) -> TestResult<Self> {
        host.ctx.actor_kind = ActorKind::Service;
        let mut svc = service(&host.ctx, &key());
        Arc::get_mut(&mut svc)
            .ok_or("shared subscription")?
            .simplified_tax = true;
        Ok(Self { host, svc })
    }

    fn db(&self) -> FixtureDb<'_> {
        FixtureDb::new(&self.host.owner, &self.host.ctx)
    }

    async fn ingest(&self, payload: Value) -> Outcome {
        let ctx = TenantCtx {
            correlation_id: CommandReceiptId::generate(),
            ..self.host.ctx.clone()
        };
        self.svc
            .dispatch(&self.host.bus, &ctx, INGEST, payload)
            .await
    }

    async fn close(&self) -> Outcome {
        let owner = TenantCtx {
            actor_kind: ActorKind::Human,
            active_role_id: "owner".into(),
            correlation_id: CommandReceiptId::generate(),
            ..self.host.ctx.clone()
        };
        let close = CommandEnvelope {
            command_key: "ledger.period.soft_close".into(),
            idempotency_key: "close-cash-book".into(),
            payload: json!({
                "periodDate":"2026-04-30","bookCode":"RSBU",
                "expectedEpoch":1,"reason":"cash reconciled"
            }),
        };
        self.host.bus.dispatch(&owner, close).await
    }

    async fn opening(name: &'static str) -> TestResult<Self> {
        let (host, _, _) = signed_setup::seed(name, Case::Usn).await?;
        let s = Self::bind(host)?;
        let tiny = delivery(&key(), 0, |f| f["money"]["amount"] = json!("0.01"));
        let refund = signed_fact(&key(), 10403, 1, |f| {
            f["originalFactRef"] = json!(source(&tiny));
            f["economicDate"] = json!("2026-04-10");
            f["money"]["amount"] = json!("0.01");
            f["cursorSeq"] = json!("10404");
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
        });
        for payload in [tiny, second_capture(&key(), 10401), refund] {
            accepted(&s.ingest(payload).await?, "POSTED", false);
        }
        s.db().execute(sql::JULY_CASH).await?;
        let july = delivery(&key(), 10404, |f| {
            change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J3");
            f["externalLegalDocId"] = json!("9007199254741210");
            f["economicDate"] = json!("2026-07-01");
            f["money"]["amount"] = json!("1.22");
            f["cursorSeq"] = json!("10405");
        });
        accepted(&s.ingest(july).await?, "POSTED", false);
        s.thresholds("2026-Q2/3/28400020100/BELOW").await?;
        s.dated(1, "28400020001").await?;
        Ok(s)
    }

    // Hold the first real command at precommit until PG reports an advisory
    // lock wait on its backend by the competing application session.
    async fn race(
        &self,
        payload: Value,
        peer: impl Future<Output = Outcome>,
    ) -> TestResult<(CommandReceipt, Outcome)> {
        let pinned = sqlx::query(
            "SELECT axioma.lic_advance_clock_or_tamper(scope_key,$1,$1,FALSE,NULL,NULL)
            FROM lic_scope_state WHERE account_id=$2",
        )
        .bind(jiff::Timestamp::now().as_second() + 120)
        .bind(self.host.ctx.tenant_id.as_str())
        .execute(&self.host.owner)
        .await?;
        assert_eq!(pinned.rows_affected(), 1);
        let gate = Arc::new(Barrier::new(2));
        let entered = Arc::clone(&gate);
        let hold: PgTx2Hook = Arc::new(move |tx| {
            let entered = Arc::clone(&entered);
            Box::pin(async move {
                entered.wait().await;
                loop {
                    let blocked: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT FROM pg_locks
                        WHERE locktype='advisory' AND NOT granted AND pid<>pg_backend_pid()
                        AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
                    )
                    .fetch_one(tx.conn())
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    if blocked {
                        return Ok(());
                    }
                    tokio::task::yield_now().await;
                }
            })
        });
        let winner = with_pg_tx_hook(hold, self.ingest(payload));
        let second = async {
            gate.wait().await;
            peer.await
        };
        let (first, second) = timeout(Duration::from_secs(20), async {
            tokio::join!(winner, second)
        })
        .await?;
        let first = first?;
        accepted(&first, "POSTED", false);
        Ok((first, second))
    }
}

#[tokio::test]
async fn competing_captures_and_close_preserve_the_bank_cutoff() -> TestResult {
    let s = Cash::opening("cash_claims").await?;
    let (_, stale) = s
        .race(ordinary("2026-12"), s.ingest(ordinary("2027-01")))
        .await?;
    let err = stale.err().ok_or("both claims posted")?;
    assert_eq!(
        (err.status, err.code.as_str(), err.detail.as_str()),
        (500, "aifina.finbridge.storage", "stale delivered prefix")
    );
    s.thresholds("2026-Q2/4/28406020100/BELOW").await?;
    s.dated(2, "28406020001").await?;
    let (posted, closed) = s.race(split(), s.close()).await?;
    assert_eq!(closed?.status_code, 201);
    s.db()
        .expect(
            "SELECT lock_status||'/'||lock_epoch FROM fin_period_lock
        WHERE book_code='RSBU' AND period_id='2026-04'",
            &["SOFT_CLOSED/2"],
        )
        .await?;
    s.final_amounts().await?;
    let before = s.state(true).await?;
    let s = Cash::bind(signed_setup::licensed(s.host.reopen().await?)?)?;
    let receipt = s.ingest(split()).await?;
    accepted(&receipt, "POSTED", true);
    assert_eq!(receipt.cmd_receipt_id, posted.cmd_receipt_id);
    assert_eq!(s.state(true).await?, before);
    s.db().expect("SELECT status||'/'||status_code||'/'||(result_json::jsonb->>'outcome') FROM cmd_receipt
        WHERE command_type='finbridge.ingest' ORDER BY 1",&["COMPLETED/201/POSTED";6]).await?;
    s.final_amounts().await
}

#[tokio::test]
async fn late_abort_then_revision_and_changed_amount_leave_one_split() -> TestResult {
    let s = Cash::opening("cash_abort").await?;
    accepted(&s.ingest(ordinary("2026-12")).await?, "POSTED", false);
    let before = s.state(true).await?;
    let stop: PgTx2Hook = Arc::new(|tx| {
        Box::pin(async move {
            let staged: (i64, i64, i64) = sqlx::query_as(
                "SELECT t.tx_count,t.gross_amount_minor,count(DISTINCT m.posting_group_id)
                 FROM tax_threshold_state t JOIN tax_event e ON e.org_id=t.org_id
                   AND e.filing_unit_id=t.filing_unit_id AND e.recorded_at_ms=t.breached_at_ms
                   AND e.reporting_period=t.window_key
                 JOIN ru_usn_kudir_entry k ON k.org_id=e.org_id AND k.tax_event_id=e.id
                   AND k.primary_doc_ref_text='FB-MAX'
                 JOIN finbridge_inbox_fact f ON f.org_id=e.org_id
                   AND f.source_fact_ref||':tax'=e.idempotency_key
                 JOIN finbridge_fact_posting_group m ON m.tenant_id=f.tenant_id
                   AND m.org_id=f.org_id AND m.source_fact_ref=f.source_fact_ref
                 WHERE t.window_key='2026-Q2' AND t.status='BREACHED'
                   AND k.income_gr4_minor=819672131147540
                 GROUP BY t.tx_count,t.gross_amount_minor",
            )
            .fetch_one(tx.conn())
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            assert_eq!(staged, (5, 819_700_537_167_640, 2));
            Err(PgStoreError::Metadata(
                ProblemDetails::from_code("aifina.tax.storage_error", "stop before receipt")
                    .with_status(500),
            ))
        })
    });
    let e = with_pg_tx_hook(stop, s.ingest(split()))
        .await
        .err()
        .ok_or("late abort committed")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (500, "aifina.tax.storage_error", "stop before receipt")
    );
    assert_eq!(s.state(true).await?, before);
    let s = Cash::bind(signed_setup::licensed(s.host.reopen().await?)?)?;
    assert_eq!(s.state(true).await?, before);
    let posted = s.ingest(split()).await?;
    accepted(&posted, "POSTED", false);
    s.final_amounts().await?;
    let accounting = s.state(false).await?;
    let duplicate = s.ingest(maximum(10407, "2027-01", MAXIMUM)).await?;
    accepted(&duplicate, "DUPLICATE", false);
    assert_ne!(posted.cmd_receipt_id, duplicate.cmd_receipt_id);
    assert_eq!(s.state(false).await?, accounting);
    s.db()
        .expect(
            "SELECT count(*)::text FROM finbridge_economic_identity",
            &["0"],
        )
        .await?;
    let changed = s
        .ingest(maximum(10408, "2027-01", "9999999999999.98"))
        .await?;
    accepted(&changed, "QUARANTINED", false);
    let s = Cash::bind(signed_setup::licensed(s.host.reopen().await?)?)?;
    assert_eq!(s.state(false).await?, accounting);
    s.db().expect("SELECT cursor_seq||'/'||outcome FROM finbridge_delivery WHERE cursor_seq>=10407 ORDER BY cursor_seq",
        &["10407/POSTED","10408/DUPLICATE","10409/QUARANTINED"]).await?;
    let p = s
        .svc
        .inspect(&s.host.query, &s.host.ctx, json!({}))
        .await?
        .data;
    assert_eq!(p["processed"], "10409");
    assert_eq!(p["effectVersion"], "8");
    let [open] = p["openings"].as_array().ok_or("openings")?.as_slice() else {
        return Err("expected one open conflict".into());
    };
    assert_eq!(
        open["quarantine_reason_code"],
        "PAYLOAD_CONFLICT_SAME_FACT_REF"
    );
    assert_eq!(open["id"], changed.data["aggregateId"]);
    // The conflict owns its own digest. The inbox must still describe the original.
    s.db().expect("SELECT (f.payload_jcs::jsonb#>>'{money,amount}')||'/'||
        (q.raw_envelope_jcs::jsonb#>>'{money,amount}') FROM finbridge_quarantine q
        JOIN finbridge_economic_identity i USING (tenant_id,org_id,source_fact_ref,economic_content_sha256)
        JOIN finbridge_inbox_fact f USING (tenant_id,org_id,source_fact_ref)
        WHERE q.status='OPEN' AND q.economic_content_sha256<>f.economic_content_sha256",
        &["9999999999999.99/9999999999999.98"]).await?;
    s.final_amounts().await?;
    isolation::verify(&s).await
}

#[path = "signed_cash_order/evidence.rs"]
mod evidence;
#[path = "signed_cash_order/isolation.rs"]
mod isolation;
