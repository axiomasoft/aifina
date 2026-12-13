//! Shared clock and independent gateway journal. Only the store is restored during PITR.
use super::bank_lease::{CONN, Check};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::BoxFuture;
use aifina_treasury::sync_worker::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI64, AtomicUsize, Ordering::SeqCst},
};
use tokio::{
    sync::{Barrier, Notify},
    task::JoinSet,
};

#[path = "job_recovery.rs"]
mod jobs;

pub(super) const RECOVERED: &str = "SELECT count(*) FROM bnk_sync_job j JOIN bnk_sbp_qr q
 ON j.org_id=q.org_id AND j.id=q.id WHERE j.org_id=$1 AND j.id=$2
 AND j.request_key='metadata-contract-refresh' AND j.state='DONE' AND j.dispatch_fence=5 AND j.dispatch_until_ms=360000
 AND q.qrc_id='Q18' AND q.payload_url='https://qr.nspk.ru/Q18' AND q.amount_minor=215 AND q.currency_code='USD'
 AND q.expires_at_ms=900000 AND q.account_id='pay_01J00000000000000000000053'";

pub(super) const KEY: &str = "metadata-contract-refresh";
const S1: &str = "sec_01J00000000000000000000001";
const S2: &str = "sec_01J00000000000000000000002";
const S3: &str = "sec_01J00000000000000000000003";
const S4: &str = "sec_01J00000000000000000000004";
const S5: &str = "sec_01J00000000000000000000005";
const S6: &str = "sec_01J00000000000000000000006";

// An inner join also verifies that the pending owner is the actual queued job.
pub(super) const STATE: &str = "SELECT c.token_generation,c.fencing_token_seq,c.refresh_pending,
 coalesce(c.refresh_lease_until_ms,0),c.expires_at_ms,c.proxyma_secret_ref,p.next_ms
 FROM bnk_connection c JOIN bnk_sync_job j ON j.org_id=c.org_id AND j.connection_id=c.id
 JOIN bnk_provider_quota p ON p.org_id=c.org_id AND p.provider_code=c.provider_code
 WHERE c.org_id=$1 AND j.id=$2 AND j.request_key='metadata-contract-refresh' AND j.state='QUEUED'
 AND ((c.refresh_pending=1 AND c.refresh_job_id=j.id) OR
 (c.refresh_pending=0 AND c.refresh_job_id IS NULL AND c.refresh_lease_until_ms IS NULL))";
pub(super) type State = (i64, i64, i64, i64, i64, String, i64);
pub(super) fn pending() -> State {
    (11, 19, 1, 195000, 300000, S5.into(), 180200)
}

#[derive(Default)]
struct Pause {
    arrived: Notify,
    release: Notify,
}
impl Pause {
    async fn wait(&self) {
        self.arrived.notify_one();
        self.release.notified().await;
    }
}

#[derive(Default)]
pub(super) struct Gateway {
    clock: AtomicI64,
    attempts: AtomicUsize,
    rotations: Mutex<Vec<(u64, Rotation)>>,
    lookups: AtomicUsize,
    exchange: Pause,
    lookup: Pause,
    dispatched: Mutex<Option<Box<Reservation>>>,
    qr: Mutex<Option<Box<Reservation>>>,
    job: String,
}
fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.upstream", "unconfirmed exchange").with_status(502)
}
impl Gateway {
    fn counts(&self, expected: (usize, usize, usize)) {
        assert_eq!(
            (
                self.attempts.load(SeqCst),
                self.rotations.lock().expect("journal").len(),
                self.lookups.load(SeqCst)
            ),
            expected
        );
    }
    fn confirmed(&self, generation: u64) -> RefreshOutcome {
        let entries = self.rotations.lock().expect("journal");
        let (_, rotation) = entries
            .iter()
            .find(|r| r.0 == generation)
            .expect("recorded rotation");
        RefreshOutcome::Confirmed(rotation.clone())
    }
    fn status(&self, ctx: &TenantCtx, w: &Reservation, outcome: RefreshOutcome) -> Reply {
        Reply::Status(RefreshStatus {
            org_id: ctx.org_id.to_owned(),
            provider: "tochka".into(),
            connection_id: CONN.parse().expect("connection"),
            job_id: self.job.parse().expect("job"),
            generation: w.lease.expected_generation,
            fence: w.lease.fencing_token_seq,
            outcome,
        })
    }
    fn record(&self, generation: u64, secret: &str, expires_at_ms: i64) -> Rotation {
        let r = Rotation {
            new_secret_ref: secret.to_owned().try_into().expect("opaque id"),
            expires_at_ms,
        };
        let mut entries = self.rotations.lock().expect("journal");
        assert!(
            entries.iter().all(|(g, _)| *g != generation),
            "single-use generation repeated"
        );
        entries.push((generation, r.clone()));
        r
    }
}
impl BankTransport for Gateway {
    fn exchange<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        w: &'a Reservation,
        now: i64,
    ) -> BoxFuture<'a, Result<Reply, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(w.job.as_str(), self.job);
            assert_eq!(
                (w.provider.as_str(), w.connection.as_str()),
                ("tochka", CONN)
            );
            let g = w.lease.expected_generation;
            let f = w.lease.fencing_token_seq;
            let credential = w.credential.as_str();
            match w.operation {
                Operation::Qr(_) => {
                    assert_eq!((now, g, f, credential), (1000, 7, 9, S1));
                    self.qr.lock().expect("QR").replace(Box::new(w.clone()));
                    self.clock.store(1200, SeqCst);
                    Ok(Reply::Unauthorized)
                }
                Operation::Refresh => {
                    let i = self.attempts.fetch_add(1, SeqCst);
                    let (at, generation, fence, old, new, expiry) = [
                        (1200, 7, 10, S1, S2, 150000),
                        (30000, 8, 11, S2, S3, 200000),
                        (80001, 9, 13, S3, S4, 230000),
                        (110000, 10, 15, S4, S5, 300000),
                        (140200, 10, 18, S4, S5, 300000),
                        (180000, 11, 19, S5, S6, 900000),
                    ][i];
                    assert_eq!((now, g, f, credential), (at, generation, fence, old));
                    // Attempt four never reached the provider.
                    if i == 3 {
                        return Err(unavailable());
                    }
                    let r = self.record(g, new, expiry);
                    // Attempt six rotated the credential but lost the reply.
                    if i == 5 {
                        return Err(unavailable());
                    }
                    if i == 1 || i == 2 {
                        self.dispatched
                            .lock()
                            .expect("reservation")
                            .replace(Box::new(w.clone()));
                        self.exchange.wait().await;
                    }
                    Ok(Reply::Rotated(r))
                }
                Operation::RefreshStatus => {
                    self.lookups.fetch_add(1, SeqCst);
                    let outcome = match (now, g, f) {
                        (45000, 8, 12) | (95002, 9, 14) => {
                            self.lookup.wait().await;
                            self.confirmed(g)
                        }
                        (125000, 10, 16) => RefreshOutcome::Unused { fenced_through: 14 },
                        (140000, 10, 17) => RefreshOutcome::Unused { fenced_through: 16 },
                        (195000, 11, 20) | (225000, 11, 22) => RefreshOutcome::Unknown,
                        (240000, 11, 23) | (210000, 11, 21) => self.confirmed(g),
                        _ => return Err(unavailable()),
                    };
                    Ok(self.status(ctx, w, outcome))
                }
                _ => Err(unavailable()),
            }
        })
    }
}
type Store = Arc<dyn BankWorkStore>;
type Workers = JoinSet<Result<Progress, ProblemDetails>>;

async fn race(
    store: Store,
    c: &TenantCtx,
    gateway: Arc<Gateway>,
    start: i64,
    deadline: i64,
    before: bool,
) -> Check {
    gateway.clock.store(start, SeqCst);
    let mut tasks = Workers::new();
    let barrier = Arc::new(Barrier::new(16));
    for _ in 0..16 {
        let (b, s, g, c) = (barrier.clone(), store.clone(), gateway.clone(), c.clone());
        tasks.spawn(async move {
            b.wait().await;
            process_with_clock(s.as_ref(), g.as_ref(), &c, KEY, || g.clock.load(SeqCst)).await
        });
    }
    gateway.exchange.arrived.notified().await;
    for _ in 1..16 {
        assert!(matches!(
            tasks.join_next().await.ok_or("worker")???,
            Progress::Idle
        ));
    }
    let current = gateway
        .dispatched
        .lock()
        .expect("reservation")
        .take()
        .ok_or("dispatch")?;
    for delta in [-1_i64, 1] {
        let mut other = current.clone();
        other.lease.expected_generation = other
            .lease
            .expected_generation
            .checked_add_signed(delta)
            .ok_or("generation")?;
        let reply = Reply::Rotated(Rotation {
            new_secret_ref: S6.to_owned().try_into()?,
            expires_at_ms: 999000,
        });
        assert!(matches!(
            store
                .apply(c, Transition::Complete(other, reply), start + 500)
                .await?,
            Progress::Idle
        ));
    }
    // Both probes are beyond the provider quota, the latter exactly one ms before expiry.
    for now in [start + 500, start + 14999] {
        assert!(matches!(
            process(store.as_ref(), gateway.as_ref(), c, KEY, now).await?,
            Progress::Idle
        ));
    }
    gateway.clock.store(deadline, SeqCst);
    let (s, g, ctx) = (store.clone(), gateway.clone(), c.clone());
    let successor =
        tokio::spawn(async move { process(s.as_ref(), g.as_ref(), &ctx, KEY, deadline).await });
    gateway.lookup.arrived.notified().await;
    let delayed = async {
        gateway.exchange.release.notify_one();
        assert!(matches!(
            tasks.join_next().await.ok_or("ack")???,
            Progress::Idle
        ));
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let commit = async {
        gateway.lookup.release.notify_one();
        assert!(matches!(successor.await??, Progress::Applied));
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    if before {
        delayed.await?;
        commit.await?;
    } else {
        commit.await?;
        delayed.await?;
    }
    assert!(matches!(
        store.apply(c, Transition::Admit(current), deadline).await?,
        Progress::Idle
    ));
    Ok(())
}

pub(super) async fn exercise(
    store: Store,
    c: &TenantCtx,
    job: &str,
    state: impl AsyncFn() -> Check<State>,
) -> Check<Arc<Gateway>> {
    let gateway = Arc::new(Gateway {
        job: job.into(),
        clock: AtomicI64::new(1000),
        ..Default::default()
    });
    let g = gateway.as_ref();
    let s = store.as_ref();
    // 120001 ms -> QR, current 401 -> refresh, then a late duplicate 401.
    assert!(matches!(
        process_with_clock(s, g, c, KEY, || g.clock.load(SeqCst)).await?,
        Progress::Applied
    ));
    let qr = g.qr.lock().expect("QR").take().ok_or("missing QR")?;
    assert!(matches!(
        s.apply(c, Transition::Complete(qr, Reply::Unauthorized), 1600)
            .await?,
        Progress::Idle
    ));
    assert_eq!(state().await?, (8, 10, 0, 0, 150000, S2.into(), 1400));
    for (start, deadline, before, expected, counts) in [
        (
            30000,
            45000,
            true,
            (9, 12, 0, 0, 200000, S3.into(), 45200),
            (2, 2, 1),
        ),
        (
            80001,
            95002,
            false,
            (10, 14, 0, 0, 230000, S4.into(), 95202),
            (3, 3, 2),
        ),
    ] {
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            race(store.clone(), c, gateway.clone(), start, deadline, before),
        )
        .await??;
        assert_eq!(state().await?, expected);
        g.counts(counts);
    }
    for (now, expected) in [
        (110000, (10, 15, 1, 125000, 230000, S4.into(), 110200)),
        (180000, pending()),
    ] {
        let error = process(s, g, c, KEY, now)
            .await
            .err()
            .ok_or("missing lost response")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (502, "aifina.bank.upstream")
        );
        assert_eq!(state().await?, expected);
        if now == 110000 {
            assert!(matches!(
                process(s, g, c, KEY, 125000).await?,
                Progress::Idle
            ));
            assert_eq!(
                state().await?,
                (10, 16, 1, 140000, 230000, S4.into(), 125200)
            );
            assert!(matches!(
                process(s, g, c, KEY, 140000).await?,
                Progress::Applied
            ));
            assert_eq!(state().await?, (10, 17, 0, 0, 0, S4.into(), 140200));
            assert!(matches!(
                process(s, g, c, KEY, 140200).await?,
                Progress::Applied
            ));
            assert_eq!(state().await?, (11, 18, 0, 0, 300000, S5.into(), 140400));
        }
    }
    g.counts((6, 5, 4));
    Ok(gateway)
}

pub(super) async fn restarted(
    s: &dyn BankWorkStore,
    c: &TenantCtx,
    g: &Gateway,
) -> Check<Box<Reservation>> {
    assert!(matches!(
        process(s, g, c, KEY, 195000).await?,
        Progress::Idle
    ));
    g.counts((6, 5, 5));
    let Progress::Ready(w) = s.apply(c, Transition::Claim(KEY.into()), 210000).await? else {
        return Err("no recovery".into());
    };
    assert!(matches!(w.operation, Operation::RefreshStatus));
    assert_eq!(
        (w.lease.expected_generation, w.lease.fencing_token_seq),
        (11, 21)
    );
    Ok(w)
}

pub(super) async fn fenced(
    old: &dyn BankWorkStore,
    c: &TenantCtx,
    g: &Gateway,
    w: Box<Reservation>,
    expected: (u16, &str),
) -> Check {
    let reply = g.status(c, &w, g.confirmed(11));
    for step in [
        Transition::Admit(w.clone()),
        Transition::Complete(w, reply),
        Transition::Claim(KEY.into()),
    ] {
        let e = old.apply(c, step, 210001).await.err().ok_or("old writer")?;
        assert_eq!((e.status, e.code.as_str()), expected, "{e}");
    }
    g.counts((6, 5, 5));
    Ok(())
}

pub(super) async fn reconcile(
    s: &dyn BankWorkStore,
    c: &TenantCtx,
    g: &Gateway,
    restored: bool,
    state: impl AsyncFn() -> Check<State>,
) -> Check {
    let (at, until, final_state, counts) = if restored {
        assert_eq!(state().await?, pending());
        (
            195000,
            (11, 20, 1, 210000, 300000, S5.into(), 195200),
            (12, 21, 0, 0, 900000, S6.into(), 210200),
            (6, 5, 9),
        )
    } else {
        (
            225000,
            (11, 22, 1, 240000, 300000, S5.into(), 225200),
            (12, 23, 0, 0, 900000, S6.into(), 240200),
            (6, 5, 7),
        )
    };
    for now in [at, at + 14999] {
        sweep(s, g, c, &mut None, || now).await?;
    }
    assert_eq!(state().await?, until);
    sweep(s, g, c, &mut None, || at + 15000).await?;
    assert_eq!(state().await?, final_state);
    g.counts(counts);
    jobs::run(s, c, &g.job).await
}
