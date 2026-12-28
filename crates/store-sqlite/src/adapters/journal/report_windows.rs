//! Exercise the real read plan and audit with large groups of tied sort keys.
use super::*;
use crate::adapters::journal::analytics::LedgerRead;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use aifina_testkit::report_delivery_scenario::card;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn post(conn: &Connection, ctx: &TenantCtx, day: &str, block: Option<i64>) -> Check {
    let entry = JournalEntryId::generate();
    let mut fixture = JournalFixture::new(
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        entry.as_str(),
        day,
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    fixture.currency = "USD";
    let sql = fixture.sql()?;
    conn.execute_batch(&sql.headers)?;
    if let Some(block) = block {
        // Populate only the read model using the generated STRICT tables and balance seal.
        // Same account on both sides makes 6,000 lines tie on date and sequence.
        let inserted = conn.execute(
            "WITH RECURSIVE legs(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM legs WHERE n<6000)
             INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,
                account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry)
             SELECT printf('jln_%026d',n+?4),?1,1,?2,'MGMT',n,
                CASE WHEN n%2=1 THEN 'debit' ELSE 'credit' END,?3,1,'USD',1,0,0,0 FROM legs",
             params![ctx.org_id.as_str(),entry.as_str(),CASH_VERSION,block*6000])?;
        assert_eq!(inserted, 6_000);
    } else {
        conn.execute_batch(&sql.lines)?;
        conn.execute_batch(&sql.pairs)?;
    }
    conn.execute_batch(&sql.seals)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn rss(field: &str) -> Check<u64> {
    Ok(std::fs::read_to_string("/proc/self/status")?
        .lines()
        .find_map(|s| s.strip_prefix(field))
        .ok_or("RSS field")?
        .split_whitespace()
        .next()
        .ok_or("RSS value")?
        .parse()?)
}

#[test]
fn pinned_card_seeks_past_fifty_thousand_tied_lines() -> Check {
    // VmHWM is process-wide. Do not mix in parallel library tests.
    #[cfg(target_os = "linux")]
    if std::env::var_os("AIFINA_CARD_RSS_CHILD").is_none() {
        let name = std::thread::current().name().ok_or("test name")?.to_owned();
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name, "--nocapture"])
            .env("AIFINA_CARD_RSS_CHILD", "1")
            .status()?;
        assert!(status.success());
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    let conn = Connection::open(dir.path().join("journal.db"))?;
    conn.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;")?;
    for t in baseline_table_specs() {
        conn.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&t)?)?;
    }
    let ctx = aifina_testkit::human_ctx("owner");
    let other = aifina_testkit::human_ctx("owner");
    for c in [&ctx, &other] {
        conn.execute_batch(&cash_and_receivable_accounts(c.org_id.as_str(), "USD"))?;
    }
    post(&conn, &other, "2026-03-01", None)?;
    post(&conn, &ctx, "2026-03-20", None)?;
    for block in 0..10 {
        post(&conn, &ctx, "2026-03-05", Some(block))?;
    }
    conn.execute_batch("COMMIT; BEGIN IMMEDIATE;")?;
    let read = |q| LedgerRead::compile(&ctx, q)?.execute(&conn, &ctx);
    let mut q = card();
    q.limit = 256;
    let id = |n| format!("jln_{n:026}");
    let cursor = |n| format!("11/2026-03-05/{:020}|{}", 2 + (n - 1) / 6000, id(n));

    #[cfg(target_os = "linux")]
    let before = rss("VmRSS:")?;
    let first = read(q.clone())?;
    assert_eq!(first.data["rows"][0]["lineId"], id(1));
    assert_eq!(first.next_cursor, Some(cursor(256)));
    conn.execute_batch("COMMIT; BEGIN IMMEDIATE;")?;
    post(&conn, &ctx, "2026-03-06", None)?;
    conn.execute_batch("COMMIT; BEGIN IMMEDIATE;")?;
    q.cursor = first.next_cursor;
    // Retain the first page with its pin, then replace each subsequent
    // window as a scrolling client does.
    let second = read(q.clone())?;
    assert_eq!(second.next_cursor, Some(cursor(512)));
    assert_eq!(second.data["rows"][0]["lineId"], id(257));
    drop(second);

    q.cursor = Some(cursor(5_999));
    let crossing = read(q.clone())?;
    assert_eq!(crossing.data["rows"][0]["lineId"], id(6_000));
    assert_eq!(crossing.data["rows"][1]["lineId"], id(6_001));
    assert_eq!(crossing.next_cursor, Some(cursor(6_255)));
    drop(crossing);
    q.cursor = Some(cursor(49_999));
    let deep = read(q.clone())?;
    assert_eq!(deep.data["rows"][0]["lineId"], id(50_000));
    assert_eq!(deep.next_cursor, Some(cursor(50_255)));
    assert_eq!(read(q.clone())?.data, deep.data);
    drop(deep);
    q.cursor = Some(cursor(59_745));
    let last = read(q.clone())?;
    assert_eq!(last.data["pinnedWatermark"], "11");
    assert_eq!(last.data["rows"][254]["lineId"], id(60_000));
    assert_eq!(last.data["rows"][255]["occurredOn"], "2026-03-20");
    assert_eq!(last.next_cursor, None);
    q.filters["pinnedWatermark"] = json!("12");
    assert_eq!(read(q.clone()).expect_err("pin mismatch").status, 422);
    q.filters["pinnedWatermark"] = json!("11");
    q.cursor = Some(format!("11/2026-03-05/2|{}", id(1)));
    assert_eq!(read(q).expect_err("noncanonical cursor").status, 422);
    #[cfg(target_os = "linux")]
    {
        let peak = rss("VmHWM:")?;
        let delta = peak.saturating_sub(before);
        eprintln!("CARD_RSS_KIB baseline={before} peak={peak} growth={delta}");
        assert!(delta < 32 * 1024);
    }
    // Studio requests a separate pinned OSV footer after every page. Include
    // both signed cell memberships and the later post in this memory test.
    let mut footer = card();
    footer.view_key = "reports.account_osv".into();
    footer.filters["pinnedWatermark"] = first.data["pinnedWatermark"].clone();
    let totals = read(footer)?;
    assert_eq!(totals.data["pinnedWatermark"], "11");
    let rows = totals.data["rows"].as_array().ok_or("footer rows")?;
    assert_eq!(rows.len(), 1);
    let cash = &rows[0];
    for (field, minor) in [
        ("openingDr", "0"),
        ("openingCr", "0"),
        ("turnoverDr", "40000"),
        ("turnoverCr", "30000"),
        ("closingDr", "10000"),
        ("closingCr", "0"),
    ] {
        assert_eq!(
            cash[field],
            json!({"minor":minor,"currency":"USD"}),
            "{field}"
        );
    }
    for field in ["debitToken", "creditToken"] {
        assert!(
            cash[field]
                .as_str()
                .ok_or("cell token")?
                .starts_with("aifina://drilldown/v1?payload=")
        );
    }
    #[cfg(target_os = "linux")]
    {
        let peak = rss("VmHWM:")?;
        let delta = peak.saturating_sub(before);
        eprintln!("CARD_WITH_FOOTER_RSS_KIB baseline={before} peak={peak} growth={delta}");
        assert!(delta < 32 * 1024);
    }
    Ok(())
}

#[test]
fn single_row_batches_preserve_statements_and_signed_membership() -> Check {
    use crate::adapters::tax::transaction::Transaction;
    use aifina_analytics::adapters::reports::{JournalScan, Report};
    use futures_util::FutureExt;
    use std::num::NonZeroU16;

    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;")?;
    for t in baseline_table_specs() {
        conn.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&t)?)?;
    }
    let ctx = aifina_testkit::human_ctx("owner");
    conn.execute_batch(&cash_and_receivable_accounts(ctx.org_id.as_str(), "USD"))?;
    for day in ["2026-02-10", "2026-03-20", "2026-03-05"] {
        post(&conn, &ctx, day, None)?;
    }
    let mut q = card();
    q.limit = 20;
    q.filters["roles"] =
        json!({"acc_01J00000000000000000000051":"cash","acc_01J00000000000000000000062":"revenue"});
    let compare = |q: QueryRequest| -> Check<serde_json::Value> {
        let expected = LedgerRead::compile(&ctx, q.clone())?.execute(&conn, &ctx)?;
        let p = Report::compile(&ctx, q)?;
        let page = JournalScan::SQLITE
            .with_batch_size(NonZeroU16::MIN)
            .read(&mut Transaction(&conn), &ctx, &p, 3)
            .now_or_never()
            .ok_or("pending read")??;
        assert_eq!(page.data, expected.data);
        Ok(page.data["rows"].clone())
    };
    for (view, field, expected) in [
        ("reports.pnl", "netIncome", "20000"),
        ("reports.balance", "assets", "30000"),
        ("reports.cashflow", "changeInCash", "20000"),
        ("reports.chess", "amount", "20000"),
        ("reports.analysis", "amount", "20000"),
        ("reports.account_osv", "openingDr", "10000"),
    ] {
        q.view_key = view.into();
        let rows = compare(q.clone())?;
        assert_eq!(rows[0][field]["minor"], expected, "{view}");
    }
    q.view_key = "reports.account_osv".into();
    let account = compare(q.clone())?[0].clone();
    q.view_key = "reports.osv".into();
    let all = compare(q.clone())?;
    assert_eq!(all.as_array().ok_or("osv rows")?.len(), 2);
    assert_eq!(account, all[0]);
    q.filters["token"] = account["debitToken"].clone();
    q.view_key = "reports.drilldown".into();
    let rows = compare(q)?;
    assert_eq!(rows.as_array().ok_or("missing rows")?.len(), 2);
    Ok(())
}
