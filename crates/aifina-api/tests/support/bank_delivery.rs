//! One pinned gateway script and independent persisted expectations for both hosts.
use super::{CONN, Check, Host, TenantCtx};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::proxyma::Proxyma;
use aifina_treasury::sync_worker::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

pub(super) const KEY: &str = "metadata-contract-refresh";
pub(super) const RACE: &str = "metadata-contract-contenders";
pub(super) const PROFILE: &str = "UPDATE bnk_connection SET provider_code=$2,expires_at_ms=1120000
 WHERE org_id=$1 AND id='pay_01J00000000000000000000052'";
pub(super) const TICKET: &str = "SELECT
 (SELECT count(*) FROM bnk_connection WHERE org_id=$1),
 (SELECT count(*) FROM bnk_account WHERE org_id=$1),
 (SELECT count(*) FROM bnk_sync_job WHERE org_id=$1),
 (SELECT count(*) FROM bnk_sbp_qr WHERE org_id=$1),
 (SELECT count(*) FROM bnk_provider_quota WHERE org_id=$1),
 (SELECT count(*) FROM bnk_sbp_qr q JOIN bnk_sync_job j ON j.org_id=q.org_id AND j.id=q.id
 WHERE q.org_id=$1 AND q.id=$2 AND j.state='DONE' AND j.dispatch_fence=2 AND j.job_kind='QR'
 AND j.request_key='metadata-contract-refresh' AND q.account_id='pay_01J00000000000000000000053'
 AND q.qrc_id='Q18' AND q.payload_url='https://qr.nspk.ru/Q18' AND q.amount_minor=215
 AND q.currency_code='USD' AND q.expires_at_ms=304000),
 (SELECT next_ms FROM bnk_provider_quota WHERE org_id=$1 AND provider_code='tochka')";
pub(super) const DUPLICATE: &str = "INSERT INTO bnk_sbp_qr(org_id,id,account_id,qrc_id,payload_url,amount_minor,currency_code,expires_at_ms)
 VALUES($1,'pay_01J00000000000000000000064','pay_01J00000000000000000000053','Q18','https://qr.nspk.ru/Q18',215,'USD',304000)";
pub(super) const FOREIGN_QUOTA: &str =
    "INSERT INTO bnk_provider_quota(org_id,id,provider_code,next_ms)
 VALUES($1,'pay_01J00000000000000000000065','tochka',9223372036854775807)";
pub(super) const ROTATION: &str =
    "SELECT token_generation,refresh_pending,expires_at_ms,proxyma_secret_ref
 FROM bnk_connection WHERE org_id=$1 AND id='pay_01J00000000000000000000052'
 AND refresh_job_id IS NULL AND refresh_lease_until_ms IS NULL";
pub(super) type State = (i64, i64, i64, String);

pub(super) struct Gateway {
    provider: &'static str,
    job: String,
    ticket: bool,
    calls: AtomicUsize,
    accepted: AtomicUsize,
}
impl Gateway {
    pub(super) fn new(provider: &'static str, job: &str, ticket: bool) -> Arc<Self> {
        Arc::new(Self {
            provider,
            job: job.into(),
            ticket,
            calls: AtomicUsize::new(0),
            accepted: AtomicUsize::new(0),
        })
    }
    pub(super) fn proxy(self: &Arc<Self>) -> Proxyma {
        Proxyma {
            egress: self.clone(),
            endpoint: "https://bank.test/connector".into(),
            pin: "ab".repeat(32),
        }
    }
    pub(super) fn counts(&self, calls: usize, accepted: usize) {
        assert_eq!(
            (self.calls.load(SeqCst), self.accepted.load(SeqCst)),
            (calls, accepted)
        );
    }
}
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let raw = r.body_bytes.as_deref().expect("bank request");
            let body: Value = serde_json::from_slice(raw).expect("json");
            assert_eq!(r.headers["Idempotency-Key"], self.job);
            assert_eq!(r.connector_key, self.provider);
            assert_eq!(r.tls_pin_sha256.as_deref(), Some("ab".repeat(32).as_str()));
            assert_eq!(body["operation"], "qr.register");
            assert_eq!(body["connectionId"], CONN);
            assert_eq!(body["provider"], self.provider);
            assert_eq!(
                body["data"],
                json!({"accountId":"pay_01J00000000000000000000053",
                "amount":{"currency":"USD","minor":"215"},"paymentPurpose":"Invoice 17","ttlSeconds":300})
            );
            let n = self.calls.fetch_add(1, SeqCst);
            if self.ticket {
                assert_eq!(body["dispatchFence"], [1, 2][n]);
            }
            if self.ticket && n == 1 {
                self.accepted.fetch_add(1, SeqCst);
                return Ok(EgressResponse {
                    status_code: 200,
                    headers: Default::default(),
                    body_bytes: canonicalize_jcs_bytes(
                        &json!({"qrcId":"Q18","payloadUrl":"https://qr.nspk.ru/Q18",
                    "amount":{"currency":"USD","minor":"215"},"expiresAtEpochSeconds":304}),
                    )
                    .expect("ticket"),
                });
            }
            let single = |value: &str| [("rEtRy-AfTeR".into(), value.into())].into();
            let headers = match n {
                0 if self.ticket => single("3"),
                0 => single("0"),
                1 => single(" 2 "),
                2 => single("Thu, 01 Jan 1970 00:00:20 GMT"),
                3 => single("-1"),
                4 => Default::default(),
                5 => [
                    ("Retry-After".into(), "1".into()),
                    ("retry-after".into(), "5".into()),
                ]
                .into(),
                _ => single("9223372036854775807"),
            };
            Ok(EgressResponse {
                status_code: 429,
                headers,
                body_bytes: vec![],
            })
        })
    }
}

pub(super) async fn refused(store: &dyn BankWorkStore, c: &TenantCtx, g: &Arc<Gateway>) -> Check {
    for now in [1000, 1001, 3999] {
        assert!(matches!(
            process(store, &g.proxy(), c, KEY, now).await?,
            Progress::WaitUntil(4000)
        ));
    }
    g.counts(1, 0);
    Ok(())
}
pub(super) async fn deliver(store: &dyn BankWorkStore, c: &TenantCtx, g: &Arc<Gateway>) -> Check {
    assert!(matches!(
        process(store, &g.proxy(), c, KEY, 3999).await?,
        Progress::WaitUntil(4000)
    ));
    assert!(matches!(
        process(store, &g.proxy(), c, KEY, 4000).await?,
        Progress::Applied
    ));
    assert!(matches!(
        process(store, &g.proxy(), c, KEY, 4001).await?,
        Progress::Idle
    ));
    g.counts(2, 1);
    Ok(())
}

pub(super) async fn quotas(h: &Host<'_>, c: &TenantCtx, job: &str) -> Check {
    // Each next profile starts while the previous provider is still cooling down.
    for (provider, slot, [bad, missing, duplicate, overflow]) in [
        ("alfa", 10200, [28001, 44001, 76001, 136001]),
        ("tbank", 11000, [80001, 140001, 200001, 260001]),
        ("modulbank", 10200, [80001, 140001, 200001, 260001]),
        ("sber_gost", 10200, [80001, 140001, 200001, 260001]),
        ("vtb_cbr_fapi", 10500, [80001, 140001, 200001, 260001]),
        ("tochka", 10200, [80001, 140001, 200001, 260001]),
    ] {
        h.profile(c, provider).await?;
        let g = Gateway::new(provider, job, false);
        let proxy = g.proxy();
        let run = |now| process(h.store.as_ref(), &proxy, c, RACE, now);
        for (now, deadline) in [
            (10000, slot),
            (slot - 1, slot),
            (slot, slot + 2000),
            (slot + 1999, slot + 2000),
            (slot + 2000, 20000),
            (19999, 20000),
            (20001, bad),
            (bad, missing),
            (missing, duplicate),
            (duplicate, overflow),
            (overflow - 1, overflow),
        ] {
            let Progress::WaitUntil(actual) = run(now).await? else {
                return Err("unthrottled QR".into());
            };
            assert_eq!(actual, deadline, "{provider} at {now}");
            if provider == "tbank" && now == 10000 {
                // P5.1 operation maxima. The shared bucket is stricter for reads and drafts.
                for (op, rps) in [
                    ("statement.fetch", 20),
                    ("draft.upload", 10),
                    ("payroll registry", 1),
                ] {
                    assert!((actual - now) * rps >= 1000, "{op}");
                }
            }
        }
        g.counts(7, 0);
    }
    Ok(())
}
