//! Signed capture through the licensed runtime, with independent ledger and register evidence.
#![forbid(unsafe_code)]
#[path = "support/finbridge_host.rs"]
mod finbridge_host;
pub mod support;
use support::metadata_database;
use support::metadata_database as database;
const DB: &str = "settle";
#[expect(
    dead_code,
    reason = "The licensed bus uses only placement and command helpers"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/signed_setup.rs"]
mod signed_setup;

#[path = "capture_atomicity/contention.rs"]
mod contention;
#[path = "capture_atomicity/evidence.rs"]
mod evidence;
#[path = "capture_atomicity/isolation.rs"]
mod isolation;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::CommandReceipt;
use aifina_store_pg::{TenantPrologueCtx, TenantTx, begin_write_tx};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{
        Case, Database,
        facts::{change_identity, delivery, source},
        service,
    },
    service::{INGEST, Service},
};
use aifina_testkit::finbridge::{AccountingSetup, SettlementSetup};
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use signed_setup::{SetupBus, licensed};
use std::{collections::BTreeMap, sync::Arc};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Expected {
    payment: &'static str,
    external: &'static str,
    number: &'static str,
    amount: &'static str,
    gross: i64,
    vat: i64,
    net: i64,
    ytd: i64,
    groups: usize,
    lines: usize,
    link: &'static str,
}
const CENT: Expected = Expected {
    payment: "pay_01JEF901A2B3C4D5E6F7G8H9J0",
    external: "9007199254741205",
    number: "FB-1",
    amount: "0.01",
    gross: 1,
    vat: 0,
    net: 1,
    ytd: 28_400_020_001,
    groups: 1,
    lines: 4,
    link: "cash",
};
const COMBINED: Expected = Expected {
    payment: "pay_01JEF901A2B3C4D5E6F7G8H9JB",
    external: "9007199254741214",
    number: "FB-ORD",
    amount: "73200.00",
    gross: 7_320_000,
    vat: 1_320_000,
    net: 6_000_000,
    ytd: 28_406_020_000,
    groups: 1,
    lines: 8,
    link: "combined",
};
const SPLIT: Expected = Expected {
    payment: "pay_01JEF901A2B3C4D5E6F7G8H9J9",
    external: "9007199254741211",
    number: "FB-MAX",
    amount: "9999999999999.99",
    gross: 999_999_999_999_999,
    vat: 180_327_868_852_459,
    net: 819_672_131_147_540,
    ytd: 819_700_531_167_540,
    groups: 2,
    lines: 8,
    link: "split",
};

fn signer() -> SigningKey {
    SigningKey::from_bytes(&[13; 32])
}

impl Expected {
    fn signed(&self, after: i64, revision: &str) -> Value {
        delivery(&signer(), after, |f| {
            change_identity(f, self.payment);
            f["externalLegalDocId"] = json!(self.external);
            f["money"]["amount"] = json!(self.amount);
            f["specRevision"] = json!(revision);
            f["cursorSeq"] = json!(if after == 0 { "10401" } else { "10402" });
        })
    }

    fn original(&self) -> Value {
        self.signed(0, "2026-12")
    }
}

struct Capture {
    host: Host,
    svc: Arc<Service>,
    expected: &'static Expected,
    pack: String,
    signed_at: i64,
    opening: BTreeMap<&'static str, usize>,
}

impl Capture {
    async fn new(name: &'static str, case: Case, expected: &'static Expected) -> TestResult<Self> {
        let (host, pack, signed_at) = signed_setup::seed(name, case).await?;
        let mut svc = service(&host.ctx, &signer());
        Arc::get_mut(&mut svc)
            .ok_or("shared fixture")?
            .simplified_tax = case == Case::Usn;
        // The simplified regime seeds earlier sealed journals. Measure only
        // new rows against the literal per-capture expectations.
        let mut opening = BTreeMap::new();
        let db = FixtureDb::new(&host.owner, &host.ctx);
        for table in [
            "fin_posting_group",
            "fin_journal_entry",
            "fin_entry_seal",
            "fin_journal_line",
            "fin_journal_corr_pair",
        ] {
            opening.insert(table, db.snapshot(table).await?.len());
        }
        Ok(Self {
            opening,
            host,
            svc,
            expected,
            pack,
            signed_at,
        })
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

    async fn ingest(&self, payload: Value) -> Result<CommandReceipt, ProblemDetails> {
        self.svc
            .dispatch(&self.host.bus, &self.actor(), INGEST, payload)
            .await
    }

    async fn write(&self, ctx: &TenantCtx) -> TestResult<TenantTx<'_>> {
        Ok(begin_write_tx(
            &self.host.runtime,
            &TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?,
        )
        .await?)
    }

    async fn reopen(mut self) -> TestResult<Self> {
        self.host = licensed(self.host.reopen().await?)?;
        Ok(self)
    }

    async fn receipts(&self, expected: &[&str]) -> TestResult {
        self.db()
            .expect(
                "SELECT status||'/'||(result_json::jsonb->>'outcome') FROM cmd_receipt
            WHERE command_type='finbridge.ingest' ORDER BY 1",
                expected,
            )
            .await
    }

    async fn history(self) -> TestResult {
        let posted = self.ingest(self.expected.original()).await?;
        assert!(!posted.idempotency_replayed);
        assert_eq!(posted.data["outcome"], "POSTED");
        self.receipts(&["COMPLETED/POSTED"]).await?;
        self.verify(&posted, false).await?;
        let before = self.accounting().await?;
        let next = SettlementSetup
            .install_rounding(
                &self.db(),
                &SetupBus(&self.host.bus),
                &self.host.ctx,
                self.signed_at,
                &self.pack,
                "HALF_EVEN",
            )
            .await?;
        let this = self.reopen().await?;
        let installs: Vec<String> = sqlx::query_scalar(
            "SELECT status FROM tax_pack_install WHERE content_sha256 IN ($1,$2) ORDER BY content_sha256=$2")
            .bind(&this.pack).bind(next).fetch_all(&this.host.owner).await?;
        assert_eq!(installs, ["SUPERSEDED", "ACTIVE"]);
        this.verify(&posted, false).await?;
        let replay = this.ingest(this.expected.original()).await?;
        assert!(replay.idempotency_replayed);
        assert_eq!(replay.cmd_receipt_id, posted.cmd_receipt_id);
        assert_eq!(replay.data["outcome"], "POSTED");
        this.receipts(&["COMPLETED/POSTED"]).await?;
        this.verify(&posted, false).await?;
        assert_eq!(this.accounting().await?, before);

        let new_delivery = this.ingest(this.expected.signed(10401, "2027-01")).await?;
        assert!(!new_delivery.idempotency_replayed);
        assert_ne!(new_delivery.cmd_receipt_id, posted.cmd_receipt_id);
        assert_eq!(new_delivery.data["outcome"], "DUPLICATE");
        this.receipts(&["COMPLETED/DUPLICATE", "COMPLETED/POSTED"])
            .await?;
        this.verify(&posted, true).await?;
        assert_eq!(this.accounting().await?, before);
        Ok(())
    }
}

#[tokio::test]
async fn taxable_cent_keeps_cash_only_history() -> TestResult {
    Capture::new("cent", Case::Osno, &CENT)
        .await?
        .history()
        .await
}

#[tokio::test]
async fn combined_entries_keep_their_primary_group() -> TestResult {
    Capture::new("combined", Case::Osno, &COMBINED)
        .await?
        .history()
        .await
}

#[tokio::test]
async fn split_entries_roll_back_and_replay_together() -> TestResult {
    let capture = Capture::new("split", Case::Osno, &SPLIT).await?;
    capture.faults().await?;
    capture.history().await
}

#[tokio::test]
async fn rounded_zero_cash_uses_the_locked_bank_date() -> TestResult {
    let capture = Capture::new("cent_income", Case::Usn, &CENT).await?;
    capture.booking_race().await?;
    capture.history().await
}

#[tokio::test]
async fn combined_cash_has_one_income_event() -> TestResult {
    Capture::new("combined_income", Case::Usn, &COMBINED)
        .await?
        .history()
        .await
}

#[tokio::test]
async fn split_income_and_threshold_are_atomic() -> TestResult {
    let capture = Capture::new("split_income", Case::Usn, &SPLIT).await?;
    capture.faults().await?;
    capture.history().await
}
