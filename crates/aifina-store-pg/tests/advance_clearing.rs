//! Signed advances retain their statutory sources when the policy and host change.
#![forbid(unsafe_code)]
#[path = "support/finbridge_host.rs"]
mod finbridge_host;
pub mod support;
use support::metadata_database;
use support::metadata_database as database;
const DB: &str = "settle";
#[path = "advance_clearing/claims.rs"]
mod claims;
#[path = "../src/adapters/finbridge/settlement_scenario/clearing.rs"]
mod clearing;
#[path = "advance_clearing/evidence.rs"]
mod evidence;
#[expect(
    dead_code,
    reason = "Settlement uses only placement and command helpers"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/signed_setup.rs"]
mod signed_setup;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::CommandReceipt;
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{Case, Database, facts::*, service, sql},
    service::{INGEST, Service},
};
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use signed_setup::licensed;
use sqlx::AssertSqlSafe;
use std::sync::Arc;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Clearing {
    host: Host,
    svc: Arc<Service>,
    key: SigningKey,
    pack: String,
    refs: [Value; 2],
    shipment: String,
}

impl Clearing {
    async fn shipped(name: &'static str) -> TestResult<Self> {
        let (host, pack, at) = signed_setup::seed(name, Case::Osno).await?;
        let key = SigningKey::from_bytes(&[13; 32]);
        let (small, card, refs) = clearing::captures(&key);
        let invoice = invoice_fact(&key, true, true, &refs, 10403, false);
        let c = Self {
            svc: service(&host.ctx, &key),
            host,
            key,
            pack,
            refs,
            shipment: source(&invoice),
        };
        c.send(small, "POSTED").await?;
        c.positions(&[(1, 1, 0, 0)]).await?;
        c.send(card, "POSTED").await?;
        c.positions(&[(1, 1, 0, 0), (122, 122, 22, 22)]).await?;
        c.send(invoice, "POSTED").await?;
        c.links().await?;
        clearing::supersede(&c.host, &c.pack, at).await?;
        c.positions(&[(1, 1, 0, 0), (122, 122, 22, 22)]).await?;
        Ok(c)
    }

    fn actor(&self) -> TenantCtx {
        TenantCtx {
            actor_kind: ActorKind::Service,
            correlation_id: CommandReceiptId::generate(),
            ..self.host.ctx.clone()
        }
    }

    fn db(&self) -> FixtureDb<'_> {
        FixtureDb::new(&self.host.owner, &self.host.ctx)
    }

    async fn reopen(mut self) -> TestResult<Self> {
        self.host = licensed(self.host.reopen().await?)?;
        self.svc = service(&self.host.ctx, &self.key);
        Ok(self)
    }

    async fn ingest(&self, delivery: Value) -> Result<CommandReceipt, ProblemDetails> {
        self.svc
            .dispatch(&self.host.bus, &self.actor(), INGEST, delivery)
            .await
    }

    async fn send(&self, delivery: Value, outcome: &str) -> TestResult<CommandReceiptId> {
        let receipt = self.ingest(delivery).await?;
        assert_eq!(receipt.status_code, 201);
        assert!(!receipt.idempotency_replayed);
        assert_eq!(receipt.data["outcome"], outcome);
        Ok(receipt.cmd_receipt_id)
    }

    async fn replay(
        &self,
        delivery: Value,
        original: &CommandReceiptId,
        outcome: &str,
    ) -> TestResult {
        let receipt = self.ingest(delivery).await?;
        assert!(receipt.idempotency_replayed);
        assert_eq!(&receipt.cmd_receipt_id, original);
        assert_eq!(receipt.status_code, 201);
        assert_eq!(receipt.data["outcome"], outcome);
        Ok(())
    }

    fn allocation(&self, after: i64, leg: usize) -> Value {
        allocation_fact(&self.key, &self.refs, &self.shipment, after, leg)
    }

    fn reversal(&self, after: i64, leg: usize) -> Value {
        reversal_fact(
            &self.key,
            &source(&self.allocation(if leg == 0 { 10404 } else { 10405 }, leg)),
            after,
            leg,
        )
    }

    fn refund(&self, after: i64, leg: usize) -> Value {
        signed_fact(&self.key, after, 1, |f| {
            f["cursorSeq"] = json!((after + 1).to_string());
            f["economicDate"] = json!("2026-04-10");
            f["originalFactRef"] = json!(self.refs[leg]["sourceFactRef"]);
            f["money"]["amount"] = json!(if leg == 0 { "0.01" } else { "1.22" });
            if leg == 1 {
                change_identity(f, "ref_01JEF902A2B3C4D5E6F7G8H9J3");
                f["settlementChannel"] = json!("sbp");
                f["externalLegalDocId"] = json!("9007199254741208");
            }
        })
    }

    async fn allocate_zero(&self) -> TestResult<CommandReceiptId> {
        let id = self.send(self.allocation(10404, 0), "POSTED").await?;
        self.positions(&[(1, 0, 0, 0), (122, 122, 22, 22)]).await?;
        self.debt(122).await?;
        self.db()
            .expect("SELECT count(*)::text FROM ru_vat_purchase_book", &["0"])
            .await?;
        Ok(id)
    }

    async fn duplicate_invoice(&self, after: i64, changed: bool) -> TestResult<CommandReceiptId> {
        let before = self.state(false).await?;
        let invoice = invoice_fact(&self.key, true, true, &self.refs, after, changed);
        let outcome = if changed { "QUARANTINED" } else { "DUPLICATE" };
        let receipt = self.send(invoice, outcome).await?;
        assert_eq!(self.state(false).await?, before);
        self.openings(changed).await?;
        Ok(receipt)
    }

    async fn openings(&self, changed: bool) -> TestResult {
        let view = self
            .svc
            .inspect(&self.host.query, &self.actor(), json!({}))
            .await?
            .data;
        let rows = view["openings"].as_array().ok_or("no quarantine view")?;
        assert_eq!(rows.len(), usize::from(changed));
        if changed {
            assert_eq!(rows[0]["quarantine_reason_code"], "VAT_HINT_MISMATCH");
        }
        Ok(())
    }
}

#[tokio::test]
async fn mixed_legs_reverse_once_and_refund_through_bank_and_sbp() -> TestResult {
    let c = Clearing::shipped("mixed_refunds").await?;
    let zero = c.allocate_zero().await?;
    let positive = c.send(c.allocation(10405, 1), "POSTED").await?;
    c.cleared().await?;
    let before = c.state(true).await?;
    let c = c.reopen().await?;
    c.replay(c.allocation(10404, 0), &zero, "POSTED").await?;
    c.replay(c.allocation(10405, 1), &positive, "POSTED")
        .await?;
    assert_eq!(c.state(true).await?, before);
    c.cleared().await?;
    c.reused_leg().await?;
    let duplicate = c.duplicate_invoice(10406, false).await?;
    let changed = c.duplicate_invoice(10407, true).await?;
    let first = c.send(c.reversal(10408, 0), "POSTED").await?;
    c.positions(&[(1, 1, 0, 0), (122, 0, 22, 0)]).await?;
    c.debt(1).await?;
    let second = c.send(c.reversal(10409, 1), "POSTED").await?;
    c.restored().await?;
    let before = c.state(true).await?;
    let c = c.reopen().await?;
    for (flag, after, id, outcome) in [
        (false, 10406, duplicate, "DUPLICATE"),
        (true, 10407, changed, "QUARANTINED"),
    ] {
        c.replay(
            invoice_fact(&c.key, true, true, &c.refs, after, flag),
            &id,
            outcome,
        )
        .await?;
    }
    c.openings(true).await?;
    c.replay(c.reversal(10408, 0), &first, "POSTED").await?;
    c.replay(c.reversal(10409, 1), &second, "POSTED").await?;
    assert_eq!(c.state(true).await?, before);
    let restored = c.state(false).await?;
    c.send(c.reversal(10410, 0), "DUPLICATE").await?;
    c.send(c.reversal(10411, 1), "DUPLICATE").await?;
    c.send(c.allocation(10412, 0), "DUPLICATE").await?;
    c.send(c.allocation(10413, 1), "DUPLICATE").await?;
    assert_eq!(c.state(false).await?, restored);
    c.restored().await?;
    let bank = c.retry_refund(10414, 0).await?;
    c.positions(&[(1, 0, 0, 0), (122, 122, 22, 22)]).await?;
    let sbp = c.retry_refund(10415, 1).await?;
    c.refunded().await?;
    let before = c.state(true).await?;
    let c = c.reopen().await?;
    c.replay(c.refund(10414, 0), &bank, "POSTED").await?;
    c.replay(c.refund(10415, 1), &sbp, "POSTED").await?;
    assert_eq!(c.state(true).await?, before);
    let before = c.state(false).await?;
    c.send(c.refund(10416, 0), "DUPLICATE").await?;
    c.send(c.refund(10417, 1), "DUPLICATE").await?;
    assert_eq!(c.state(false).await?, before);
    c.refunded().await
}

#[tokio::test]
async fn restored_card_reclassifies_exactly_once() -> TestResult {
    let c = Clearing::shipped("card_correction").await?;
    c.allocate_zero().await?;
    c.send(c.allocation(10405, 1), "POSTED").await?;
    c.cleared().await?;
    c.send(c.reversal(10406, 0), "POSTED").await?;
    c.send(c.reversal(10407, 1), "POSTED").await?;
    c.restored().await?;
    let correction = |after: i64| {
        signed_fact(&c.key, after, 8, |f| {
            f["cursorSeq"] = json!((after + 1).to_string());
            f["originalFactRef"] = json!(c.refs[1]["sourceFactRef"]);
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
            f["money"]["amount"] = json!("1.22");
        })
    };
    let reference = source(&correction(10408));
    let receipt = c.send(correction(10408), "POSTED").await?;
    let replay = correction(10408);
    let duplicate = correction(10409);
    let before = c.state(true).await?;
    let c = c.reopen().await?;
    c.replay(replay, &receipt, "POSTED").await?;
    assert_eq!(c.state(true).await?, before);
    let before = c.state(false).await?;
    c.send(duplicate, "DUPLICATE").await?;
    assert_eq!(c.state(false).await?, before);
    c.positions(&[(1, 1, 0, 0), (122, 0, 22, 0)]).await?;
    let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql::RECLASSIFIED_SALE.replace('?', "$")))
        .bind(reference)
        .bind(
            c.refs[1]["sourceFactRef"]
                .as_str()
                .ok_or("card reference")?,
        )
        .bind(-122_i64)
        .bind(-22_i64)
        .fetch_one(&c.host.owner)
        .await?;
    assert_eq!(count, 1);
    c.db()
        .expect(
            "SELECT count(*)::text FROM ru_vat_sales_book WHERE corrects_row_id IS NOT NULL",
            &["1"],
        )
        .await
}
