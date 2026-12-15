//! Exercise the same statutory register and command sequence on both production hosts.
mod oracle;
pub mod register;
use crate::{
    asset_history_scenario::{Host, Reply, Res},
    document_scenario::Call,
    month_close_fixtures::rub_json as rub,
};
use aifina_core::{PrefixedUlid, jcs_sha256_hex};
use oracle::*;
use register::checkpoint;
use serde_json::{Value, json};

/// Stable contract for comparing restarted runs in different organizations.
pub const LEASE: &str = "lse_01J00000000000000000000191";
const FULL: &str = "lse_01J00000000000000000000192";
/// A valid control identity for cross-organization tests.
pub const CONTROL: &str = "lse_01J00000000000000000000193";
const ADVANCE: &str = "lse_01J00000000000000000000194";
const EXPENSE: &str = "lse_01J00000000000000000000195";
const CONFLICT: &str = "aifina.assets.overlap_violation";

fn asset(id: &str) -> String {
    id.replace("lse_", "ast_")
}
fn terms(revision: bool) -> Value {
    let (start, first, net, vat, rate) = if revision {
        ("2027-01-01", 13, 12000000, 2640000, 15)
    } else {
        ("2026-01-01", 1, 10000000, 2200000, 18)
    };
    let payments:Vec<_>=(first..=36).map(|m|json!({"until":format!("{}-{:02}-01",2026+m/12,m%12+1),"net":rub(net),"vat":rub(vat)})).collect();
    json!({"start":start,"installments":payments,"timing":"ARREARS","mode":"DISCOUNTED","rounding":"HALF_UP",
        "discount":{"method":"MONTHLY_NOMINAL","value":{"num":rate,"den":100}}})
}
/// Contract on the original terms.
pub fn recognize(id: &str) -> Call {
    Call::new(
        "leases.recognize",
        &format!("start-{id}"),
        json!({"assetId":asset(id),"contractId":id,"effectiveOn":"2026-01-01","terms":terms(false)}),
    )
}
/// Guarded accrual for an inclusive service end.
pub fn accrue(id: &str, date: &str, version: usize) -> Call {
    Call::new(
        "leases.accrue",
        &format!("rent-{id}-{version}"),
        json!({"contractId":id,"effectiveOn":date,"expectedVersion":version}),
    )
}
/// Surrender a quarter of the area, then reprice the retained rights.
fn revise() -> Call {
    Call::new(
        "leases.modify",
        "surrender",
        json!({"contractId":LEASE,"effectiveOn":"2027-01-01","expectedVersion":13,
        "surrenderedShare":{"num":1,"den":4},"terms":terms(true)}),
    )
}
fn receipt(reply: Reply, id: &str, replay: bool) -> Res<String> {
    let (key, actual, aggregate) = reply.map_err(|e| format!("{e:?}"))?;
    assert_eq!(actual, replay);
    assert_eq!(aggregate, id);
    PrefixedUlid::parse(&key)?;
    Ok(key)
}
fn rejected(reply: Reply, status: u16, code: &str) {
    assert_eq!(
        reply.as_ref().err().map(|(s, c, _)| (*s, c.as_str())),
        Some((status, code)),
        "{reply:?}"
    );
}
async fn interrupt(h: &mut impl Host, call: Call, point: &str, code: &str) -> Res {
    let before = checkpoint(h).await?;
    h.reopen(true).await?;
    let error = h.send(call).await;
    assert!(
        matches!(&error,Err((_,_,detail)) if h.storage_failure(detail, point)),
        "{error:?}"
    );
    rejected(error, 500, code);
    h.reopen(false).await?;
    assert_eq!(checkpoint(h).await?, before);
    Ok(())
}
async fn replay(h: &mut impl Host, call: Call, first: &str) -> Res {
    let before = checkpoint(h).await?;
    h.reopen(false).await?;
    assert_eq!(receipt(h.send(call).await, LEASE, true)?, first);
    assert_eq!(checkpoint(h).await?, before);
    Ok(())
}

async fn issue(h: &impl Host, id: &str, rows: &[Expected]) -> Res<Vec<String>> {
    receipt(h.send(recognize(id)).await, id, false)?;
    journal(
        h,
        id,
        1,
        &[
            ("01.03", "76.07.1", 276606843, 0),
            ("76.07.5", "76.07.1", 83393157, 0),
            ("76.07.9", "76.07.1", 79200000, 0),
        ],
    )
    .await?;
    let card = verify(
        h,
        id,
        0,
        1,
        false,
        [276606843, 0, 439200000, 83393157, 79200000],
    )
    .await?;
    check_schedule(&card, rows)?;
    persisted(h, id, 1, rows).await
}
fn check_schedule(card: &Value, rows: &[Expected]) -> Res {
    let stream = card["schedule"].as_array().ok_or("missing schedule")?;
    assert_eq!(stream.len(), rows.len());
    for (row, want) in stream.iter().zip(rows) {
        assert_eq!(*row, want.row, "{}", want.date);
    }
    Ok(())
}
async fn charge(h: &impl Host, id: &str, m: usize, rev: usize, row: &Expected) -> Res<String> {
    let v = m + rev;
    let key = receipt(h.send(accrue(id, &row.date, v - 1)).await, id, false)?;
    journal(h, id, v, &row.legs).await?;
    let card = verify(h, id, m, rev, false, row.balances).await?;
    assert_eq!(card["schedule"][m - 1], row.row);
    Ok(key)
}

async fn prefix(h: &impl Host) -> Res<String> {
    let card = h.get("leases.list", json!({"contractId":LEASE})).await?;
    let rows = card["schedule"].as_array().ok_or("schedule")?;
    let entries = h
        .rows(&format!(
            "SELECT g.id||g.payload FROM fin_posting_group g JOIN fin_journal_entry j
     ON j.org_id=g.org_id AND j.posting_group_id=g.id WHERE g.org_id=$1 AND j.book_code='RSBU'
     AND substr(j.idempotency_key,1,31)='{LEASE}/' AND j.occurred_on<'2027-01-01' ORDER BY g.id"
        ))
        .await?;
    assert_eq!(entries.len(), 13);
    Ok(jcs_sha256_hex(&(&rows[..12], entries))?)
}

async fn surrender(h: &mut impl Host, concurrent: bool, last: &str) -> Res {
    h.reopen(false).await?;
    let before = checkpoint(h).await?;
    for n in [0, 4, 5] {
        let mut bad = revise();
        bad.idempotency.push_str(&format!("-{n}"));
        bad.body["surrenderedShare"]["num"] = json!(n);
        rejected(h.send(bad).await, 422, "aifina.validation.invalid_payload");
    }
    assert_eq!(checkpoint(h).await?, before);
    if concurrent {
        interrupt(h, revise(), "state_cut", "aifina.tax.storage_error").await?;
    }
    let dup = accrue(LEASE, "2026-12-31", 12);
    let (rent, change) = if concurrent {
        h.race(dup, revise()).await?
    } else {
        (h.send(dup).await, h.send(revise()).await)
    };
    assert_eq!(receipt(rent, LEASE, true)?, last);
    let key = receipt(change, LEASE, false)?;
    replay(h, revise(), &key).await?;
    let before = checkpoint(h).await?;
    let mut stale = revise();
    stale.idempotency.push_str("-stale");
    rejected(h.send(stale).await, 409, CONFLICT);
    rejected(h.send(accrue(LEASE, "2027-01-31", 13)).await, 409, CONFLICT);
    assert_eq!(checkpoint(h).await?, before);
    journal(
        h,
        LEASE,
        14,
        &[
            ("02.03", "01.03", 23050570, 0),
            ("76.07.1", "01.03", 46101141, 0),
            ("76.07.1", "91.01", 3974873, 0),
            ("01.03", "76.07.1", 97262773, 0),
            ("76.07.5", "76.07.1", 813241, 0),
            ("76.07.9", "76.07.1", 10560000, 0),
        ],
    )
    .await
}

async fn invoices(h: &impl Host) -> Res {
    for id in [ADVANCE, EXPENSE] {
        let mut start = recognize(id);
        start.body["terms"]["installments"] =
            json!([{"until":"2026-02-01","net":rub(10000000),"vat":rub(2200000)}]);
        if id == ADVANCE {
            start.body["terms"]["timing"] = json!("ADVANCE");
        } else {
            start.body["terms"]["mode"] = json!("SHORT_OR_LOW_VALUE_001");
        }
        receipt(h.send(start).await, id, false)?;
        let (initial, first, closing): (&[Leg], _, &[Leg]) = if id == ADVANCE {
            (
                &[
                    ("01.03", "76.07.1", 10000000, 0),
                    ("76.07.1", "60", 10000000, 0),
                    ("76.07.9", "76.07.1", 2200000, 0),
                ],
                [10000000, 0, 2200000, 0, 2200000],
                &[
                    ("26", "02.03", 10000000, 0),
                    ("19", "76.07.9", 2200000, 0),
                    ("76.07.1", "60", 2200000, 0),
                    ("26", "60", 0, 10000000),
                ],
            )
        } else {
            (
                &[],
                [0; 5],
                &[
                    ("26", "60", 10000000, 0),
                    ("19", "60", 2200000, 0),
                    ("26", "60", 0, 10000000),
                ],
            )
        };
        journal(h, id, 1, initial).await?;
        verify(h, id, 0, 1, false, first).await?;
        let call = || accrue(id, "2026-01-31", 1);
        let first_key = receipt(h.send(call()).await, id, false)?;
        assert_eq!(receipt(h.send(call()).await, id, true)?, first_key);
        journal(h, id, 2, closing).await?;
        let gross = if id == ADVANCE { 10000000 } else { 0 };
        verify(h, id, 1, 1, false, [gross, gross, 0, 0, 0]).await?;
    }
    Ok(())
}

// Two fresh keys compete at the same open boundary. Either serial order is legal,
// but the loser must not create another version, schedule or posting.
async fn contend(h: &mut impl Host) -> Res {
    let id = "lse_01J00000000000000000000196";
    let election = |net| {
        json!({"start":"2026-01-01","mode":"PPA_UNDISCOUNTED_SME",
        "installments":[{"until":"2026-02-01","net":rub(net),"vat":rub(0)}],
        "discount":{"method":"MONTHLY_NOMINAL","value":{"num":0,"den":1}},
        "timing":"ARREARS","rounding":"HALF_UP"})
    };
    let mut start = recognize(id);
    start.body["terms"] = election(10000);
    receipt(h.send(start).await, id, false)?;
    verify(h, id, 0, 1, false, [10000, 0, 10000, 0, 0]).await?;
    let rent = || accrue(id, "2026-01-31", 1);
    let change = || {
        Call::new(
            "leases.modify",
            "reprice",
            json!({"contractId":id,
        "effectiveOn":"2026-01-01","terms":election(8000),"expectedVersion":1}),
        )
    };
    let (a, b) = h.race(rent(), change()).await?;
    let charged = a.is_ok();
    let (winner, loser, retry) = if charged {
        (a, b, rent())
    } else {
        (b, a, change())
    };
    rejected(loser, 409, CONFLICT);
    let key = receipt(winner, id, false)?;
    let before = checkpoint(h).await?;
    h.reopen(false).await?;
    assert_eq!(receipt(h.send(retry).await, id, true)?, key);
    assert_eq!(checkpoint(h).await?, before);
    let (posted, revision) = if charged {
        journal(
            h,
            id,
            2,
            &[
                ("26", "02.03", 10000, 0),
                ("76.07.1", "60", 10000, 0),
                ("26", "60", 0, 10000),
            ],
        )
        .await?;
        verify(h, id, 1, 1, false, [10000, 10000, 0, 0, 0]).await?;
        (1, 1)
    } else {
        journal(h, id, 2, &[("76.07.1", "01.03", 2000, 0)]).await?;
        verify(h, id, 0, 2, false, [8000, 0, 8000, 0, 0]).await?;
        (0, 2)
    };
    assert_eq!(
        h.rows(&format!(
            "SELECT CAST(revision_seq AS TEXT) FROM fa_lease_schedule
        WHERE org_id=$1 AND lease_contract_id='{id}' ORDER BY revision_seq"
        ))
        .await?,
        if revision == 1 {
            vec!["1"]
        } else {
            vec!["1", "2"]
        }
    );
    eprintln!("contested version=2 revision={revision} posted={posted}");
    Ok(())
}

/// Full reference, interrupted revision branch, and two independent invoicing elections.
pub async fn exercise(h: &mut impl Host, concurrent: bool) -> Res<String> {
    let original = schedule(false)?;
    let revised = schedule(true)?;
    let full = issue(h, FULL, &original).await?;
    for (i, row) in original.iter().enumerate() {
        charge(h, FULL, i + 1, 1, row).await?;
    }
    let reference = verify(h, FULL, 36, 1, false, [276606843, 276606843, 0, 0, 0]).await?;
    if concurrent {
        interrupt(
            h,
            recognize(LEASE),
            "schedule_cut",
            "aifina.tax.storage_error",
        )
        .await?;
    }
    let issued = issue(h, LEASE, &original).await?;
    let mut last = String::new();
    for (i, row) in original.iter().take(12).enumerate() {
        last = charge(h, LEASE, i + 1, 1, row).await?;
    }
    let frozen = prefix(h).await?;
    surrender(h, concurrent, &last).await?;
    let change = verify(
        h,
        LEASE,
        12,
        2,
        false,
        [304717905, 69151709, 351360000, 40509186, 63360000],
    )
    .await?;
    check_schedule(&change, &revised)?;
    let remaining = persisted(h, LEASE, 2, &revised[12..]).await?;
    for (i, row) in revised.iter().enumerate().take(24).skip(12) {
        charge(h, LEASE, i + 1, 2, row).await?;
    }
    // The domain cut is the exclusive boundary following the December invoice.
    let stop = || {
        Call::new(
            "leases.terminate",
            "end-of-service",
            json!({"contractId":LEASE,"expectedVersion":26,"effectiveOn":"2028-01-01"}),
        )
    };
    if concurrent {
        interrupt(h, stop(), "posting_cut", "aifina.ledger.storage_error").await?;
    }
    let key = receipt(h.send(stop()).await, LEASE, false)?;
    replay(h, stop(), &key).await?;
    journal(
        h,
        LEASE,
        27,
        &[
            ("02.03", "01.03", 186934805, 0),
            ("76.07.1", "01.03", 117783100, 0),
            ("76.07.1", "91.01", 15168643, 0),
            ("76.07.1", "76.07.5", 11048257, 0),
            ("76.07.1", "76.07.9", 31680000, 0),
        ],
    )
    .await?;
    let closed = verify(h, LEASE, 24, 2, true, [0; 5]).await?;
    check_schedule(&closed, &revised[..24])?;
    assert_eq!(prefix(h).await?, frozen);
    assert_eq!(persisted(h, LEASE, 1, &original).await?, issued);
    assert_eq!(persisted(h, LEASE, 2, &revised[12..]).await?, remaining);
    assert_eq!(persisted(h, FULL, 1, &original).await?, full);
    assert_eq!(
        verify(h, FULL, 36, 1, false, [276606843, 276606843, 0, 0, 0]).await?,
        reference
    );
    invoices(h).await?;
    let postings=h.rows("SELECT idempotency_key FROM fin_journal_entry WHERE org_id=$1 AND book_code='RSBU' ORDER BY idempotency_key").await?;
    assert_eq!(postings.len(), 37 + 27 + 2 + 1);
    let contracts=h.rows(&format!("SELECT asset_id||'|'||revision_seq||'|'||currency_code||'|'||effective_on||'|'||opening_rou_minor||'|'||opening_liability_minor
 FROM fa_lease_contract WHERE org_id=$1 AND lease_contract_id='{LEASE}' ORDER BY revision_seq")).await?;
    assert_eq!(
        contracts,
        [
            "ast_01J00000000000000000000191|1|RUB|2026-01-01|276606843|276606843",
            "ast_01J00000000000000000000191|2|RUB|2027-01-01|235566196|247490814"
        ]
    );
    if concurrent {
        contend(h).await?;
    }
    Ok(jcs_sha256_hex(&(
        reference, change, closed, contracts, postings,
    ))?)
}
