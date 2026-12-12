use super::*;
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{PgStoreError, PgTx2Hook, with_pg_tx_hook};
use tokio::{
    sync::Barrier,
    time::{Duration, timeout},
};

const SECOND: &str = "EXISTS (SELECT FROM fin_posting_group g WHERE g.org_id=NEW.org_id
    AND g.source_document_id=NEW.source_document_id)";
const STORAGE: &str = "aifina.finbridge.storage";

// SQLx may append the server source position. Keep the entire diagnostic
// when the suffix is anything other than a line number.
fn diagnostic(err: &ProblemDetails) -> &str {
    match err.detail.rsplit_once(" at line ") {
        Some((message, line)) if line.parse::<u32>().is_ok() => message,
        _ => &err.detail,
    }
}

impl Capture {
    pub(super) async fn faults(&self) -> TestResult {
        let before = self.state().await?;
        for (table, predicate, code) in [
            ("fin_posting_group", SECOND, "aifina.ledger.storage_error"),
            ("finbridge_inbox_fact", "TRUE", "aifina.tax.storage_error"),
            ("finbridge_fact_posting_group",
                "EXISTS (SELECT FROM finbridge_fact_posting_group m WHERE m.org_id=NEW.org_id
                  AND m.source_fact_ref=NEW.source_fact_ref AND m.posting_group_id<>NEW.posting_group_id)",
                "aifina.tax.storage_error"),
            ("finbridge_posting_provenance",
                "EXISTS (SELECT FROM finbridge_inbox_fact f WHERE f.org_id=NEW.org_id
                  AND f.source_fact_ref=NEW.source_fact_ref AND f.posting_group_id<>NEW.posting_group_id)",
                "aifina.tax.storage_error"),
        ] {
            let message = format!("capture rollback at {table}");
            let err = self.interrupt(table,predicate,&format!("RAISE EXCEPTION '{message}'")).await?;
            assert_eq!((err.status,err.code.as_str()),(500,code),"{err:?}");
            assert_eq!(diagnostic(&err),format!("error returned from database: {message}"));
            self.receipts(&[]).await?;
            assert_eq!(self.state().await?,before,"{table}");
        }
        Ok(())
    }

    async fn interrupt(
        &self,
        table: &str,
        predicate: &str,
        action: &str,
    ) -> TestResult<ProblemDetails> {
        self.db().execute(&format!(
            "CREATE FUNCTION stop_capture() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN IF {predicate} THEN {action}; END IF; RETURN NEW; END $$;
             CREATE TRIGGER stop_capture BEFORE INSERT ON {table} FOR EACH ROW EXECUTE FUNCTION stop_capture()"
        )).await?;
        let result = self.ingest(self.expected.original()).await;
        self.db()
            .execute(&format!(
                "DROP TRIGGER stop_capture ON {table}; DROP FUNCTION stop_capture()"
            ))
            .await?;
        result
            .err()
            .ok_or_else(|| format!("{table} fault did not stop capture").into())
    }

    async fn close(&self, key: &str, epoch: i64) -> Result<CommandReceipt, ProblemDetails> {
        let ctx = TenantCtx {
            active_role_id: "owner".into(),
            correlation_id: CommandReceiptId::generate(),
            ..self.host.ctx.clone()
        };
        self.host.bus.dispatch(&ctx,CommandEnvelope {
            command_key: key.into(),
            idempotency_key: format!("{key}-{epoch}"),
            payload: json!({"bookCode":"RSBU","periodDate":"2026-04-30","expectedEpoch":epoch,"reason":"monthly close"}),
        }).await
    }

    async fn period(&self, expected: &str) -> TestResult {
        self.db()
            .expect(
                "SELECT lock_status||'/'||lock_epoch FROM fin_period_lock
            WHERE book_code='RSBU' AND period_id='2026-04'",
                &[expected],
            )
            .await
    }

    pub(super) async fn booking_race(&self) -> TestResult {
        let before = self.state().await?;
        let mut bank = self.write(&self.actor()).await?;
        let update = sqlx::query(
            "UPDATE bnk_statement_tx SET booking_date='2026-04-03'
            WHERE dedup_slot_key='capture' AND booking_date='2026-04-02'",
        )
        .execute(bank.conn())
        .await?;
        assert_eq!(update.rows_affected(), 1);
        let start = Barrier::new(2);
        let commit = async {
            start.wait().await;
            wait_for_peer(&mut bank, "transactionid").await?;
            bank.commit().await
        };
        let capture = async {
            start.wait().await;
            self.ingest(self.expected.original()).await
        };
        let (committed, result) = timeout(Duration::from_secs(45), async {
            tokio::join!(commit, capture)
        })
        .await?;
        committed?;
        let err = result.err().ok_or("accepted shifted bank date")?;
        assert_eq!(
            (err.status, err.code.as_str(), err.detail.as_str()),
            (
                422,
                "aifina.tax.invalid_context",
                "capture date, currency or policy pins differ"
            )
        );
        assert_eq!(self.state().await?, before);
        self.db()
            .execute(
                "UPDATE bnk_statement_tx SET booking_date='2026-04-02'
            WHERE dedup_slot_key='capture' AND booking_date='2026-04-03'",
            )
            .await?;
        Ok(())
    }
}

// Release the winner only once the server sees a distinct backend blocked by
// that very transaction. A successful join alone cannot prove contention.
async fn wait_for_peer(tx: &mut TenantTx<'_>, kind: &str) -> Result<(), PgStoreError> {
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND pid<>pg_backend_pid()
             AND locktype=$1 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        )
        .bind(kind)
        .fetch_one(tx.conn())
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        if waiting {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
}

type Outcome = Result<CommandReceipt, ProblemDetails>;
impl Capture {
    // Pre-advance the license clock anchor within the 300 s MonotonicClockGuard
    // tolerance so an incidental wall-clock tick does not make both sessions
    // serialize on `lic_clock_anchor` (`transactionid`, 2 s lock_timeout) before
    // the peer reaches the FinBridge/period advisory lock under test.
    async fn ordered(
        &self,
        first: impl Future<Output = Outcome>,
        second: impl Future<Output = Outcome>,
    ) -> TestResult<(CommandReceipt, Outcome)> {
        let hwm = jiff::Timestamp::now().as_second() + 120;
        let pinned = sqlx::query(
            "SELECT axioma.lic_advance_clock_or_tamper(scope_key,$1,$1,FALSE,NULL,NULL)
             FROM public.lic_scope_state WHERE account_id=$2",
        )
        .bind(hwm)
        .bind(self.host.ctx.tenant_id.as_str())
        .execute(&self.host.owner)
        .await?;
        assert_eq!(pinned.rows_affected(), 1);
        let start = Arc::new(Barrier::new(2));
        let ready = Arc::clone(&start);
        let hold: PgTx2Hook = Arc::new(move |tx| {
            let ready = Arc::clone(&ready);
            Box::pin(async move {
                ready.wait().await;
                timeout(Duration::from_secs(10), wait_for_peer(tx, "advisory"))
                    .await
                    .map_err(|_| {
                        PgStoreError::Backend("peer did not wait for advisory lock".into())
                    })?
            })
        });
        let second = async {
            start.wait().await;
            second.await
        };
        let (winner, peer) = timeout(Duration::from_secs(45), async {
            tokio::join!(with_pg_tx_hook(hold, first), second)
        })
        .await?;
        let winner =
            winner.map_err(|e| format!("holder {e:?}, peer error {:?}", peer.as_ref().err()))?;
        Ok((winner, peer))
    }
}

#[tokio::test]
async fn competing_signed_claims_have_one_effect() -> TestResult {
    let c = Capture::new("claims", Case::Usn, &SPLIT).await?;
    // Different transport revisions produce distinct command keys for the same prefix.
    let (posted, other) = c
        .ordered(
            c.ingest(SPLIT.original()),
            c.ingest(SPLIT.signed(0, "2027-01")),
        )
        .await?;
    assert_eq!(posted.data["outcome"], "POSTED");
    let err = other
        .err()
        .ok_or("second claimant advanced the same cursor")?;
    assert_eq!(
        (err.code.as_str(), err.detail.as_str()),
        (STORAGE, "stale delivered prefix")
    );
    c.receipts(&["COMPLETED/POSTED"]).await?;
    c.verify(&posted, false).await
}

const SOFT: &str = "ledger.period.soft_close";
const HARD: &str = "ledger.period.hard_close";

// A competing closer cannot change the epoch while the writer holds its shared
// lock. Inject the transition between groups on this clone to exercise the
// journal guard with an already stale plan, without granting UPDATE to runtime.
#[tokio::test]
async fn changed_epoch_after_cash_seal_unwinds_both_books() -> TestResult {
    let c = Capture::new("changed_epoch", Case::Usn, &SPLIT).await?;
    let before = c.state().await?;
    c.db().execute(
        "CREATE FUNCTION close_after_cash() RETURNS trigger LANGUAGE plpgsql
         SECURITY DEFINER SET search_path=pg_catalog,public,pg_temp AS $$
         BEGIN
           IF EXISTS (SELECT FROM fin_journal_entry j JOIN fin_entry_seal z
               ON z.org_id=j.org_id AND z.entry_id=j.id WHERE j.org_id=NEW.org_id
               AND j.document_id=NEW.source_document_id AND j.book_code='RSBU') THEN
             UPDATE fin_period_lock SET lock_status='SOFT_CLOSED',lock_epoch=2
               WHERE org_id=NEW.org_id AND book_code='RSBU' AND period_id='2026-04' AND lock_epoch=1;
             IF NOT FOUND THEN RAISE EXCEPTION 'missing original epoch'; END IF;
           END IF;
           RETURN NEW;
         END $$;
         ALTER FUNCTION close_after_cash() OWNER TO axioma_ledger_guard;
         CREATE TRIGGER close_after_cash BEFORE INSERT ON fin_posting_group
           FOR EACH ROW EXECUTE FUNCTION close_after_cash()"
    ).await?;
    let result = c.ingest(SPLIT.original()).await;
    c.db()
        .execute(
            "DROP TRIGGER close_after_cash ON fin_posting_group; DROP FUNCTION close_after_cash()",
        )
        .await?;
    let err = result.err().ok_or("posted VAT into changed period")?;
    assert_eq!(
        (err.status, err.code.as_str(), diagnostic(&err)),
        (
            409,
            "aifina.ledger.period_closed",
            "error returned from database: ERR_PERIOD_CLOSED"
        )
    );
    c.period("OPEN/1").await?;
    c.receipts(&[]).await?;
    assert_eq!(c.state().await?, before);
    Ok(())
}

#[tokio::test]
async fn closing_waits_for_the_complete_split_capture() -> TestResult {
    let c = Capture::new("capture_first", Case::Usn, &SPLIT).await?;
    let (posted, closed) = c
        .ordered(c.ingest(SPLIT.original()), c.close(SOFT, 1))
        .await?;
    closed?;
    c.period("SOFT_CLOSED/2").await?;
    c.verify(&posted, false).await?;
    let before = c.state().await?;
    let err = c.close(HARD, 1).await.err().ok_or("stale epoch accepted")?;
    assert_eq!(
        (err.status, err.code.as_str(), err.detail.as_str()),
        (
            409,
            "aifina.ledger.invalid_period_transition",
            "ERR_PERIOD_EPOCH"
        )
    );
    assert_eq!(c.state().await?, before);
    Ok(())
}

#[tokio::test]
async fn hard_close_wins_before_capture_admission() -> TestResult {
    let c = Capture::new("close_first", Case::Osno, &COMBINED).await?;
    c.close(SOFT, 1).await?;
    let before = c.accounting().await?;
    let (_, result) = c
        .ordered(c.close(HARD, 2), c.ingest(COMBINED.original()))
        .await?;
    c.period("HARD_CLOSED/3").await?;
    let err = result.err().ok_or("capture accepted after close")?;
    assert_eq!(
        (err.code.as_str(), err.detail.as_str()),
        (
            STORAGE,
            "invalid FinBridge accounting state: posting date outside admitted period"
        )
    );
    c.receipts(&[]).await?;
    assert_eq!(c.accounting().await?, before);
    assert_eq!(
        c.svc
            .inspect(&c.host.query, &c.actor(), json!({}))
            .await?
            .data,
        Value::Null
    );
    Ok(())
}
