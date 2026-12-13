//! Deterministic two-by-two journal stream and independent turnover page expectations.
mod reconciliation;
use crate::{
    document_scenario::Call,
    journal_fixture::{CASH_VERSION as CASH, RECEIVABLE_VERSION as AR},
};
use aifina_core::{CommandReceiptId, JournalEntryId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{QueryRequest, SemanticQuery};
pub use reconciliation::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Shared integration test result.
pub type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Same owner on both stores, including the subtotal cursor tie breaker.
pub const OWNER: &str = "org_01J00000000000000000000A01";
const FEB: &str = "2026-02-28";
const ODD: &str = "2026-03-06";
const EVEN: &str = "2026-03-07";

fn money(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"USD"})
}

/// Fresh idempotency key per sequence. Each pair matrix is `[[n+1, 2], [3, 4]]`.
pub fn post(n: i64) -> Call {
    let date = match n {
        101 | 201 => FEB,
        n if n % 2 == 0 => EVEN,
        _ => ODD,
    };
    let line = |id: &str, side: &str, v| {
        json!({"leg":{"accountVersionId":id,"side":side,"amount":money(v),"baseAmount":money(v),
        "hotSlots":{}},"nuAmount":money(0),"qtyMicro":"0"})
    };
    let pair = |d: i32, c: i32, v| json!({"debitLineNo":d,"creditLineNo":c,"baseAmount":money(v),"nuAmount":money(0)});
    Call::new(
        "ledger.post_manual_memo",
        &format!("matrix-{n}"),
        json!({
            "economicDate":date,"docSignedOn":date,"occurredOn":date,"functionalCurrency":"USD",
            "reconBridgeCode":"SCOPE_MGMT_ONLY","entries":[{"bookCode":"MGMT",
            "lines":[line(CASH,"debit",n+3),line(CASH,"debit",7),line(AR,"credit",n+4),line(AR,"credit",6)],
            "pairs":[pair(1,3,n+1),pair(1,4,2),pair(2,3,3),pair(2,4,4)]}]
        }),
    )
}

/// Entry and receipt returned by a live command.
pub type Issued = (String, String, bool);

/// Each range starts with an ordinary post. Reverse the immediately preceding entry
/// at 50, 150 and 250. Keep the last actual receipt for lost-response replay.
pub async fn stream(
    range: std::ops::RangeInclusive<i64>,
    mut send: impl AsyncFnMut(Call) -> Check<Issued>,
) -> Check<Issued> {
    let mut previous = None;
    for n in range {
        let call = if matches!(n, 50 | 150 | 250) {
            let (id, _, _) = previous.as_ref().ok_or("missing reversal target")?;
            Call::new(
                "ledger.red_storno",
                &format!("cancel-{n}"),
                json!({"entryId":id,"occurredOn":ODD,"reason":"duplicate"}),
            )
        } else {
            post(n)
        };
        let issued = send(call).await?;
        JournalEntryId::parse(&issued.0)?;
        CommandReceiptId::parse(&issued.1)?;
        assert!(!issued.2, "unexpected replay at {n}");
        previous = Some(issued);
    }
    previous.ok_or_else(|| "empty range".into())
}

/// Validate the response recovered from a committed idempotency record.
pub fn replay(first: &Issued, retry: Issued) {
    assert!(!first.2 && retry.2);
    assert_eq!(first.0, retry.0);
    assert_eq!(first.1, retry.1);
}

/// Real turnover request with enough room for every grouping set.
pub fn request() -> QueryRequest {
    QueryRequest {
        view_key: "analytics.turnover".into(),
        filters: json!({"period":{"start":FEB,"end":EVEN},
        "bookCode":"MGMT","currency":"USD","grouping":"cube"}),
        cursor: None,
        limit: 20,
    }
}

/// Hand-computed control totals, separate from the direct SQL scan.
const EXPECT: &[(i64, [i64; 3])] = &[
    (0, [0, 0, 0]),
    (1, [0, 11, 0]),
    (49, [0, 875, 840]),
    (50, [0, 816, 840]),
    (99, [0, 2941, 2880]),
    (100, [0, 2941, 2990]),
    (101, [111, 2941, 2990]),
    (150, [111, 6046, 6230]),
    (200, [111, 10671, 10880]),
    (201, [322, 10671, 10880]),
    (250, [322, 16076, 16520]),
    (300, [322, 23201, 23670]),
];

type Days = BTreeMap<String, i64>;
fn expected(n: i64) -> Check<Days> {
    let (_, amounts) = EXPECT
        .iter()
        .find(|(seq, _)| *seq == n)
        .ok_or("no control horizon")?;
    Ok([FEB, ODD, EVEN]
        .into_iter()
        .zip(*amounts)
        .filter(|(_, v)| *v != 0)
        .map(|(d, v)| (d.to_owned(), v))
        .collect())
}

fn rows(days: &Days, cube: bool) -> Check<Vec<Value>> {
    let mut rows = Vec::new();
    let mut push = |mask: i32, d: Option<&str>, a: Option<&str>, dr, cr| {
        rows.push(json!({
        "period":d,"accountVersionId":a,"grpMask":mask,"turnoverDr":money(dr),"turnoverCr":money(cr)}))
    };
    for (d, &n) in days {
        push(0, Some(d), Some(CASH), n, 0);
        push(0, Some(d), Some(AR), 0, n);
    }
    for (d, &n) in days {
        push(1, Some(d), None, n, n);
    }
    let total = days
        .values()
        .try_fold(0_i64, |sum, &amount| sum.checked_add(amount))
        .ok_or("total overflow")?;
    if !days.is_empty() {
        if cube {
            push(2, None, Some(CASH), total, 0);
            push(2, None, Some(AR), 0, total);
        }
        push(3, None, None, total, total);
    }
    Ok(rows)
}

fn data(rows: &[Value]) -> Value {
    json!({"partialScope":false,"rows":rows})
}

async fn full(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    req: QueryRequest,
    want: &[Value],
) -> Check<Vec<u8>> {
    let page = q.execute(c, req).await?;
    assert_eq!(page.next_cursor, None);
    let bytes = canonicalize_jcs_bytes(&page.data)?;
    assert_eq!(page.data, data(want));
    assert_eq!(bytes, canonicalize_jcs_bytes(&data(want))?);
    Ok(bytes)
}

/// Compare exact pages and isolate the backdated period from both March days.
pub async fn current(q: &dyn SemanticQuery, c: &TenantCtx, n: i64) -> Check<Vec<u8>> {
    let days = expected(n)?;
    let bytes = full(q, c, request(), &rows(&days, true)?).await?;
    if n == 300 {
        use sha2::{Digest, Sha256};
        assert_eq!(
            hex::encode(Sha256::digest(&bytes)),
            "ede379a1862232c2fac14eb72e77366dd9563a05dab2cfb0fda4f08ed1c769a3"
        );
    }
    let mut r = request();
    r.filters["grouping"] = json!("rollup");
    r.filters["period"]["start"] = json!(ODD);
    let mut march = days;
    march.remove(FEB);
    full(q, c, r, &rows(&march, false)?).await?;
    Ok(bytes)
}

/// Keep an actual continuation from before the competing writes.
pub async fn pin(q: &dyn SemanticQuery, c: &TenantCtx) -> Check<String> {
    let mut r = request();
    r.limit = 2;
    let page = q.execute(c, r).await?;
    assert_eq!(page.data, data(&rows(&expected(99)?, true)?[..2]));
    let cursor = page.next_cursor.ok_or("no first cursor")?;
    assert_eq!(cursor, format!("99/0/2026-03-06|{AR}"));
    Ok(cursor)
}

/// Traverse the same original cursor through leaf, day, account and grand totals.
pub async fn resume(q: &dyn SemanticQuery, c: &TenantCtx, cursor: &str) -> Check {
    let mut r = request();
    r.limit = 2;
    r.cursor = Some(cursor.into());
    let want = rows(&expected(99)?, true)?;
    for (chunk, next) in want[2..].chunks(2).zip([
        Some(format!("99/0/2026-03-07|{AR}")),
        Some(format!("99/1/2026-03-07|{}", c.org_id)),
        Some(format!("99/2/|{AR}")),
        None,
    ]) {
        let page = q.execute(c, r.clone()).await?;
        assert_eq!(
            canonicalize_jcs_bytes(&page.data)?,
            canonicalize_jcs_bytes(&data(chunk))?
        );
        assert_eq!(page.next_cursor, next);
        r.cursor = page.next_cursor;
    }
    Ok(())
}

/// Reject unbounded and future snapshots with the exact port diagnostics.
pub async fn invalid(q: &dyn SemanticQuery, c: &TenantCtx) -> Check {
    let mut unscoped = request();
    unscoped.filters = json!({"bookCode":"MGMT","currency":"USD"});
    let mut future = request();
    future.cursor = Some(format!("301/0/|{AR}"));
    for (r, code, kind) in [
        (
            unscoped,
            "aifina.analytics.period_scope_required",
            "urn:axioma:problem:unknown:aifina:analytics:period_scope_required",
        ),
        (
            future,
            "aifina.validation.invalid_payload",
            "urn:axioma:problem:validation:invalid-payload",
        ),
    ] {
        let e = q
            .execute(c, r)
            .await
            .err()
            .ok_or("accepted invalid report")?;
        assert_eq!(
            (e.status, e.code.as_str(), e.problem_type.as_str()),
            (400, code, kind)
        );
    }
    Ok(())
}
