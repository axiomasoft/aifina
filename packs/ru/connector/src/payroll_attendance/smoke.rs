use super::*;
use aifina_bridges::flexcrm::attendance::AttendanceEnvelope;
use serde_json::json;

#[tokio::test]
async fn attendance_summary_books_and_withholding() -> ResultOf<()> {
    let money = |n: i64| json!({"minor":n.to_string(),"currency":"RUB"});
    let cohort = |dir, n, k| {
        json!({"directionExtRef":dir,"headcount":n,"containsExecutiveSecret":false,
        "grossMinor":money(100*k),"ndflMinor":money(13*k),"insUnifiedMinor":money(30*k),"insTraumaMinor":money(k)})
    };
    let body = json!({"batchId":"019bf9c0-0000-7000-8000-000000000001","targetSystem":"aifina",
        "periodMonth":"2026-01","halfMonthScope":"FULL_MONTH","revisionNo":1,"mode":"SUMMARY_GL_POSTINGS",
        "summaryLines":[cohort("sales",5,2),cohort("private",2,1)],"employeeShifts":[],"payoutDate":"2026-01-22"});
    let batch = AttendanceEnvelope::parse(body.to_string().as_bytes())?.decode()?;
    let Payload::Summary(summary) = batch.payload else {
        return Err(invalid("summary required"));
    };
    let codes = ["26", "44.01", "70.01", "69.09", "69.11", "68.01"];
    let version = |book, code| {
        let i = codes.iter().position(|c| *c == code).expect("known role") as u64;
        PrefixedUlid::from_parts(
            "acv",
            0,
            0,
            i + if book == BookScope::Mgmt { 10 } else { 0 },
        )
        .expect("version")
    };
    let sales = PrefixedUlid::from_parts("dir", 0, 0, 1).map_err(invalid)?;
    for payout in [batch.payout_date, None] {
        let (group, draft) = project(
            &summary,
            batch.period_end,
            batch.period_end,
            payout,
            async |book, dir, role| {
                assert!(dir.is_none() || dir == Some("sales"));
                let code = if role == "expense" { "44.01" } else { role };
                Ok((
                    version(book, code),
                    HotDimensionSlots {
                        direction_id: dir.map(|_| sales.clone()),
                        ..Default::default()
                    },
                ))
            },
        )
        .await?;
        assert_eq!(group.entries.len(), 2);
        for (&book, entry) in ReconBridgeCode::Identical
            .books()
            .iter()
            .zip(&group.entries)
        {
            assert_eq!(entry.book_code, book);
            let mut observed = entry.pairs.iter();
            for (dr, k, dir) in [("26", 1, None), ("44.01", 2, Some(&sales))] {
                for (debit, credit, n) in [
                    (dr, "70.01", 100),
                    (dr, "69.09", 30),
                    (dr, "69.11", 1),
                    ("70.01", "68.01", 13),
                ] {
                    if credit == "68.01" && payout.is_none() {
                        continue;
                    }
                    let pair = observed.next().expect("correspondence");
                    assert_eq!(
                        pair.base_amount,
                        Money::new(n * k, CurrencyCode::RUB).map_err(invalid)?
                    );
                    for (line, code) in [(pair.debit_line_no, debit), (pair.credit_line_no, credit)]
                    {
                        let leg = &entry.lines[usize::from(line) - 1].leg;
                        assert_eq!(leg.account_version_id, version(book, code));
                        assert_eq!(leg.amount, pair.base_amount);
                        assert_eq!(leg.hot_slots.party_id, None);
                        assert_eq!(leg.hot_slots.direction_id.as_ref(), dir);
                    }
                }
            }
            assert!(observed.next().is_none());
        }
        assert_eq!(
            draft.map(|d| (d.window, d.amount)),
            payout.map(|_| ("21/01".into(), 39))
        );
    }
    Ok(())
}
