//! Shared PG/SQLite contract for concurrent NPD confirmation, one-time consumption and
//! recovery of EFS-1 after the provider accepted a container and the response was lost.

use crate::{
    document_scenario::Call,
    month_close_fixtures::{rub_json, valid_inn12, valid_snils},
    month_close_scenario::MonthCloseScenario,
};
use aifina_core::{OrgId, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

/// Emulates an authenticated provider receipt journal. It accepts a submission once, then
/// drops its HTTP response. Only the read-only lookup can retrieve the resulting receipt.
#[derive(Default)]
pub struct ReceiptJournal {
    npd_calls: AtomicUsize,
    deliveries: Mutex<BTreeMap<String, EgressResponse>>,
}

impl ReceiptJournal {
    /// Number of NPD verification requests that reached the provider.
    pub fn npd_calls(&self) -> usize {
        self.npd_calls.load(Ordering::Relaxed)
    }
}

fn unavailable(msg: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", msg).with_status(503)
}

fn response(body: Value) -> Result<EgressResponse, ProblemDetails> {
    Ok(EgressResponse {
        status_code: 200,
        headers: BTreeMap::new(),
        body_bytes: canonicalize_jcs_bytes(&body)
            .map_err(|_| unavailable("invalid fixture response"))?,
    })
}

impl EgressPort for ReceiptJournal {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            if r.connector_key == "fns_npd" {
                self.npd_calls.fetch_add(1, Ordering::Relaxed);
                let uuid = r
                    .target_uri
                    .rsplit('/')
                    .next()
                    .ok_or_else(|| unavailable("missing receipt UUID"))?;
                return response(
                    json!({"receiptUuid":uuid,"payeeInn":valid_inn12([7,7,0,7,0,8,3,8,9,3]),"issuedOn":"2026-04-10","amount":rub_json(50_000),"status":"VALID"}),
                );
            }
            let body: Value = serde_json::from_slice(r.body_bytes.as_deref().unwrap_or_default())
                .map_err(|_| unavailable("invalid submission"))?;
            let (key, ack) = if r.connector_key == "assistant" {
                assert_eq!(body["action"], "inference");
                assert_eq!(body["prompt"].as_object().map(|m| m.len()), Some(3));
                let key = body["operationKey"]
                    .as_str()
                    .ok_or_else(|| unavailable("missing operation key"))?;
                (
                    key.to_owned(),
                    response(
                        json!({"operationKey":key,"providerId":"receipt-1","text":"contact person@example.com","usage":[1,1,1,1001,21]}),
                    )?,
                )
            } else if r.connector_key == "SFR_SEDO" {
                assert_eq!(body["messageType"], "10110");
                assert_eq!(r.target_uri, "https://operator.test/inbox");
                let key = body["effectKey"]
                    .as_str()
                    .ok_or_else(|| unavailable("missing effect key"))?;
                assert!(!body["signature"].as_str().unwrap_or_default().is_empty());
                (
                    key.into(),
                    response(json!({"effectKey":key,"caseId":body["caseId"],"status":"RECEIVED"}))?,
                )
            } else {
                let event = body["efs1Id"]
                    .as_str()
                    .ok_or_else(|| unavailable("missing event ID"))?;
                (
                    format!("{}/{event}", r.org_id),
                    response(json!({"delivered":true,"deliveryReceiptId":format!("SFR-{event}")}))?,
                )
            };
            assert_eq!(r.headers.get("Idempotency-Key"), Some(&key));
            let prev = self
                .deliveries
                .lock()
                .map_err(|_| unavailable("fixture lock"))?
                .insert(format!("{}:{key}", r.org_id), ack);
            assert!(prev.is_none(), "repeated external submission");
            Err(unavailable(
                "provider accepted submission but acknowledgement was lost",
            ))
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .deliveries
                .lock()
                .map_err(|_| unavailable("fixture lock"))?
                .get(&format!("{org}:{key}"))
                .cloned())
        })
    }
}

/// Run the same payroll commands and competing idempotency keys through either normal command bus.
pub async fn exercise(
    scenario: &MonthCloseScenario,
    proof: Value,
    dispatch: impl AsyncFn(Call) -> Result<(String, bool), String>,
    query: impl AsyncFn(&str, Value) -> Result<Value, String>,
) -> Result<Call, String> {
    let submission = Call::new(
        "hr.efs1.submit_signed",
        "efs1-submit",
        json!({"efs1Id":scenario.first_efs1_id,"xmlVaulterRef":"sfr-vault-001","humanActorProof":proof}),
    );
    let second_key = |call: &Call| {
        let mut copy = call.clone();
        copy.idempotency.push_str("-other");
        copy
    };
    let other = second_key(&submission);
    let mut invalid = submission.clone();
    invalid.body["xmlVaulterRef"] = json!("tampered");
    assert!(dispatch(invalid).await.is_err());
    let (a, b) = futures_util::join!(dispatch(submission.clone()), dispatch(other.clone()));
    let (a, b) = (
        a.err().ok_or("lost response or contention expected")?,
        b.err().ok_or("lost response or contention expected")?,
    );
    // One claim reached SFR and lost its response, the competing key stopped before egress.
    assert_ne!(
        a.contains("acknowledgement was lost"),
        b.contains("acknowledgement was lost"),
        "{a}; {b}"
    );
    let outbox = query("hr.efs1.outbox", json!({})).await?;
    let events = outbox["events"].as_array().ok_or("missing EFS-1 events")?;
    assert!(
        events
            .iter()
            .any(|e| e["id"] == scenario.first_efs1_id && e["status"] == "DELIVERY_CLAIMED"),
        "{outbox}"
    );
    let winner = if a.contains("acknowledgement was lost") {
        submission
    } else {
        other
    };
    assert!(!dispatch(winner.clone()).await?.1);
    assert!(dispatch(winner).await?.1);

    dispatch(Call::new("hr.order.hire","payroll-hire-npd",json!({
        "signedEventId":"ORD-NPD-01","snilsRaw":valid_snils(987_654_321),"innRaw":valid_inn12([7,7,0,7,0,8,3,8,9,3]),
        "fullNamePii":"Npd Contractor","directionId":scenario.direction_id,"employmentKind":"NPD_SELF_EMPLOYED","fteFractionBps":0,"hiredOn":"2026-04-01"
    }))).await?;
    let list = query("hr.employment.list", json!({})).await?;
    let emp = list["employments"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .find(|e| e["employmentKind"] == "NPD_SELF_EMPLOYED")
        })
        .ok_or_else(|| format!("missing NPD employment: {list}"))?;
    let confirm = Call::new(
        "payroll.npd.confirm_receipt",
        "npd-conf",
        json!({"personId":emp["personId"],"receiptUuid":"fns-npd-42","expectedIssuedOn":"2026-04-10","expectedAmount":rub_json(50_000)}),
    );
    let other_confirmation = second_key(&confirm);
    let (a, b) = futures_util::join!(
        dispatch(confirm.clone()),
        dispatch(other_confirmation.clone())
    );
    let (a, b) = match (a, b) {
        (Ok(v), Err(e)) => ((v, confirm), e),
        (Err(e), Ok(v)) => ((v, other_confirmation), e),
        pair => {
            return Err(format!(
                "expected exactly one receipt confirmation: {pair:?}"
            ));
        }
    };
    assert!(b.contains("already confirmed"), "{b}");
    let ((confirmation_id, _), command) = a;
    assert!(dispatch(command.clone()).await?.1);
    let payout = Call::new(
        "payroll.run.post",
        "npd-pay",
        json!({
            "personId":emp["personId"],"employmentId":emp["id"],"inPeriodMonth":"2026-04","forPeriodMonth":"2026-04",
            "forStartDate":"2026-04-01","forEndDate":"2026-04-30","kind":"NPD_SELF_EMPLOYED_PAYOUT","currency":"RUB",
            "costAccountCode":"26","flatGross":rub_json(50_000),"npdConfirmationId":confirmation_id,"articleId":scenario.article_id,
            "partyId":scenario.party_id,"contractId":scenario.contract_id
        }),
    );
    let (a, b) = futures_util::join!(dispatch(payout.clone()), dispatch(second_key(&payout)));
    let failure = match (a, b) {
        (Ok(_), Err(e)) | (Err(e), Ok(_)) => e,
        pair => return Err(format!("expected exactly one payout: {pair:?}")),
    };
    assert!(
        failure.contains("ERR_NPD_RECEIPT_ALREADY_CONSUMED"),
        "{failure}"
    );
    Ok(command)
}
