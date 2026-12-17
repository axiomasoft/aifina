//! Included by both hosts to keep the testkit dependency graph free of store and runtime crates.
use super::Test;
use aifina_core::{CurrencyCode, OrgId, WireMoney, canonicalize_jcs_bytes, jcs_sha256_hex};
use aifina_ports::{CustodyHoldMode, FileCustodyPort};
pub(super) use aifina_store_sqlite::adapters::seller_reports::gateway::resume;
use aifina_store_sqlite::{
    engines::marketplaces::{Cabinet, Profile, Report, normalize_line},
    local_vault_cas_adapter::LocalVaultCasAdapter,
};
pub(super) use aifina_testkit::license::test_signing_key;
use aifina_testkit::{
    document_scenario::Call, journal_fixture::JournalFixture, seller_scenario::*,
};
use ed25519_dalek::Signer;
use serde_json::{Value, json};
use sha2::Digest;
use std::path::Path;
pub(super) fn connector_filter() -> Value {
    json!({"cabinetId":CAB,"externalReportId":"73"})
}
pub(super) async fn replay(step: impl AsyncFn(usize, Option<String>) -> Test<Value>) -> Test {
    assert!(step(0, None).await?.is_null());
    let mut previous = Value::Null;
    let mut next = None;
    for index in 1..=4 {
        let view = step(index, next.clone()).await?;
        let lines = view["lines"].as_array().ok_or("lines")?;
        assert_eq!(lines.len(), if index == 1 { 500 } else { 501 });
        assert_eq!(view["complete"], index >= 3);
        assert_eq!(view["pageAcknowledged"], index >= 2);
        assert_eq!(view["documentId"], id("doc", 14));
        if index == 2 {
            assert_eq!(view["nextCursor"], "501");
            next = serde_json::from_value(view["nextCursor"].clone())?;
            previous = view["lines"].clone();
        }
        if index >= 2 {
            assert_eq!(view["lines"], previous);
            assert_eq!(view["reconciliationDelta"], json!(money(0)));
        }
    }
    Ok(())
}
pub(super) const GET: &str = "sellers.report.get";
pub(super) const POST: &str = "sellers.report.post";
const PAYOUT: &str = "sellers.payout.reconcile";
const STAGE: &str = "sellers.report.stage";
pub(super) const INVALID: &str = "aifina.validation.invalid_payload";
pub(super) type Response = Result<(String, String, bool), (u16, String)>;
pub(super) fn accepted(r: Response) -> Test<(String, String)> {
    let (a, b, replay) = r.map_err(|e| format!("{e:?}"))?;
    assert!(!replay);
    Ok((a, b))
}
pub(super) fn denied(r: Response, status: u16, code: &str) -> Test {
    assert_eq!(
        r.err().ok_or("command accepted")?,
        (status, code.to_owned())
    );
    Ok(())
}
pub(super) fn select(i: usize) -> Value {
    json!({"cabinetId":CAB,"externalReportId":REPORTS[i].0})
}
fn money(n: i64) -> WireMoney {
    WireMoney::new(n, CurrencyCode::RUB)
}

pub(super) async fn install(
    send: impl AsyncFn(Call) -> Response,
    request: Value,
    usn: bool,
) -> Test<String> {
    accepted(send(Call::new("tax.install_pack", "install", request)).await)?;
    let preset = ["ru_osno_vat_22", "ru_usn_vat_5"][usize::from(usn)];
    // A live 100 µs CEL watchdog also measures host preemption. Retry only
    // this rolled-back setup command, with the same signed input and receipt key.
    let provision = Call::new(
        "tax.provision_filing_unit",
        "unit",
        json!({"packCode":"pack.ru.vat.2026","preset":preset,"period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}),
    );
    let mut result = send(provision.clone()).await;
    for _ in 0..2 {
        if !matches!(&result,Err((422,code)) if code=="aifina.tax.cel_dos_limit_exceeded") {
            break;
        }
        result = send(provision.clone()).await;
    }
    let (unit, _) = accepted(result)?;
    assert!(unit.starts_with("tax_"), "{unit}");
    Ok(unit)
}
#[tokio::test]
async fn interrupted_eligibility_reuses_the_provision_request() -> Test {
    let calls = std::cell::RefCell::new(Vec::new());
    let send = async |c: Call| {
        if c.key == "tax.provision_filing_unit" {
            calls.borrow_mut().push((c.idempotency, c.body));
            if calls.borrow().len() == 1 {
                return Err((422, "aifina.tax.cel_dos_limit_exceeded".into()));
            }
        }
        Ok((id("tax", 1), String::new(), false))
    };
    install(send, Value::Null, false).await?;
    let calls = calls.into_inner();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], calls[1]);
    Ok(())
}
fn rate(usn: bool) -> &'static str {
    if usn { "5/105" } else { "22/122" }
}
async fn stage(cas: &LocalVaultCasAdapter, org: &OrgId, i: usize, usn: bool) -> Test<Call> {
    let (name, day, total) = REPORTS[i];
    let start = if i == 0 { "2026-04-09" } else { day };
    let rc = rate(usn);
    let controls = json!({"forPay":money(total),"bankPayout":money(total)});
    let report: Report = serde_json::from_value(
        json!({"id":name,"dates":{"start":start,"end":day},"controls":controls}),
    )?;
    let cab = Cabinet {
        org: org.clone(),
        id: CAB.parse()?,
        profile: Profile::Wb,
        tls_pin: String::new(),
        next_at: 0,
        columns: Default::default(),
        operations: Default::default(),
    };
    let raw = if i == 0 {
        vec![
            json!({"operationType":"SALE","quantity":"1","forPay":"610000.00","buyerPaid":money(61000000),"vatRateCode":rc}),
            json!({"operationType":"SALE","quantity":"1","forPay":"122000.00","buyerPaid":money(12200000),"vatRateCode":rc,"buyerSegment":"B2B_UPD_KVO01","buyerTaxId":"7707083893","documentRef":"B-1"}),
            json!({"operationType":"SALE","quantity":"1","forPay":"244000.00","buyerPaid":money(24400000),"vatRateCode":rc,"buyerSegment":"EAEU_BUYOUT_MP","marketplaceBuyout":true,"notificationDate":day,"destinationCountry":"BY","documentRef":"B-2"}),
            json!({"operationType":"MP_REWARD_NEGATIVE_COMP","forPay":"61000.00","reward":money(-6100000)}),
            json!({"operationType":"LOGISTICS","forPay":"-183000.00","documentRef":"UPD-LOG","vatRateCode":"22/122"}),
            json!({"operationType":"PENALTY","forPay":"-5000.00"}),
        ]
    } else if i == 3 {
        vec![json!({"operationType":"COMMISSION","forPay":"-150000.00","reward":money(15000000)})]
    } else {
        vec![
            json!({"operationType":"MP_REWARD_NEGATIVE_COMP","forPay":"61000.00","reward":money(-6100000)}),
        ]
    };
    let mut identities = Vec::new();
    let mut lines = Vec::new();
    for (n, mut row) in raw.into_iter().enumerate() {
        let key = n.to_string();
        row["rrdId"] = json!(key);
        row["economicDate"] = json!(if row["operationType"] == "SALE" {
            start
        } else {
            day
        });
        if row["buyerSegment"].is_null() {
            row["buyerSegment"] = json!("B2C_KVO26");
        }
        if row["quantity"].is_null() {
            row["quantity"] = json!("0");
        }
        identities.push([name, "RUB", &key].map(str::to_string));
        lines.push(normalize_line(
            &cab,
            &report,
            &aifina_core::canonicalize_jcs_string(&row)?,
        )?);
    }
    let bytes = canonicalize_jcs_bytes(&(name, day, &controls, &lines))?;
    let digest = hex::encode(sha2::Sha256::digest(&bytes));
    let stored = cas
        .put_immutable_blob(org, &bytes, "application/json", &digest)
        .await?;
    assert_eq!(stored.sha256_hex, digest);
    let blob = &stored.blob_ref;
    let hold = cas
        .apply_retention_hold(org, blob, CustodyHoldMode::LegalHold, 2114380800)
        .await?;
    assert!(hold.locked_http_423);
    assert_eq!(cas.get_blob_stream(org, blob, None, None).await?, bytes);
    let body = json!({"cabinetId":CAB,"externalReportId":name,"controls":controls,"pageAcknowledged":true,"batchIndex":0,"cursor":"first","complete":true,"nextCursor":null,"custodySha256":digest,"custodyRef":stored.blob_ref,"lines":lines,
    "verifiedSource":{"documentId":id("doc",10+i),"period":report.dates,"payoutDueOn":day,"identities":identities,"custodySha256":digest}});
    signed_page(org, body)
}
fn signed_page(org: &OrgId, mut body: Value) -> Test<Call> {
    let source = (
        org,
        CAB,
        &body["externalReportId"],
        &body["cursor"],
        &body["custodySha256"],
    );
    let idempotency = jcs_sha256_hex(&(source, 0))?;
    let signature =
        test_signing_key().sign(&canonicalize_jcs_bytes(&(STAGE, org, &idempotency, &body))?);
    body["sourceSignature"] = json!(hex::encode(signature.to_bytes()));
    Ok(Call {
        key: STAGE,
        idempotency,
        body,
    })
}
async fn race(send: &impl AsyncFn(Call) -> Response, a: Call, b: Call) -> (Response, Response) {
    let gate = tokio::sync::Barrier::new(2);
    let run = async |c| {
        gate.wait().await;
        send(c).await
    };
    tokio::join!(run(a), run(b))
}

pub(super) struct Scenario {
    stage: Call,
    receipt: String,
    pub(super) post: Call,
    weeks: Vec<Call>,
    usn: bool,
}
pub(super) async fn before(
    dir: &Path,
    fail: bool,
    org: &OrgId,
    unit: &str,
    usn: bool,
    send: impl AsyncFn(Call) -> Response,
) -> Test<Scenario> {
    let cas = LocalVaultCasAdapter::new(dir, [4; 32].into())?;
    let page = stage(&cas, org, 0, usn).await?;
    let mut bad = page.clone();
    bad.body["sourceSignature"] = json!("00".repeat(64));
    denied(send(bad).await, 403, INVALID)?;
    let (a, b) = race(&send, page.clone(), page.clone()).await;
    let (a, b) = (
        a.map_err(|e| format!("{e:?}"))?,
        b.map_err(|e| format!("{e:?}"))?,
    );
    assert_eq!(a.1, b.1);
    assert_ne!(a.2, b.2);
    let mut body = select(0);
    body["filingUnitId"] = json!(unit);
    body["wbNettingPeriod"] = json!("REPORT_WEEKLY");
    for i in 0..3 {
        let fp = page.body["lines"][i]["fingerprint"]
            .as_str()
            .ok_or("fingerprint")?;
        body["stockItems"][fp] = json!({"itemVariantId":id("cst",20+i)});
    }
    let post = Call::new(POST, "sale", body);
    let mut foreign = post.clone();
    foreign.body["cabinetId"] = json!(OTHER);
    denied(send(foreign).await, 422, INVALID)?;

    if fail {
        denied(send(post.clone()).await, 500, "aifina.tax.storage_error")?;
    }
    let mut weeks = vec![];
    for (i, (name, _, _)) in REPORTS.into_iter().enumerate().skip(1) {
        accepted(send(stage(&cas, org, i, usn).await?).await)?;
        let mut body = select(i);
        body["filingUnitId"] = json!(unit);
        body["wbReward"] = json!({"nettingPeriod":"MONTHLY_UPD_TRUEUP","periodKey":"2026-05","isClosingUpd":i==3,"rateWeights":{(rate(usn)):money(61000000)}});
        if i == 3 {
            body["wbReward"]["documentRef"] = json!("UPD-May");
        }
        weeks.push(Call::new(POST, name, body));
    }
    Ok(Scenario {
        stage: page,
        receipt: a.1,
        post,
        weeks,
        usn,
    })
}
impl Scenario {
    pub(super) async fn retry(
        &self,
        org: &OrgId,
        send: impl AsyncFn(Call) -> Response,
        read: impl AsyncFn(Value) -> Test<Value>,
    ) -> Test<String> {
        let ack = send(self.stage.clone()).await;
        let (_, receipt, replay) = ack.map_err(|e| format!("{e:?}"))?;
        assert!(replay);
        assert_eq!(receipt, self.receipt);
        let mut repeat = self.stage.body.clone();
        repeat
            .as_object_mut()
            .ok_or("page")?
            .remove("sourceSignature");
        repeat["cursor"] = json!("redelivery");
        let (repeat, res) = race(&send, signed_page(org, repeat)?, self.post.clone()).await;
        accepted(repeat)?;
        accepted(res)?;
        let data = read(select(0)).await?;
        assert_eq!(data["postingStatus"], "POSTED");
        assert_eq!(data["documentId"], id("doc", 10));
        assert_eq!(data["controlForPay"], json!(money(84900000)));
        assert_eq!(data["calculatedLinesNet"], json!(money(84900000)));
        assert_eq!(data["reconciliationDelta"], json!(money(0)));
        let mut net = Vec::new();
        for row in data["lines"].as_array().ok_or("lines")? {
            let paid: WireMoney = serde_json::from_value(row["netForPay"].clone())?;
            net.push(paid.minor_in(CurrencyCode::RUB)?);
        }
        net.sort();
        assert_eq!(
            net,
            [-18300000, -500000, 6100000, 12200000, 24400000, 61000000]
        );
        let version = if self.usn {
            aifina_testkit::journal_fixture::CASH_VERSION.to_owned()
        } else {
            id("acv", 10)
        };
        let credit = id("acv", 11);
        let entry = id("jrn", 81);
        let mut bank = JournalFixture::new(
            org.as_str(),
            "operator",
            &entry,
            REPORTS[0].1,
            &version,
            &credit,
        );
        bank.document = Some(id("doc", 10).parse()?);
        bank.statutory = true;
        bank.amount = 84900000;
        let mut posting = bank.posting()?;
        for entry in &mut posting.entries {
            entry.lines[1].leg.hot_slots.contract_id = Some(id("ctr", 1).parse()?);
        }
        let call = Call::new("ledger.post_manual_memo", "payment", json!(posting));
        Ok(accepted(send(call).await)?.0)
    }
    pub(super) async fn settle(
        &self,
        send: impl AsyncFn(Call) -> Response,
        read: impl AsyncFn(Value) -> Test<Value>,
    ) -> Test<(Call, String)> {
        let mut body = select(0);
        body["bankStatementRowId"] = json!(id("bnk", 3));
        let mut wrong = body.clone();
        wrong["cabinetId"] = json!(OTHER);
        denied(
            send(Call::new(PAYOUT, "foreign-payout", wrong)).await,
            422,
            INVALID,
        )?;
        for key in ["payout", "duplicate"] {
            accepted(send(Call::new(PAYOUT, key, body.clone())).await)?;
        }
        body["bankStatementRowId"] = json!(id("bnk", 4));
        denied(
            send(Call::new(PAYOUT, "reused-seal", body)).await,
            409,
            INVALID,
        )?;
        let view = read(select(0)).await?;
        let p = &view["payout"];
        assert_eq!(p["settled"], json!(money(84900000)));
        assert_eq!(p["residual"], json!(money(0)));
        assert_eq!(p["status"], "MATCHED_ZERO_DELTA");
        assert_eq!(p["evidence"].as_array().ok_or("bank links")?.len(), 1);
        let (a, b) = race(&send, self.weeks[0].clone(), self.weeks[1].clone()).await;
        accepted(a)?;
        accepted(b)?;
        accepted(send(check("age")).await)?;
        let interim = read(select(1)).await?;
        let alerts = interim["notifications"].as_array().ok_or("alerts")?;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0]["reason"], "OVERDUE");
        assert_eq!(alerts[0]["residual"], json!(money(6100000)));
        let monthly = interim["rewardPeriods"]
            .as_array()
            .ok_or("periods")?
            .iter()
            .find(|p| p["periodKey"] == "2026-05")
            .ok_or("May")?;
        assert_eq!(monthly["treatment"], "PROVISIONAL_COMP");
        assert_eq!(monthly["compGrossMinor"], "12200000");
        assert_eq!(
            monthly["compVatMinor"],
            if self.usn { "580952" } else { "2200000" }
        );
        assert_eq!(monthly["vatRateCode"], rate(self.usn));
        let close = self.weeks[2].clone();
        let other = Call::new(POST, "second-close", close.body.clone());
        let (a, b) = race(&send, close.clone(), other).await;
        let (_, receipt) = accepted(a)?;
        accepted(b)?;
        let mut changed = Call::new(POST, "different-close", close.body.clone());
        changed.body["wbReward"]["documentRef"] = json!("OTHER");
        denied(send(changed).await, 409, INVALID)?;
        Ok((close, receipt))
    }
}
pub(super) fn check(key: &str) -> Call {
    let mut body = select(1);
    body["checkOnly"] = json!(true);
    Call::new(PAYOUT, key, body)
}
pub(super) async fn after(
    send: impl AsyncFn(Call) -> Response,
    mut close: Call,
    receipt: &str,
    view: Value,
    usn: bool,
    conflict: &str,
) -> Test {
    assert!(send(check("age")).await.map_err(|e| format!("{e:?}"))?.2);
    accepted(send(check("recheck")).await)?;
    let (_, ack, replay) = send(close.clone()).await.map_err(|e| format!("{e:?}"))?;
    assert!(replay);
    assert_eq!(ack, receipt);
    close.body["wbReward"]["documentRef"] = json!("changed");
    denied(
        send(close).await,
        aifina_testkit::document_scenario::idempotency_mismatch_status(conflict),
        conflict,
    )?;
    assert_eq!(view["payout"]["status"], "MATCHED_ZERO_DELTA");
    let periods = view["rewardPeriods"].as_array().ok_or("periods")?;
    assert_eq!(periods.len(), 2);
    let may = periods.iter().filter(|p| p["periodKey"] == "2026-05");
    assert_eq!(may.count(), 1);
    for p in periods {
        assert_eq!(p["vatRateCode"], rate(usn));
        if p["periodKey"] == "2026-05" {
            assert_eq!(p["closingUpdRef"], "UPD-May");
            assert_eq!(p["commissionsMinor"], "15000000");
            assert_eq!(p["supplementsMinor"], "12200000");
            assert_eq!(p["netRewardMinor"], "2800000");
            assert_eq!(p["updExpenseMinor"], "2800000");
            assert_eq!(p["compGrossMinor"], "0");
            assert_eq!(p["treatment"], "UPD_EXPENSE");
        } else {
            assert_eq!(p["treatment"], "SETTLED_COMP");
            assert_eq!(p["compGrossMinor"], "6100000");
            assert_eq!(p["compVatMinor"], if usn { "290476" } else { "1100000" });
        }
    }
    Ok(())
}
