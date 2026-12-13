//! Shared historical fixtures and literal gateway journal expectations.
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::{proxyma::Proxyma, storage::QR};
use aifina_testkit::document_scenario::Call;
use aifina_treasury::sync_worker::*;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const CONN: &str = "pay_01J00000000000000000000052";
pub(super) const ACCOUNT: &str = "pay_01J00000000000000000000053";
const SECRET: &str = "sec_01J00000000000000000000001";

pub(super) fn qr(tag: &str) -> Call {
    Call::new(
        QR,
        tag,
        json!({"accountId":ACCOUNT,"amount":{"minor":"215","currency":"USD"},
        "paymentPurpose":"Invoice 17","ttlSeconds":300}),
    )
}

pub(super) fn predecessor(pg: bool, pending: bool) -> String {
    let ddl = if pg {
        include_str!("../../../aifina-store-pg/sql/treasury/bank.sql")
    } else {
        include_str!("../../../aifina-store-sqlite/sql/treasury/bank.sql")
    };
    let mut connection = true;
    ddl.lines()
        .take_while(|line| !line.contains("bnk_sync_job"))
        .filter(|line| {
            if line.contains("bnk_account") {
                connection = false;
            }
            let name = line.split_whitespace().next().unwrap_or_default();
            !connection
                || (!matches!(name, "refresh_job_id" | "refresh_lease_until_ms")
                    && (pending
                        || !matches!(
                            name,
                            "igk_contract_id" | "refresh_pending" | "expires_at_ms"
                        )))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn parents(org: &str) -> String {
    format!("INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref,token_generation,fencing_token_seq)
    VALUES('{org}','{CONN}','tochka','{SECRET}',7,9);
    INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
    VALUES('{org}','{ACCOUNT}','{CONN}','40702810200000000002','044525225','USD');
    INSERT INTO bnk_sbp_qr(org_id,id,account_id,qrc_id,payload_url,amount_minor,currency_code,expires_at_ms)
    VALUES('{org}','pay_01J00000000000000000000054','{ACCOUNT}','Q17','https://qr.example/Q17',215,'USD',555555);")
}

pub(super) const HISTORY: &str =
    "SELECT c.token_generation,c.fencing_token_seq,c.refresh_pending,c.expires_at_ms
 FROM bnk_connection c JOIN bnk_account a ON a.org_id=c.org_id AND a.connection_id=c.id
 JOIN bnk_sbp_qr q ON q.org_id=a.org_id AND q.account_id=a.id
 WHERE c.org_id=$1 AND c.id='pay_01J00000000000000000000052' AND c.provider_code='tochka'
 AND c.proxyma_secret_ref='sec_01J00000000000000000000001'
 AND c.refresh_job_id IS NULL AND c.refresh_lease_until_ms IS NULL
 AND a.id='pay_01J00000000000000000000053' AND a.account_20='40702810200000000002'
 AND q.id='pay_01J00000000000000000000054' AND q.qrc_id='Q17' AND q.amount_minor=215
 AND q.currency_code='USD' AND q.expires_at_ms=555555";

pub(super) const BAD_STATE: [&str; 4] = [
    "UPDATE bnk_connection SET refresh_job_id='pay_01J00000000000000000000054'",
    "UPDATE bnk_connection SET refresh_lease_until_ms=15000",
    "UPDATE bnk_connection SET refresh_pending=0,refresh_job_id='pay_01J00000000000000000000054',refresh_lease_until_ms=15000",
    "UPDATE bnk_connection SET refresh_pending=1,refresh_job_id='pay_01J00000000000000000000054',refresh_lease_until_ms=0",
];

pub(super) const PENDING: &str = "SELECT count(*) FROM bnk_connection c JOIN bnk_sync_job j
 ON c.org_id=j.org_id AND c.refresh_job_id=j.id AND j.connection_id=c.id WHERE c.org_id=$1 AND
 j.request_key='metadata-contract-renew' AND j.state='QUEUED' AND c.refresh_pending=1
 AND c.token_generation=7 AND c.fencing_token_seq=10 AND c.refresh_lease_until_ms=16000
 AND c.proxyma_secret_ref='sec_01J00000000000000000000001'";
pub(super) const ROTATED: &str = "SELECT count(*) FROM bnk_connection WHERE org_id=$1
 AND refresh_pending=0 AND refresh_job_id IS NULL AND refresh_lease_until_ms IS NULL
 AND token_generation=8 AND fencing_token_seq=15 AND expires_at_ms=840000
 AND proxyma_secret_ref='sec_01J00000000000000000000002'";

struct Journal {
    store: Arc<dyn BankWorkStore>,
    ctx: TenantCtx,
    job: String,
    reopened: bool,
    calls: AtomicUsize,
}

fn fixture_error(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.invalid_request", detail).with_status(422)
}

impl EgressPort for Journal {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let index = self.calls.fetch_add(1, Ordering::SeqCst) + usize::from(self.reopened);
            let (now, fence) = [
                (1000, 10),
                (16000, 11),
                (31000, 12),
                (46000, 13),
                (61000, 14),
                (76000, 15),
            ][index];
            // Reenter the same writer and connection. A retained TX would block here.
            let step = Transition::Claim("metadata-contract-renew".into());
            let other = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                self.store.apply(&self.ctx, step, now),
            )
            .await
            .map_err(|_| fixture_error("writer held across egress"))??;
            assert!(matches!(other, Progress::Idle));
            let raw = r
                .body_bytes
                .as_deref()
                .ok_or_else(|| fixture_error("request"))?;
            let body: Value =
                serde_json::from_slice(raw).map_err(|_| fixture_error("gateway body"))?;
            assert_eq!(r.org_id, self.ctx.org_id);
            assert_eq!(r.connector_key, "tochka");
            assert_eq!(body["connectionId"], CONN);
            assert_eq!(body["provider"], "tochka");
            assert_eq!(body["data"]["jobId"], self.job);
            assert_eq!(body["data"]["orgId"], self.ctx.org_id.as_str());
            assert_eq!(body["data"]["generation"], 7);
            assert_eq!(body["data"]["fence"], fence);
            let key = "pay_01J00000000000000000000052-refresh-7";
            if index == 0 {
                assert_eq!(body["operation"], "oauth.refresh");
                assert_eq!(body["secretRef"], SECRET);
                assert_eq!(r.headers["Idempotency-Key"], key);
                return response(504, json!({}));
            }
            assert_eq!(body["operation"], "oauth.refresh.status");
            assert!(body.get("secretRef").is_none());
            assert_eq!(body["data"]["exchangeKey"], key);
            assert_eq!(
                r.headers["Idempotency-Key"],
                format!("{key}-status-{fence}")
            );
            let outcome = match index {
                1 => json!({"status":"unknown"}),
                4 => return response(501, json!({})),
                2 => json!({"status":"unused","fencedThrough":8}),
                _ => {
                    json!({"status":"confirmed","newSecretRef":"sec_01J00000000000000000000002","expiresAtMs":840000})
                }
            };
            response(
                200,
                json!({"orgId":self.ctx.org_id,"provider":"tochka","connectionId":CONN,
                "jobId":self.job,"generation":if index==3 {8} else {7},"fence":fence,"outcome":outcome}),
            )
        })
    }
}
fn response(status_code: u16, body: Value) -> Result<EgressResponse, ProblemDetails> {
    Ok(EgressResponse {
        status_code,
        headers: Default::default(),
        body_bytes: canonicalize_jcs_bytes(&body).map_err(|_| fixture_error("reply"))?,
    })
}

pub(super) async fn exercise(
    store: Arc<dyn BankWorkStore>,
    ctx: &TenantCtx,
    job: &str,
    reopened: bool,
) -> Check {
    let journal = Arc::new(Journal {
        store: store.clone(),
        ctx: ctx.clone(),
        job: job.into(),
        reopened,
        calls: AtomicUsize::new(0),
    });
    let gateway = Proxyma {
        egress: journal.clone(),
        endpoint: "https://bank.example/gateway".into(),
        pin: "a".repeat(64),
    };
    let run = |now| {
        process(
            store.as_ref(),
            &gateway,
            ctx,
            "metadata-contract-renew",
            now,
        )
    };
    if !reopened {
        let err = run(1000).await.err().ok_or("lost ACK")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (502, "aifina.bank.upstream")
        );
        assert_eq!(journal.calls.load(Ordering::SeqCst), 1);
    } else {
        for now in [15999, 16000, 31000, 46000] {
            assert!(matches!(run(now).await?, Progress::Idle));
        }
        let err = run(61000).await.err().ok_or("unsupported journal")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (502, "aifina.bank.upstream")
        );
        assert!(matches!(run(76000).await?, Progress::Applied));
        assert_eq!(journal.calls.load(Ordering::SeqCst), 5);
    }
    Ok(())
}
