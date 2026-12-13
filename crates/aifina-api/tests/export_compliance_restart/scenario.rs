//! Shared assertions and schedules run on both production transports.
use super::{Test, cases::*, signed};
use aifina_core::{OrgId, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};

pub(super) fn baseline(pg: bool) -> Test<String> {
    let dir = tempfile::tempdir()?;
    let mut selected = String::new();
    for (is_pg, path) in [
        (true, "pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
        (false, "sqlite/0003_sdk_baseline_tables_strict.sql"),
    ] {
        let out = std::process::Command::new("git")
            .args(["show", &format!("c6dea637:migrations/{path}")])
            .output()?;
        assert!(out.status.success() && !out.stdout.is_empty(), "{path}");
        let file = dir.path().join(if is_pg { "pg.sql" } else { "sqlite.sql" });
        std::fs::write(&file, out.stdout)?;
        if pg == is_pg {
            selected = std::fs::read_to_string(file)?;
        }
    }
    assert!(selected.contains("mkt_seller_report_line") && !selected.contains(Q));
    Ok(selected)
}
pub(super) fn check_unique_keys(rows: &[String]) {
    for (index, key) in [
        ("mkt_eaeu_queue_line_uq", "report_line_id"),
        ("mkt_eaeu_165nk_queue_uq", "queue_id"),
        ("mkt_eaeu_165nk_line_uq", "report_line_id"),
    ] {
        let cols = format!("(org_id, {key})");
        assert!(
            rows.iter()
                .any(|r| r.contains(index) && r.contains("UNIQUE") && r.contains(&cols)),
            "{index}"
        );
    }
}

pub(super) fn check_pending(report: &Value) -> Test {
    assert_eq!(report["rewardPeriods"][0]["closingUpdRef"], "UPD-1");
    assert_eq!(report["rewardPeriods"][0]["updExpenseMinor"], "40");
    assert_eq!(report["eaeuQueue"].as_array().ok_or("queue")?.len(), 6);
    assert_eq!(
        report["vatZeroTracker"].as_array().ok_or("tracker")?.len(),
        6
    );
    for (i, (rate, base, _, _)) in EXPECT.into_iter().enumerate() {
        let t = tracker(report, i)?;
        assert_eq!(t["fallbackVatRateCode"], rate);
        assert_eq!(
            t["exportBase"],
            json!({"minor":base.to_string(),"currency":"RUB"})
        );
        assert_eq!(t["confirmDueOn"], "2026-11-11");
        assert_eq!(t["status"], "PENDING_180D");
        let q = queue(report, t)?;
        assert_eq!(q["complianceTrack"], "DIRECT_EXPORT_FTS_STATFORM_0VAT");
        assert_eq!(q["status"], "PENDING");
        assert_eq!(q["ftsStatform10wdDueOn"], "2026-06-15");
    }
    Ok(())
}
fn queue<'a>(v: &'a Value, t: &Value) -> Test<&'a Value> {
    Ok(v["eaeuQueue"]
        .as_array()
        .ok_or("queue")?
        .iter()
        .find(|q| q["id"] == t["queueId"] && q["reportLineId"] == t["reportLineId"])
        .ok_or("orphan")?)
}
pub(super) fn check_final(report: &Value, receipt: &Value, confirmed: bool) -> Test {
    let count = if confirmed { 4 } else { 5 };
    assert_eq!(receipt["expiredCount"], count);
    let expired = receipt["expired"].as_array().ok_or("expired")?;
    assert_eq!(expired.len(), count);
    for (i, (_, _, vat, penalty)) in EXPECT.into_iter().enumerate() {
        let t = tracker(report, i)?;
        assert_eq!(queue(report, t)?["status"], t["status"]);
        if i == 4 || (i == 5 && confirmed) {
            assert_eq!(t["status"], "CONFIRMED_0VAT");
            assert_eq!(t["confirmedOn"], "2026-11-11");
            assert_eq!(t["vatSection4Quarter"], "2026-Q4");
            assert_eq!(t["fnsStatementListRef"], "FNS-01");
            assert!(t["radarSignalEventId"].is_null() && t["recalcPenalty"].is_null());
        } else {
            let item = expired
                .iter()
                .find(|r| r["statementId"] == t["id"])
                .ok_or("receipt")?;
            assert_eq!(item["queueId"], t["queueId"]);
            assert!(
                t["radarSignalEventId"]
                    .as_str()
                    .ok_or("missing radar")?
                    .starts_with("evt_")
            );
            assert_eq!(item["radarSignalEventId"], t["radarSignalEventId"]);
            assert_eq!(item["ruleDigest"], jcs_sha256_hex(&signed::schedule())?);
            assert_eq!(item["segmentTotals"], json!([penalty]));
            for row in [item, t] {
                assert_eq!(row["status"], "EXPIRED_RECALC_22VAT");
                assert_eq!(row["recalcVat"], json!({"currency":"RUB","minor":vat}));
                assert_eq!(
                    row["recalcPenalty"],
                    json!({"currency":"RUB","minor":penalty})
                );
                assert_eq!(row["recalcAccountCode"], "68.22");
            }
        }
    }
    Ok(())
}

pub(super) fn check_events(report: &Value, events: Vec<(String, String)>, org: &OrgId) -> Test {
    let mut ids = std::collections::BTreeMap::new();
    for i in 0..6 {
        if let Some(id) = tracker(report, i)?["radarSignalEventId"].as_str() {
            assert!(
                ids.insert(id, &tracker(report, i)?["sellerTaxRegime"])
                    .is_none()
            );
        }
    }
    for (id, raw) in events {
        let regime = ids.remove(id.as_str()).ok_or("unlinked event")?;
        let body: Value = serde_json::from_str(&raw)?;
        assert_eq!(raw, canonicalize_jcs_string(&body)?);
        assert_eq!(body["orgId"], org.as_str());
        assert_eq!(body["precloseLight"], "RED");
        assert_eq!(&body["taxRegimeCode"], regime);
        assert_eq!(body["urgencyScore"], 100);
        assert_eq!(body["monthCloseStep"], 11);
        assert!(body["sourceHlc"].as_str().ok_or("source")?.ends_with(&id));
    }
    assert!(ids.is_empty());
    Ok(())
}

pub(super) type Response = Result<(String, bool), (u16, String)>;
pub(super) fn rejected<T>(r: Result<T, (u16, String)>, status: u16, code: &str) -> Test {
    assert_eq!(
        r.err().ok_or("command unexpectedly accepted")?,
        (status, code.into())
    );
    Ok(())
}
pub(super) fn accepted(r: Response) -> Test<String> {
    let (id, replay) = r.map_err(|e| format!("{e:?}"))?;
    assert!(!replay);
    Ok(id)
}
async fn race(send: &impl AsyncFn(Call) -> Response, a: Call, b: Call) -> (Response, Response) {
    let gate = tokio::sync::Barrier::new(2);
    let contender = async |call| {
        gate.wait().await;
        send(call).await
    };
    tokio::join!(contender(a), contender(b))
}
pub(super) async fn before(
    send: impl AsyncFn(Call) -> Response,
    query: impl AsyncFn(Value) -> Test<Value>,
    foreign: &OrgId,
) -> Test<Value> {
    let (a, b) = race(
        &send,
        Call::new(POST, "first", selection()),
        Call::new(POST, "second", selection()),
    )
    .await;
    accepted(a)?;
    accepted(b)?;
    let (a, b) = race(
        &send,
        Call::new(POST, "same", selection()),
        Call::new(POST, "different", incompatible()),
    )
    .await;
    accepted(a)?;
    rejected(b, 409, INVALID)?;
    let report = query(selection()).await?;
    check_pending(&report)?;
    let mut wrong = proof(&report, 0, true)?;
    wrong["cabinetId"] = json!(OTHER);
    rejected(
        send(Call::new(CONFIRM, "wrong-cabinet", wrong)).await,
        403,
        INVALID,
    )?;
    let mut wrong = proof(&report, 0, false)?;
    wrong["orgId"] = json!(foreign);
    rejected(
        send(Call::new(CONFIRM, "wrong-org", wrong)).await,
        403,
        INVALID,
    )?;
    let mut late = proof(&report, 0, true)?;
    late["confirmedOn"] = json!("2026-11-12");
    rejected(send(Call::new(CONFIRM, "late", late)).await, 422, INVALID)?;
    accepted(send(sweep("inclusive", 11)).await)?;
    check_pending(&query(selection()).await?)?;
    accepted(send(Call::new(CONFIRM, "confirm", proof(&report, 4, true)?)).await)?;
    rejected(
        send(Call::new(CONFIRM, "duplicate", proof(&report, 4, false)?)).await,
        409,
        INVALID,
    )?;
    let before = query(selection()).await?;
    rejected(
        send(sweep("expiry", 12)).await,
        500,
        "aifina.tax.storage_error",
    )?;
    let after = query(selection()).await?;
    for k in ["eaeuQueue", "vatZeroTracker"] {
        assert_eq!(after[k], before[k]);
    }
    Ok(after)
}
pub(super) async fn decide(
    send: impl AsyncFn(Call) -> Response,
    report: &Value,
) -> Test<(String, bool)> {
    let (confirmation, expiry) = race(
        &send,
        Call::new(CONFIRM, "race", proof(report, 5, false)?),
        sweep("expiry", 12),
    )
    .await;
    let confirmed = confirmation.is_ok();
    if confirmed {
        accepted(confirmation)?;
    } else {
        rejected(confirmation, 409, INVALID)?;
    }
    let receipt = accepted(expiry)?;
    accepted(send(sweep("again", 12)).await)?;
    Ok((receipt, confirmed))
}
