//! Signed receivable adjustments and revenue recognition through the licensed runtime.
#![forbid(unsafe_code)]
#[path = "support/finbridge_host.rs"]
mod finbridge_host;
pub mod support;
use support::metadata_database;
use support::metadata_database as database;
const DB: &str = "settle";
#[path = "receivable_adjustments/credit_recognition.rs"]
mod credit_recognition;
#[path = "receivable_adjustments/evidence.rs"]
mod evidence;
#[path = "receivable_adjustments/exposures.rs"]
mod exposures;
#[expect(
    dead_code,
    reason = "This suite only uses placement and licensed bus setup"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/signed_setup.rs"]
mod signed_setup;

use aifina_core::{
    ActorKind, CommandReceiptId, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_pg::{PgStoreError, PgTx2Hook, with_pg_tx_hook};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{
        Case, Database,
        facts::{change_identity, signed_fact, source},
        service, sql,
    },
    service::{INGEST, RECOGNIZE, REPLAY, Service},
};
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use tokio::{
    sync::Barrier,
    time::{Duration, timeout},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Outcome = Result<CommandReceipt, ProblemDetails>;
const STORAGE: &str = "aifina.finbridge.storage";

struct Scenario {
    host: Host,
    main: Arc<Service>,
    peer: Arc<Service>,
    pack: String,
    signed_at: i64,
}

fn fact(index: usize, after: i64, edit: impl FnOnce(&mut Value)) -> Value {
    signed_fact(&SigningKey::from_bytes(&[13; 32]), after, index, |f| {
        f["cursorSeq"] = json!((after + 1).to_string());
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
        edit(f);
    })
}

fn accepted(receipt: &CommandReceipt, expected: &str, cached: bool) {
    assert_eq!(receipt.status_code, 201);
    assert_eq!(receipt.data["outcome"], expected);
    assert_eq!(receipt.idempotency_replayed, cached);
}

fn refused(err: ProblemDetails, status: u16, code: &str, detail: &str) {
    let message = match err.detail.rsplit_once(" at line ") {
        Some((text, n)) if n.parse::<u32>().is_ok() => text,
        _ => &err.detail,
    };
    assert_eq!(
        (err.status, err.code.as_str(), message),
        (status, code, detail),
        "{err:?}"
    );
}

impl Scenario {
    async fn new(name: &'static str, case: Case) -> TestResult<Self> {
        let (host, pack, signed_at) = signed_setup::seed(name, case).await?;
        Self::bind(host, pack, signed_at, case == Case::Usn)
    }
    fn bind(host: Host, pack: String, signed_at: i64, simplified: bool) -> TestResult<Self> {
        let subscription = |subscriber: &str| -> TestResult<Arc<Service>> {
            let mut svc = service(&host.ctx, &SigningKey::from_bytes(&[13; 32]));
            let cfg = Arc::get_mut(&mut svc).ok_or("shared subscription")?;
            cfg.simplified_tax = simplified;
            cfg.source.subscriber_ref = subscriber.to_owned();
            Ok(svc)
        };
        Ok(Self {
            main: subscription("accounting")?,
            peer: subscription("secondary")?,
            host,
            pack,
            signed_at,
        })
    }
    fn db(&self) -> FixtureDb<'_> {
        FixtureDb::new(&self.host.owner, &self.host.ctx)
    }
    fn actor(&self) -> TenantCtx {
        TenantCtx {
            actor_kind: ActorKind::Service,
            correlation_id: CommandReceiptId::generate(),
            ..self.host.ctx.clone()
        }
    }
    async fn send(&self, key: &str, payload: Value) -> Outcome {
        self.main
            .dispatch(&self.host.bus, &self.actor(), key, payload)
            .await
    }
    async fn other(&self, payload: Value) -> Outcome {
        self.peer
            .dispatch(&self.host.bus, &self.actor(), INGEST, payload)
            .await
    }
    async fn post(&self, payload: Value) -> TestResult<CommandReceipt> {
        let r = self.send(INGEST, payload).await?;
        accepted(&r, "POSTED", false);
        Ok(r)
    }
    async fn owner(&self, key: &str, payload: Value) -> Outcome {
        let ctx = TenantCtx {
            active_role_id: "owner".into(),
            correlation_id: CommandReceiptId::generate(),
            ..self.host.ctx.clone()
        };
        let idempotency_key = jcs_sha256_hex(&(key, &payload))
            .map_err(|e| ProblemDetails::from_code(STORAGE, e.to_string()))?;
        self.host
            .bus
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: key.into(),
                    idempotency_key,
                    payload,
                },
            )
            .await
    }

    async fn reopen(self) -> TestResult<Self> {
        let state = self.state().await?;
        let host = signed_setup::licensed(self.host.reopen().await?)?;
        let next = Self::bind(host, self.pack, self.signed_at, self.main.simplified_tax)?;
        assert_eq!(next.state().await?, state);
        Ok(next)
    }
    async fn cached(
        &self,
        key: &str,
        payload: Value,
        receipt: &CommandReceipt,
        expected: &str,
    ) -> TestResult {
        let before = self.state().await?;
        let replay = self.send(key, payload).await?;
        accepted(&replay, expected, true);
        assert_eq!(replay.cmd_receipt_id, receipt.cmd_receipt_id);
        assert_eq!(self.state().await?, before);
        Ok(())
    }

    async fn rollback(&self, key: &str, payload: Value) -> TestResult {
        self.interrupt(
            key,
            payload,
            "UPDATE ON finbridge_stream",
            "RAISE EXCEPTION 'stop before progress'",
            "aifina.tax.storage_error",
            "error returned from database: stop before progress",
        )
        .await
    }
    async fn interrupt(
        &self,
        key: &str,
        payload: Value,
        point: &str,
        action: &str,
        code: &str,
        detail: &str,
    ) -> TestResult {
        let before = self.state().await?;
        self.db().execute(&format!(
            "CREATE FUNCTION stop_adjustment() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN {action}; RETURN NEW; END $$;
             CREATE TRIGGER stop_adjustment BEFORE {point} FOR EACH ROW EXECUTE FUNCTION stop_adjustment()"
        )).await?;
        let result = self.send(key, payload).await;
        self.db()
            .execute("DROP FUNCTION stop_adjustment() CASCADE")
            .await?;
        refused(
            result.err().ok_or("fault did not stop posting")?,
            500,
            code,
            detail,
        );
        assert_eq!(self.state().await?, before);
        Ok(())
    }

    // The first transaction holds its locks until PG confirms a distinct backend
    // is waiting on it. Keep the license clock stable across the two admissions.
    async fn race(
        &self,
        first: impl Future<Output = Outcome>,
        second: impl Future<Output = Outcome>,
    ) -> TestResult<(CommandReceipt, Outcome)> {
        let pinned = sqlx::query(
            "SELECT axioma.lic_advance_clock_or_tamper(scope_key,$1,$1,FALSE,NULL,NULL)
            FROM public.lic_scope_state WHERE account_id=$2",
        )
        .bind(jiff::Timestamp::now().as_second() + 120)
        .bind(self.host.ctx.tenant_id.as_str())
        .execute(&self.host.owner)
        .await?;
        assert_eq!(pinned.rows_affected(), 1);
        let gate = Arc::new(Barrier::new(2));
        let ready = Arc::clone(&gate);
        let hold: PgTx2Hook = Arc::new(move |tx| {
            let ready = Arc::clone(&ready);
            Box::pin(async move {
                ready.wait().await;
                loop {
                    let waiting:bool=sqlx::query_scalar(
                        "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND locktype='advisory'
                         AND pid<>pg_backend_pid() AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))")
                        .fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
                    if waiting {
                        return Ok(());
                    }
                    tokio::task::yield_now().await;
                }
            })
        });
        let peer = async {
            gate.wait().await;
            Ok::<_, ProblemDetails>(second.await)
        };
        Ok(timeout(Duration::from_secs(30), async {
            tokio::try_join!(with_pg_tx_hook(hold, first), peer)
        })
        .await??)
    }
}
