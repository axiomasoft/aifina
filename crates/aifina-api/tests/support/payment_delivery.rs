//! Shared independent expectations at the bank and storage boundaries.
use super::bank_day::*;
use aifina_core::{OrgId, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::engines::bank::{
    proxyma::Proxyma, statement::SYNC, treasury_requests::SETTLE,
};
use aifina_testkit::{document_scenario::Call, vat_scenario::fixtures::BUYER_PARTY};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

pub(super) const CONN: &str = "pay_01J00000000000000000000052";
pub(super) const DEST: &str = "03100643000000018500";
pub(super) const AUTH: &str = "aifina.auth.ai_execution_forbidden";
pub(super) const KEY: &str = "unsigned-budget-instruction";
pub(super) const TABLES: [(&str, &str); 3] = [
    ("bnk_payment_order_58n", "bnk_account"),
    ("bnk_sync_job", "bnk_connection"),
    ("bnk_statement_tx", "bnk_account"),
];
pub(super) fn unique_columns(name: &str) -> Vec<&'static str> {
    let mut keys = super::bank_catalog::unique_columns(name);
    if name == "bnk_sync_job" {
        keys.push("org_id,request_key");
    }
    keys
}
pub(super) const CHECKS: [(&str, &str); 7] = [
    ("UPDATE bnk_payment_order_58n SET amount_minor=0", "23514"),
    (
        "UPDATE bnk_payment_order_58n SET payer_kpp_102=NULL",
        "23514",
    ),
    (
        "UPDATE bnk_payment_order_58n SET payee_bic='０17003983'",
        "23514",
    ),
    (
        "UPDATE bnk_payment_order_58n SET account_id='pay_01J00000000000000000000099'",
        "23503",
    ),
    ("UPDATE bnk_sync_job SET state='SIGNED'", "23514"),
    (
        "UPDATE bnk_sync_job SET connection_id='pay_01J00000000000000000000099'",
        "23503",
    ),
    (
        "UPDATE bnk_statement_tx SET import_id='pay_01J00000000000000000000099'",
        "23503",
    ),
];

pub(super) fn inputs(org: &OrgId, pg: bool) -> Check<(String, Call)> {
    let (mut sql, install, _) = seed(org, pg)?;
    sql.push_str(&format!("
    INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
      VALUES('{org}','dir_01J00000000000000000000001',1,'Main','main',TRUE,'/');
    INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
      VALUES('{org}','art_01J00000000000000000000001',1,'Rent','rent',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100');
    INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
      VALUES('{org}','lim_01J00000000000000000000001','RUB',1500000,1250050,0,'SIGNAL');
    INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
      VALUES('{org}','lim_01J00000000000000000000001','dir_01J00000000000000000000001','art_01J00000000000000000000001','2026-04');
    INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state)
      VALUES('{org}','{ENP}','lim_01J00000000000000000000001','{BANK}','{BUYER_PARTY}','usr_01J00000000000000000000001','{DEST}','RUB','2026-04-14',5,0,1250050,0,'APPROVED_IN_CALENDAR');"));
    Ok((sql, install))
}

pub(super) fn registry(root: &Path, org: &OrgId) -> Check<(PathBuf, Value)> {
    let path = root.join(org.as_str()).join(BUYER_PARTY);
    std::fs::create_dir_all(&path)?;
    let dest = json!({"account":DEST,"bic":"017003983"});
    Ok((
        path.join("2026-04-14.json"),
        json!({
            "orgId":org,"payeeId":BUYER_PARTY,"paymentDate":"2026-04-14","observedAtMs":1,
            "validUntilMs":4000000000000_i64,"accountBlocked":false,"redRisk":false,
            "npdStatus":"ACTIVE","activeInn":"7727406020","activeBic":"017003983","owned":dest,"registered":dest
        }),
    ))
}

pub(super) const AUDIT:&str="SELECT o.order_jcs,j.request_jcs,o.state,j.state,p.state,p.paid_minor,l.reserved_minor,l.consumed_minor,
    (SELECT count(*) FROM fin_journal_entry WHERE org_id=$1),
    (SELECT count(*) FROM bnk_sync_job WHERE org_id=$1 AND job_kind='DRAFT'),
    (SELECT count(*) FROM bnk_statement_tx WHERE org_id=$1),
    coalesce(o.external_draft_id,''),coalesce(o.bank_signoff_url,''),p.settled_rows_jcs
    FROM bnk_payment_order_58n o JOIN bnk_sync_job j ON j.org_id=o.org_id AND j.id=o.id
    JOIN trs_payment_request p ON p.org_id=o.org_id AND p.id=o.id
    JOIN trs_bdds_limit l ON l.org_id=p.org_id AND l.id=p.limit_id
    WHERE o.org_id=$1 AND o.id='pay_01J00000000000000000000042' AND o.amount_minor=1250050 AND o.currency_code='RUB'
    AND o.account_id='pay_01J00000000000000000000051' AND j.connection_id='pay_01J00000000000000000000052'";

pub(super) fn check_audit(
    values: Vec<String>,
    exported: bool,
    rows: i64,
    paid: Option<&str>,
) -> Check {
    let literal = r#"{"101":"01","102":"0","103":"770701001","104":"18201061201010000510","105":"0","106":"0","107":"0","108":"0","109":"0","15":"40102810445370000059","22":"0","24":"ЕНП","amount":{"currency":"RUB","minor":"1250050"},"documentDate":"2026-04-14","documentNumber":"42","kind":"BUDGET_ENP_58N","orderId":"pay_01J00000000000000000000042","payeeAccount20":"03100643000000018500","payeeBik9":"017003983","payeeInn":"7727406020","payeeName":"Казначейство России (ФНС России)","payerAccount20":"40702810200000000001","payerBic":"044525225","priority58n":5,"purpose":"ЕНП","vatCode":"NONE"}"#;
    assert_eq!(&values[..2], [literal, literal]);
    let (state, job, external, url) = if exported {
        (
            "EXPORTED_FOR_HUMAN_SIGN_IN_BANK",
            "DONE",
            "external-42",
            "https://bank.test/drafts/42",
        )
    } else {
        ("VALIDATED", "DISPATCHING", "", "")
    };
    assert_eq!(&values[2..4], [state, job]);
    let expected = if paid.is_some() {
        ["PAID", "1250050", "0", "1250050"]
    } else {
        ["APPROVED_IN_CALENDAR", "0", "1250050", "0"]
    };
    assert_eq!(&values[4..8], expected);
    assert_eq!(&values[8..13], ["2", "1", &rows.to_string(), external, url]);
    let allocation = paid.map_or_else(
        || json!({}),
        |id| json!({(id):{"minor":"1250050","currency":"RUB"}}),
    );
    assert_eq!(serde_json::from_str::<Value>(&values[13])?, allocation);
    Ok(())
}

pub(super) fn poll(key: &str) -> Call {
    Call::new(
        SYNC,
        key,
        json!({"connectionId":CONN,"account20":ACCOUNT,"period":{"start":"2026-04-14","end":"2026-04-14"}}),
    )
}

pub(super) fn settle(key: &str, id: &str) -> Call {
    Call::new(
        SETTLE,
        key,
        json!({"operation":"settle","id":ENP,"statementId":id}),
    )
}
pub(super) fn movement<'a>(rows: &'a Value, external: &str) -> Check<&'a str> {
    let mut matched = rows
        .as_array()
        .ok_or("statement rows")?
        .iter()
        .filter(|r| r["entry"]["externalEntryId"] == external);
    let row = matched.next().ok_or("missing debit")?;
    assert!(matched.next().is_none());
    assert_eq!(row["accountId"], BANK);
    assert_eq!(
        row["entry"]["amount"],
        json!({"minor":"1250050","currency":"RUB"})
    );
    assert_eq!(row["entry"]["isCredit"], false);
    assert_eq!(
        row["entry"]["status"],
        if external == "hold" {
            "PENDING_HOLD"
        } else {
            "POSTED_SETTLED"
        }
    );
    row["id"].as_str().ok_or("missing statement id".into())
}

#[derive(Default)]
pub(super) struct Gateway {
    pub(super) duplicate: std::sync::OnceLock<tokio::sync::Barrier>,
    pub(super) polls: std::sync::Mutex<Vec<String>>,
    pub(super) uploads: AtomicUsize,
    pub(super) accepted: AtomicUsize,
    pub(super) lookups: AtomicUsize,
    pub(super) lose_ack: std::sync::atomic::AtomicBool,
    pub(super) mismatch: std::sync::atomic::AtomicBool,
}
impl Gateway {
    pub(super) fn proxy(self: &Arc<Self>) -> Proxyma {
        Proxyma {
            egress: self.clone(),
            endpoint: "https://bank.test/drafts".into(),
            pin: "ab".repeat(32),
        }
    }
}

impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let error =
                || ProblemDetails::from_code("aifina.bank.upstream", "lost acknowledgement");
            let raw = r.body_bytes.as_deref().ok_or_else(error)?;
            let body: Value = serde_json::from_slice(raw).map_err(|_| error())?;
            if body["operation"] == "draft.upload" {
                self.uploads.fetch_add(1, SeqCst);
            }
            assert_eq!(raw, canonicalize_jcs_bytes(&body).map_err(|_| error())?);
            assert_eq!(r.target_uri, "https://bank.test/drafts");
            assert_eq!(r.tls_pin_sha256, Some("ab".repeat(32)));
            assert_eq!(body["connectionId"], CONN);
            assert_eq!(body["provider"], "tochka");
            let receipt = json!({"bankDraftId":"external-42","bankSignoffUrl":"https://bank.test/drafts/42","bankStatus":"CREATED","uploadedAtEpochSeconds":1776124800});
            let reply = if body["operation"] == "statement.fetch" {
                self.polls
                    .lock()
                    .map_err(|_| error())?
                    .push(r.headers["Idempotency-Key"].to_owned());
                let entries=["hold","unmatched","external-42"].map(|id|json!({"externalEntryId":id,"bookingDate":"2026-04-14","amount":{"minor":"1250050","currency":"RUB"},"isCredit":false,"counterpartyInn":"7727406020","counterpartyName":"Treasury","purpose":if id=="hold"{"pending"}else{"ЕНП"},"occurrenceSeq":0,"status":if id=="hold"{"PENDING_HOLD"}else{"POSTED_SETTLED"}}));
                json!({"account20":ACCOUNT,"period":{"start":"2026-04-14","end":"2026-04-14"},"entries":entries})
            } else if body["operation"] == "draft.status" && body["data"].get("fence").is_some() {
                self.lookups.fetch_add(1, SeqCst);
                assert_eq!(r.headers["Idempotency-Key"], format!("{ENP}-status-2"));
                assert!(body.get("secretRef").is_none());
                assert_eq!(
                    body["data"],
                    json!({"jobId":ENP,"orgId":r.org_id,"requestKey":ENP,"fence":2})
                );
                json!({"jobId":ENP,"orgId":r.org_id,"connectionId":CONN,"provider":"tochka",
                    "fence":2,"outcome":{"status":"draft","receipt":receipt}})
            } else {
                assert_eq!(r.headers["Idempotency-Key"], ENP);
                assert_eq!(body["data"]["orderId"], ENP);
                if body["operation"] == "draft.status" {
                    self.lookups.fetch_add(1, SeqCst);
                    if let Some(b) = self.duplicate.get() {
                        b.wait().await;
                    }
                    assert_eq!(body["data"], json!({"orderId":ENP}));
                    json!({"orderId":if self.mismatch.load(SeqCst){"pay_01J00000000000000000000044"}else{ENP},"connectionId":CONN,"receipt":receipt})
                } else {
                    assert_eq!(body["operation"], "draft.upload");
                    assert!(r.enforce_draft_only_payload_guard);
                    let data = &body["data"];
                    assert_eq!(data["amount"], json!({"minor":"1250050","currency":"RUB"}));
                    assert_eq!(data["status"], "for-sign");
                    assert_eq!(data["payeeAccount20"], DEST);
                    assert_eq!(data["102"], "0");
                    for key in [
                        "autoExecute",
                        "signature",
                        "humanProofToken",
                        "approvalIssuedAt",
                    ] {
                        assert!(data.get(key).is_none());
                    }
                    self.accepted.fetch_add(1, SeqCst);
                    if self.lose_ack.load(SeqCst) {
                        return Err(error());
                    }
                    receipt
                }
            };
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&reply).map_err(|_| error())?,
            })
        })
    }
}
