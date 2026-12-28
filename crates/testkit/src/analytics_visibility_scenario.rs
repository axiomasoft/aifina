//! Identical command stream and literal disclosure oracle for native and server reads.
use crate::{
    document_scenario::Call,
    journal_compaction_scenario::{Check, Issued},
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
};
use aifina_core::{
    CommandReceiptId, JournalEntryId, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{QueryPage, QueryRequest, SemanticQuery};
use serde_json::{Value, json};
use std::fmt::Write;

/// Credit-only restriction on most days.
pub const A: &str = "dir_01J00000000000000000000001";
/// Second direction on mixed postings.
pub const B: &str = "dir_01J00000000000000000000002";
/// Independent third direction.
pub const C: &str = "dir_01J00000000000000000000003";
const ARTICLE: &str = "art_01J00000000000000000000001";
/// Sensitive-read insertion errors have the same contract across hosts.
pub const AUDIT: &str = "aifina.analytics.audit_obligation_failed";
/// Partial denial is independent of grouping.
pub const PARTIAL: &str = "aifina.analytics.scope_partial_restricted";
/// Only analytics reads of this view count as evidence.
pub const AUDITS: &str =
    "SELECT count(*),cast(coalesce(sum(row_count),0) as bigint) FROM authz_read_audit
 WHERE org_id=$1 AND resource_type='analytics' AND resource_id='analytics.turnover'
 AND channel='semantic_query' AND sensitivity='sensitive_article'";

fn party(n: u8) -> String {
    format!("pty_01J0000000000000000000000{n}")
}
/// Reference data only. Journal facts go through CommandBus.
pub fn setup(org: &OrgId) -> Check<String> {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "USD");
    for d in [A, B, C] {
        writeln!(sql,"INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
        VALUES('{org}','{d}',1,'{d}','{d}',TRUE,'/');")?;
    }
    for n in 1..=4 {
        let p = party(n);
        writeln!(sql,"INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES('{org}','{p}',1,'org','{p}','{p}','{{}}',TRUE,FALSE,'/');")?;
    }
    writeln!(sql,"INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
        VALUES('{org}','{ARTICLE}',1,'Private','private',TRUE,'/',TRUE,'CF_OP','DEDUCTIBLE_100');")?;
    Ok(sql)
}
fn date(day: u8) -> String {
    format!("2026-03-{day:02}")
}
/// Fixed idempotency key and payload per numbered posting.
pub fn posting(day: u8, index: u8, subject: u8, minor: i64) -> Check<Call> {
    let key = JournalEntryId::from_parts(1_770_000_000_000, u16::from(day), u64::from(index));
    let date = date(day);
    let mut f = JournalFixture::new(
        "",
        "",
        key.as_str(),
        &date,
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    f.amount = minor;
    f.currency = "USD";
    let mut body = serde_json::to_value(f.posting()?)?;
    let lines = &mut body["entries"][0]["lines"];
    if subject != 0 {
        for idx in 0..2 {
            lines[idx]["leg"]["hotSlots"]["partyId"] = party(subject).into();
        }
    }
    let direction = match day {
        6 => {
            lines[0]["leg"]["hotSlots"]["directionId"] = A.into();
            B
        }
        7 if index == 4 => B,
        7 | 10 => C,
        8 | 9 => {
            lines[0]["leg"]["hotSlots"]["articleId"] = ARTICLE.into();
            A
        }
        _ => A,
    };
    lines[1]["leg"]["hotSlots"]["directionId"] = direction.into();
    Ok(Call::new("ledger.post_manual_memo", key.as_str(), body))
}

/// Distinct contributors, repeated IDs, exact half, mixed directions and one private leg.
pub async fn seed(mut send: impl AsyncFnMut(Call) -> Check<Issued>) -> Check {
    type Events<'a> = (u8, &'a [(u8, i64)]);
    let events: &[Events<'_>] = &[
        (1, &[(1, 50), (2, 25), (2, 25)]),
        (2, &[(1, 49), (2, 26), (3, 25)]),
        (3, &[(1, 25), (1, 25), (2, 25), (3, 25)]),
        (4, &[(1, 27), (2, 25), (3, 24), (1, 24)]),
        (5, &[(1, 40), (2, 30), (3, 20), (4, 10)]),
        (6, &[(1, 40), (2, 30), (3, 30)]),
        (7, &[(1, 40), (2, 30), (3, 30), (4, 7)]),
        (8, &[(1, 40), (2, 30), (3, 30)]),
        (9, &[(1, 40), (2, 30), (3, 30), (0, 1)]),
        (10, &[(1, 40), (2, 30)]),
    ];
    for &(day, rows) in events {
        for (index, &(subject, amount)) in (1..).zip(rows) {
            let (id, receipt, replayed) = send(posting(day, index, subject, amount)?).await?;
            JournalEntryId::parse(&id)?;
            CommandReceiptId::parse(&receipt)?;
            assert!(!replayed);
        }
    }
    Ok(())
}
/// The last contributor makes the previously suppressed cohort safe.
pub fn last() -> Check<Call> {
    posting(10, 3, 3, 30)
}
/// Explicitly bind both prologue claims for a read.
pub fn reader(ctx: &TenantCtx, dirs: &str, sensitive: bool) -> TenantCtx {
    TenantCtx {
        visible_direction_ids: dirs.into(),
        read_sensitive: sensitive,
        ..ctx.clone()
    }
}
/// A one-day scoped query, defaulting to the strict policy.
pub fn request(day: u8, cube: bool, sealed: bool) -> QueryRequest {
    let mut q = crate::journal_compaction_scenario::request();
    q.filters["period"] = json!({"start":date(day),"end":date(day)});
    q.filters["grouping"] = if cube { "cube" } else { "rollup" }.into();
    if sealed {
        q.filters["partialPolicy"] = "sealed_contour_partial".into();
    }
    q
}
/// Check RFC 9457, including the registered type and absence of any page.
pub fn problem(error: ProblemDetails, status: u16, code: &str) {
    assert_eq!(
        (error.status, error.code.as_str()),
        (status, code),
        "{error:?}"
    );
    assert_eq!(
        error.problem_type,
        format!("urn:axioma:problem:unknown:{}", code.replace('.', ":"))
    );
}
fn money(minor: i64) -> Value {
    json!({"minor":minor.to_string(),"currency":"USD"})
}
fn exact(page: QueryPage, expected: Value) -> Check {
    assert!(page.next_cursor.is_none());
    assert_eq!(page.data, expected);
    assert_eq!(
        canonicalize_jcs_bytes(&page.data)?,
        canonicalize_jcs_bytes(&expected)?
    );
    Ok(())
}
/// Only a balanced, identity-free subtotal may leave a partially visible ledger.
pub fn sealed(page: QueryPage, amount: Option<i64>) -> Check {
    let rows = match amount {
        Some(n) => {
            json!([{"scope":"__SEALED__","grpMask":3,"turnoverDr":money(n),"turnoverCr":money(n)}])
        }
        None => json!([]),
    };
    exact(page, json!({"partialScope":true,"rows":rows}))
}
/// Literal grouping masks and both sides of each visible account.
pub fn full(page: QueryPage, day: u8, cube: bool, total: i64) -> Check {
    let day = date(day);
    let row = |date: Option<&str>, id: Option<&str>, mask: i32, d, c| {
        json!({
            "period":date,"accountVersionId":id,"grpMask":mask,"turnoverDr":money(d),"turnoverCr":money(c)
        })
    };
    let mut rows = vec![
        row(Some(&day), Some(CASH_VERSION), 0, total, 0),
        row(Some(&day), Some(RECEIVABLE_VERSION), 0, 0, total),
        row(Some(&day), None, 1, total, total),
    ];
    if cube {
        rows.push(row(None, Some(CASH_VERSION), 2, total, 0));
        rows.push(row(None, Some(RECEIVABLE_VERSION), 2, 0, total));
    }
    rows.push(row(None, None, 3, total, total));
    exact(page, json!({"partialScope":false,"rows":rows}))
}
/// Check both the strict and sealed versions of the same scoped read.
async fn restricted(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    day: u8,
    cube: bool,
    amount: Option<i64>,
) -> Check {
    problem(
        q.execute(c, request(day, cube, false))
            .await
            .err()
            .ok_or("partial disclosure")?,
        403,
        PARTIAL,
    );
    sealed(q.execute(c, request(day, cube, true)).await?, amount)
}
/// Check all cases on the real port, including A vs A+B and A+C.
/// Subtracting the C-only subtotal from the B+C subtotal would identify party four.
pub async fn verify(q: &dyn SemanticQuery, owner: &TenantCtx) -> Check {
    let ab = format!("{A},{B}");
    let ac = format!("{A},{C}");
    let bc = format!("{B},{C}");
    for cube in [false, true] {
        for (day, total) in [
            (1, 100),
            (2, 100),
            (3, 100),
            (4, 100),
            (5, 100),
            (6, 100),
            (7, 107),
            (8, 100),
            (9, 101),
        ] {
            full(
                q.execute(owner, request(day, cube, false)).await?,
                day,
                cube,
                total,
            )?;
        }
        for sensitive in [false, true] {
            for (day, amount) in [
                (1, None),
                (2, Some(100)),
                (3, Some(100)),
                (4, None),
                (5, Some(100)),
            ] {
                restricted(q, &reader(owner, B, sensitive), day, cube, amount).await?;
            }
            for dirs in [A, B, ""] {
                restricted(q, &reader(owner, dirs, sensitive), 6, cube, Some(100)).await?;
            }
            for (dirs, amount) in [(A, None), (&ab, Some(100)), (&ac, None)] {
                restricted(q, &reader(owner, dirs, sensitive), 7, cube, amount).await?;
            }
            for (dirs, day, n) in [(&ab, 6, 100), (&bc, 7, 107)] {
                full(
                    q.execute(&reader(owner, dirs, sensitive), request(day, cube, false))
                        .await?,
                    day,
                    cube,
                    n,
                )?;
            }
        }
        for dirs in ["*", A] {
            let c = reader(owner, dirs, false);
            restricted(q, &c, 8, cube, Some(100)).await?;
            restricted(q, &c, 9, cube, None).await?;
        }
    }
    let mut bad = request(1, false, false);
    bad.filters = json!({"currency":"USD","bookCode":"MGMT"});
    problem(
        q.execute(owner, bad).await.err().ok_or("unbounded")?,
        400,
        "aifina.analytics.period_scope_required",
    );
    Ok(())
}
/// A peer with its own posting must never see the owner's facts or partial flag.
pub async fn isolated(q: &dyn SemanticQuery, c: &TenantCtx, total: i64) -> Check {
    full(
        q.execute(c, request(12, false, false)).await?,
        12,
        false,
        total,
    )?;
    exact(
        q.execute(&reader(c, B, false), request(3, false, true))
            .await?,
        json!({"partialScope":false,"rows":[]}),
    )
}

/// Grow one dedicated two-leg fixture to 4,998 leaves plus day and grand
/// total. One further leaf must reject the entire query before pagination.
pub async fn cells(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    insert: impl AsyncFn(String) -> Check,
) -> Check {
    for (first, last) in [(10000, 14995), (14996, 14996)] {
        let sql=format!("WITH RECURSIVE numbers(i) AS (SELECT {first} UNION ALL SELECT i+1 FROM numbers WHERE i<{last})
        INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,period_id,account_version_id,currency,
        turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry,direction_id)
        SELECT org_id,'jln_01J000000000000000000'||i,'jln_01J000000000000000000'||i,id,book_code,occurred_on,
        'acv_01J000000000000000000'||i,functional_currency,1,1,sequence%16,sequence,is_sensitive_entry,direction_id
        FROM fin_journal_entry CROSS JOIN numbers WHERE org_id='{}' AND occurred_on='2026-03-12'",c.org_id);
        insert(sql).await?;
        let result = q.execute(c, request(12, false, false)).await;
        if first == 10000 {
            let page = result?;
            assert!(page.next_cursor.is_some());
            assert_eq!(page.data["rows"].as_array().ok_or("no page")?.len(), 20);
            assert_eq!(page.data["rows"][0]["turnoverDr"], money(11));
        } else {
            problem(
                result.err().ok_or("published 5,001 cells")?,
                422,
                "aifina.analytics.cost_ceiling_exceeded",
            );
        }
    }
    Ok(())
}
