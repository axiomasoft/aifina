//! Identical signed provider data and independent response oracles on both hosts.
use aifina_core::{ProblemDetails, TaxId, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse, TksDocflowDelta};
use aifina_testkit::tks_history::ORG;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
#[path = "tks_evidence.rs"]
mod evidence;
use evidence::signed_by;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const FORBIDDEN: &str = "aifina.tks.untrusted_evidence";
pub(super) const INVALID: &str = "aifina.tax.invalid_input";
pub(super) const RECORD: &str = "ru.tks.record_page";
pub(super) const PACKAGE: &str = "ru.tks.build_package";
pub(super) const VIEW: &str = "ru.tks.demands";
pub(super) const LINKS:&str="SELECT d.demand_number||'/'||i.item_code||'/'||i.submission_id
    FROM ru_tks_demand_item_submission i JOIN ru_tks_demand d ON d.org_id=i.org_id AND d.id=i.demand_id
    WHERE i.org_id=$1 ORDER BY i.item_code";
pub(super) const EXPECT: [&str; 2] = [
    "D-1/4(а)/tax_01J00000000000000000000731",
    "D-1/7/tax_01J00000000000000000000731",
];
pub(super) struct Gateway {
    cursor: &'static str,
    bytes: Vec<u8>,
}
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(r.org_id.as_str(), ORG);
            assert_eq!(r.connector_key, "ASTRAL_PLATFORM");
            assert_eq!(r.tls_pin_sha256, Some("8".repeat(64)));
            assert_eq!(r.target_uri, "https://original.test/submit");
            let body = format!(
                r#"{{"cursorToken":"{}","operation":"pollDocflowAndDemands","operatorName":"ASTRAL_PLATFORM","orgId":"org_01J00000000000000000000001"}}"#,
                self.cursor
            );
            assert_eq!(r.body_bytes.as_deref(), Some(body.as_bytes()));
            Ok(EgressResponse {
                status_code: 200,
                body_bytes: self.bytes.to_vec(),
                headers: Default::default(),
            })
        })
    }
}

fn page(cursor: &str, next: &str) -> TestResult<Value> {
    // March 7 works, March 9 does not. Receipt on March 16 misses the March 13 cutoff.
    let calendar = signed_by(
        2,
        json!({"firstDate":"2026-03-05","days":"11100111100111110011111001"}),
    )?;
    let item = |id: &str, days: u32| {
        json!({"docflowId":id,"state":"CLARIFICATION_REQUESTED","isDemandKnd1165050":true,
        "responseDeadlineBusinessDays":days,"art76BlockRisk":false,"updatedAtEpochSeconds":1775000000})
    };
    let detail = |id: &str, number: &str, article: &str, date: &str| {
        json!({
        "docflowId":id,"demandNumber":number,"article":article,"formKnd":"1165050","authorityCode":"7701",
        "deliveredOn":"2026-03-05","receivedOn":date,"itemCodes":["4(а)","7"]})
    };
    Ok(
        json!({"orgId":ORG,"operatorName":"ASTRAL_PLATFORM","cursorToken":cursor,"calendar":calendar,
        "delta":{"nextCursorToken":next,"items":[item("desk",5),item("documents",10),item("counterparty",5)]},
        "details":[detail("counterparty","D-3","93.1","2026-03-16"),detail("desk","D-1","88.3","2026-03-06"),detail("documents","D-2","93","2026-03-16")]}),
    )
}

pub(super) async fn exercise(
    reopened: bool,
    read: impl AsyncFn() -> TestResult<Value>,
    poll: impl AsyncFn(
        &aifina_store_sqlite::engines::tks::delivery::Operators,
        &Gateway,
    ) -> Result<TksDocflowDelta, (u16, String)>,
) -> TestResult<[String; 3]> {
    let ops = evidence::operators();
    let (cursor, next) = if reopened {
        ("first", "second")
    } else {
        ("", "first")
    };
    let mut cases = Vec::new();
    if reopened {
        let mut old = page(cursor, next)?;
        old["delta"]["items"][0]["updatedAtEpochSeconds"] = json!(1774999999);
        cases.push((old, 422, INVALID));
        let mut regression = page(cursor, next)?;
        regression["delta"]["items"][0]["updatedAtEpochSeconds"] = json!(1775000001);
        regression["delta"]["items"][0]["state"] = json!("RECEIVED_FNS");
        cases.push((regression, 422, INVALID));
        let mut conflict = page(cursor, next)?;
        conflict["details"][1]["authorityCode"] = json!("7711");
        cases.push((conflict, 422, INVALID));
    } else {
        let mut wrong = page(cursor, next)?;
        wrong["orgId"] = json!("org_01J00000000000000000000002");
        cases.push((wrong, 403, FORBIDDEN));
        let mut bad = page(cursor, next)?;
        bad["calendar"]["payload"]["days"] = json!("111111111111111111111111111");
        cases.push((bad, 403, FORBIDDEN));
        let mut short = page(cursor, next)?;
        short["calendar"] = signed_by(2, json!({"firstDate":"2026-03-05","days":"111001111"}))?;
        cases.push((short, 422, INVALID));
        for field in [
            "article",
            "formKnd",
            "receivedOn",
            "authorityCode",
            "demandNumber",
            "deliveredOn",
        ] {
            let mut missing = page(cursor, next)?;
            missing["details"][2]
                .as_object_mut()
                .ok_or("detail")?
                .remove(field);
            cases.push((missing, 422, INVALID));
        }
        let mut partial = page(cursor, next)?;
        partial["details"][0]["formKnd"] = json!("1165051");
        cases.push((partial, 422, INVALID));
    }
    for (payload, status, code) in cases {
        let gateway = Gateway {
            cursor,
            bytes: canonicalize_jcs_bytes(&signed_by(1, payload)?)?,
        };
        assert_eq!(
            poll(&ops, &gateway)
                .await
                .err()
                .ok_or("bad page accepted")?,
            (status, code.into())
        );
    }
    let gateway = |seed| -> TestResult<Gateway> {
        Ok(Gateway {
            cursor,
            bytes: canonicalize_jcs_bytes(&signed_by(seed, page(cursor, next)?)?)?,
        })
    };
    assert_eq!(
        poll(&ops, &gateway(9)?)
            .await
            .err()
            .ok_or("untrusted page accepted")?,
        (403, FORBIDDEN.into())
    );
    let saved = read().await?;
    if reopened {
        check(&saved)?;
    } else {
        assert_eq!(saved, json!([]));
    }
    let delta = poll(&ops, &gateway(1)?)
        .await
        .map_err(|e| format!("admission failed {e:?}"))?;
    assert_eq!(delta.next_cursor_token, next);
    assert_eq!(delta.items.len(), 3);
    assert_eq!(delta.items[0].docflow_id, "desk");
    check(&read().await?)
}

fn check(rows: &Value) -> TestResult<[String; 3]> {
    let rows = rows.as_array().ok_or("demands")?;
    assert_eq!(rows.len(), 3);
    let mut ids = Vec::new();
    for (r, (number, article, due)) in rows.iter().zip([
        ("D-1", "88.3", "2026-03-13"),
        ("D-3", "93.1", "2026-03-23"),
        ("D-2", "93", "2026-03-30"),
    ]) {
        assert_eq!(r["demand_number"], number);
        assert_eq!(r["article"], article);
        assert_eq!(r["receipt_due_on"], "2026-03-13");
        assert_eq!(r["answer_due_on"], due);
        TaxId::parse(r["docflow_id"].as_str().ok_or("flow")?)?;
        ids.push(TaxId::parse(r["id"].as_str().ok_or("demand")?)?.to_string());
    }
    Ok(ids.try_into().map_err(|_| "missing demand")?)
}
pub(super) fn package(id: &str, understated: bool) -> Value {
    json!({"demandId":id,"correctionNumber":6,"items":[{"itemCode":"4(а)","explanation":"A & B","taxUnderstated":understated}]})
}
pub(super) fn verify_package(result: &Value, id: &str, understated: bool) -> TestResult {
    if understated {
        assert_eq!(result["correctionNumber"], 7);
        assert!(result.get("xmlB64").is_none());
    } else {
        let mut expected=STANDARD.decode("PD94bWwgdmVyc2lvbj0iMS4wIiBlbmNvZGluZz0id2luZG93cy0xMjUxIj8+PNTg6esgyOTU4OnrPSJPTl9PVFRSTkRTXw==")?;
        expected.extend(id.as_bytes());
        expected.extend(STANDARD.decode("IiDC5fDx1O7w7D0iNS4wNCI+PNLg4evP7v/x7T480fLw7urgIM3u7NHy8D0iNCjgKSI+PM/u//Ht5e3o5T5BICZhbXA7IEI8L8/u//Ht5e3o5T48L9Hy8O7q4D48L9Lg4evP7v/x7T48L9Tg6es+")?);
        assert_eq!(
            STANDARD.decode(result["xmlB64"].as_str().ok_or("XML")?)?,
            expected
        );
        assert!(result.get("correctionNumber").is_none());
    }
    Ok(())
}
pub(super) fn inventory(id: &str) -> Value {
    json!({"demandId":id,"itemCodes":["7","4(а)","7"]})
}
