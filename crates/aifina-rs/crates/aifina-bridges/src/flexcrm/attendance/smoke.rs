use super::*;
use serde_json::{Value, json};

#[test]
fn attendance_batch_modes_and_revision() {
    let money = json!({"minor":"105","currency":"RUB"});
    let summary = json!({"directionExtRef":"sales","headcount":3,"containsExecutiveSecret":false,
        "grossMinor":money,"ndflMinor":money,"insUnifiedMinor":money,"insTraumaMinor":money});
    let shift = json!({"employmentExtRef":"employee","workDate":"2026-02-15","code":"Я","hoursScaled2":800});
    let mut body = json!({"targetSystem":"aifina","batchId":"019bf9c0-0000-7000-8000-000000000001",
        "periodMonth":"2026-02","halfMonthScope":"FIRST_HALF_1_15","revisionNo":2,
        "mode":"RAW_TIMESHEET_T13","summaryLines":[],"employeeShifts":[shift]});
    let parse = |v: &Value| AttendanceEnvelope::parse(v.to_string().as_bytes()).expect("envelope");
    let raw = parse(&body).decode().expect("T-13 batch");
    assert!(
        matches!(raw.payload, Payload::Timesheet(ref shifts) if shifts[0].hours_scaled2 == 800 && shifts[0].code == "Я")
    );
    body["employeeShifts"][0]["workDate"] = json!("2026-02-16");
    assert!(parse(&body).decode().is_err());
    body["employeeShifts"][0] = shift;
    body["summaryLines"] = json!([summary]);
    assert_eq!(parse(&body).decode().expect_err("mixed").status, 422);
    body["mode"] = json!("SUMMARY_GL_POSTINGS");
    body["employeeShifts"] = json!([]);
    let signed = parse(&body);
    let digest = signed.digest();
    let batch = parse(&body).decode().expect("summary");
    assert!(matches!(batch.payload, Payload::Summary(ref s) if s.by_direction.len()==1));
    batch
        .check_revision(Some((1, Mode::SummaryGlPostings)))
        .expect("replacement");
    assert_eq!(
        batch
            .check_revision(Some((3, Mode::SummaryGlPostings)))
            .expect_err("stale")
            .status,
        409
    );
    assert!(
        batch
            .check_revision(Some((1, Mode::RawTimesheetT13)))
            .is_err()
    );
    assert!(matches!(
        parse(&body).identify(Some((digest, "original"))),
        Ok(Revision::Replay("original"))
    ));
    let mut secret = summary.clone();
    secret["containsExecutiveSecret"] = json!(true);
    let mut small = summary.clone();
    small["headcount"] = json!(2);
    small["directionExtRef"] = json!("other");
    body["summaryLines"] = json!([small, secret]);
    let pooled = parse(&body).decode().expect("private cohorts");
    let Payload::Summary(pooled) = pooled.payload else {
        unreachable!()
    };
    assert_eq!(pooled.by_direction.len(), 1);
    let expected = PayrollAmounts {
        gross: 210,
        ndfl: 210,
        unified: 210,
        trauma: 210,
    };
    assert_eq!(pooled.by_direction[&None], expected);
    body["summaryLines"][0]["grossMinor"]["minor"] = json!(i64::MAX.to_string());
    assert!(parse(&body).decode().is_err());
    body["summaryLines"] = json!([summary]);
    body["unexpected"] = json!(1);
    assert_eq!(
        parse(&body)
            .identify(Some((digest, "original")))
            .expect_err("UUID conflict")
            .status,
        409
    );
    assert_eq!(
        parse(&body).decode().expect_err("unknown field").status,
        422
    );
}
