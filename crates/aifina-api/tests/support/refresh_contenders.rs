//! Generate a fresh schedule for each actual credential generation. No simulated lock or quota.
use super::{CONN, Check, Host, TenantCtx, schedule::RACE};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::proxyma::Proxyma;
use aifina_treasury::sync_worker::*;
use proptest::{
    prelude::*,
    strategy::ValueTree,
    test_runner::{Config, RngSeed, TestRunner},
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use tokio::{sync::Barrier, task::JoinSet};

const SEED: u64 = 0x5EED_1600_1000;
struct Journal {
    generation: i64,
    job: String,
    expiry: i64,
    refused: bool,
    refresh: AtomicUsize,
    unauthorized: AtomicUsize,
    lookups: AtomicUsize,
}

impl EgressPort for Journal {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body: Value =
                serde_json::from_slice(r.body_bytes.as_deref().expect("request")).expect("json");
            let data = &body["data"];
            let key = format!("{CONN}-refresh-{}", self.generation);
            let mut status_code = 200;
            assert_eq!(body["connectionId"], CONN);
            assert_eq!(body["provider"], "tochka");
            let secret = if self.generation % 2 == 1 {
                "sec_01J00000000000000000000002"
            } else {
                "sec_01J00000000000000000000001"
            };
            let rotation = json!({"newSecretRef":secret,"expiresAtMs":self.expiry});
            let response = match body["operation"].as_str() {
                Some("qr.register") => {
                    assert_eq!(r.headers["Idempotency-Key"], self.job);
                    self.unauthorized.fetch_add(1, SeqCst);
                    status_code = 401;
                    json!({})
                }
                Some("oauth.refresh") => {
                    assert_eq!(data["generation"], self.generation);
                    assert_eq!(data["jobId"], self.job);
                    assert_eq!(r.headers["Idempotency-Key"], key);
                    assert_eq!(self.refresh.fetch_add(1, SeqCst), 0, "duplicate refresh");
                    if self.refused {
                        status_code = 429;
                    }
                    rotation
                }
                Some("oauth.refresh.status") => {
                    assert_eq!(self.refresh.load(SeqCst), 1);
                    assert_eq!(data["exchangeKey"], key);
                    assert!(body.get("secretRef").is_none());
                    self.lookups.fetch_add(1, SeqCst);
                    let mut outcome = rotation;
                    outcome["status"] = "confirmed".into();
                    json!({"orgId":r.org_id,"connectionId":CONN,"jobId":self.job,
                           "generation":self.generation,"provider":"tochka","fence":data["fence"],"outcome":outcome})
                }
                _ => {
                    return Err(ProblemDetails::from_code(
                        "aifina.bank.upstream",
                        "unexpected request",
                    ));
                }
            };
            Ok(EgressResponse {
                status_code,
                headers: [("Retry-After".into(), "17".into())].into(),
                body_bytes: canonicalize_jcs_bytes(&response).expect("gateway"),
            })
        })
    }
}

async fn race(
    store: Arc<dyn BankWorkStore>,
    c: &TenantCtx,
    gateway: Arc<Proxyma>,
    start: i64,
    stride: i64,
) -> Check<(Box<Reservation>, Reply, i64)> {
    let gate = Arc::new(Barrier::new(16));
    let mut tasks = JoinSet::new();
    for i in 0..16 {
        let (s, c, b, g) = (store.clone(), c.to_owned(), gate.clone(), gateway.clone());
        tasks.spawn(async move {
            b.wait().await;
            let at = start + i * stride;
            match s
                .apply(&c, Transition::Claim(RACE.into()), at)
                .await
                .map_err(|e| e.to_string())?
            {
                Progress::Idle => Ok(None),
                Progress::Ready(w) => {
                    assert!(matches!(w.operation, Operation::Refresh));
                    let Progress::Ready(w) = s
                        .apply(&c, Transition::Admit(w), at)
                        .await
                        .map_err(|e| e.to_string())?
                    else {
                        return Err("admit".to_owned());
                    };
                    let reply = g.exchange(&c, &w, at).await.map_err(|e| e.to_string())?;
                    Ok(Some((w, reply, at)))
                }
                _ => Err("GCRA masked refresh exclusion".to_owned()),
            }
        });
    }
    let mut winners = Vec::new();
    while let Some(task) = tasks.join_next().await {
        winners.extend(task??);
    }
    assert_eq!(winners.len(), 1);
    winners.pop().ok_or_else(|| "no reservation".into())
}

pub(super) async fn matrix(h: &mut Host<'_>, c: &TenantCtx, job: &str) -> Check {
    let mut rng = TestRunner::new(Config {
        rng_seed: RngSeed::Fixed(SEED),
        ..Config::default()
    });
    let (restart, restore) = (10..400_i64, 500..990_i64)
        .new_tree(&mut rng)
        .map_err(|e| e.to_string())?
        .current();
    eprintln!("seed={SEED:#x}, restart={restart} restore={restore}");
    let mut counts = [0; 5];
    for i in 0..1000_i64 {
        // The previous rotation expires exactly 120s after this generation's reference time.
        let (unauthorized, stride, delay) = (any::<bool>(), 200..800_i64, 0..30000_i64)
            .new_tree(&mut rng)
            .map_err(|e| e.to_string())?
            .current();
        let start = 1_000_000 + i * 300_000;
        let generation = 7 + i;
        let journal = Arc::new(Journal {
            generation,
            job: job.into(),
            expiry: start + 420000,
            refused: i % 37 == 0 && i != restore,
            refresh: 0.into(),
            unauthorized: 0.into(),
            lookups: 0.into(),
        });
        let gateway = Arc::new(Proxyma {
            egress: journal.clone(),
            endpoint: "https://bank.test/oauth".into(),
            pin: "ab".repeat(32),
        });
        if unauthorized {
            let got = process(h.store.as_ref(), gateway.as_ref(), c, RACE, start - 200).await?;
            assert!(matches!(got,Progress::WaitUntil(t) if t==start));
        }
        let (w, reply, at) = race(h.store.clone(), c, gateway.clone(), start, stride).await?;
        assert_eq!(journal.refresh.load(SeqCst), 1);
        assert_eq!(journal.unauthorized.load(SeqCst), usize::from(unauthorized));
        // Observe the pending owner after the shared GCRA slot is free.
        let late = delay >= 15000 || i == restore || i == restart;
        if !journal.refused && i != restore && (late || delay >= 200) {
            let probe = if late { 14999 } else { 200 };
            assert!(matches!(
                process(h.store.as_ref(), gateway.as_ref(), c, RACE, at + probe).await?,
                Progress::Idle
            ));
        }
        if i == restart {
            h.restart(c).await?;
        }
        if i == restore {
            h.restore(c, w, reply, at).await?;
        } else {
            let now = if journal.refused {
                at
            } else if late {
                at + 15000
            } else {
                at + delay
            };
            let p = h
                .store
                .apply(c, Transition::Complete(w, reply), now)
                .await?;
            if journal.refused {
                assert!(matches!(p,Progress::WaitUntil(t) if t==at+17000));
                assert!(
                    matches!(process(h.store.as_ref(),gateway.as_ref(),c,RACE,at+16999).await?,Progress::WaitUntil(t) if t==at+17000)
                );
            } else if late {
                assert!(matches!(p, Progress::Idle));
            } else {
                assert!(matches!(p, Progress::Applied));
            }
        }
        if late || journal.refused {
            let due = if journal.refused { 17000 } else { 15000 };
            assert!(matches!(
                process(h.store.as_ref(), gateway.as_ref(), c, RACE, at + due).await?,
                Progress::Applied
            ));
        }
        let (actual, pending, expiry, credential) = h.state(c).await?;
        assert_eq!(
            (actual, pending, expiry),
            (8 + i, 0, 1_420_000 + i * 300_000)
        );
        assert_eq!(
            credential,
            [
                "sec_01J00000000000000000000002",
                "sec_01J00000000000000000000001"
            ][usize::try_from(i % 2)?]
        );
        let lookups = journal.lookups.load(SeqCst);
        assert_eq!(lookups, usize::from(late || journal.refused));
        counts[0] += 16;
        counts[1] += journal.refresh.load(SeqCst);
        counts[2] += lookups;
        counts[3] += journal.unauthorized.load(SeqCst);
        counts[4] += usize::from(journal.refused);
    }
    assert_eq!(counts[..2], [16000, 1000]);
    eprintln!(
        "seed={SEED:#x}, restart={restart} restore={restore}, contenders/refresh/status/401/429={counts:?}, generation=7..1007"
    );
    Ok(())
}
