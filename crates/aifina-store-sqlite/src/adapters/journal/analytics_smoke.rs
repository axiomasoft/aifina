//! Exercise two-leg protection and the read audit on an installed SQLite journal.
use super::analytics::{VIEW, query};
use aifina_analytics::turnover::Turnover;
use aifina_core::*;
use aifina_ports::QueryRequest;
use aifina_testkit::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
use rusqlite::{Connection, params};
use serde_json::json;

#[test]
fn analytics_smoke_report_smoke_two_leg_scope_and_audit() -> Result<(), Box<dyn std::error::Error>>
{
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let mut ctx = aifina_testkit::human_ctx("owner");
    conn.execute_batch(&cash_and_receivable_accounts(ctx.org_id.as_str(), "EUR"))?;
    let dir = PrefixedUlid::generate("dir")?;
    conn.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Unit','unit',1,'/')",params![ctx.org_id.as_str(),dir.as_str()])?;
    let post = |ctx: &TenantCtx, minor| -> Result<(), Box<dyn std::error::Error>> {
        let party = PartyId::generate();
        conn.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'org','Party','party','{}',1,0,'/')",params![ctx.org_id.as_str(),party.as_str()])?;
        let id = JournalEntryId::generate();
        let mut f = JournalFixture::new(
            ctx.org_id.as_str(),
            ctx.actor_id.as_str(),
            id.as_str(),
            "2026-03-06",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        f.amount = minor;
        f.currency = "EUR";
        let mut posting = f.posting()?;
        for l in &mut posting.entries[0].lines {
            l.leg.hot_slots.party_id = Some(party.clone());
        }
        // Restrict only the credit leg. The debit must enter the same sealed contour.
        posting.entries[0].lines[1].leg.hot_slots.direction_id = Some(dir.clone());
        let mut writer = ctx.clone();
        writer.correlation_id = CommandReceiptId::generate();
        super::dispatch(
            &conn,
            &writer,
            "ledger.post_manual_memo",
            &serde_json::to_value(posting)?,
            id.as_str(),
            2000,
        )?;
        Ok(())
    };
    let plan = |policy| {
        Turnover::compile(&QueryRequest {
            view_key: VIEW.into(),
            filters: json!({"period":{"start":"2026-03-01","end":"2026-03-31"},"currency":"EUR","bookCode":"MGMT","partialPolicy":policy}),
            cursor: None,
            limit: 20,
        })
    };
    let sealed = plan("sealed_contour_partial")?;
    let mut restricted = ctx.clone();
    restricted.visible_direction_ids.clear();
    restricted.read_sensitive = false;
    post(&ctx, 50)?;
    post(&ctx, 25)?;
    assert_eq!(
        query(&conn, &restricted, &plan("reject_on_partial")?)
            .expect_err("partial ledger")
            .status,
        403
    );
    assert_eq!(query(&conn, &restricted, &sealed)?.data["rows"], json!([]));
    post(&ctx, 25)?;
    let money = json!({"minor":"100","currency":"EUR"});
    assert_eq!(
        query(&conn, &restricted, &sealed)?.data["rows"],
        json!([{"scope":"__SEALED__","grpMask":3,"turnoverDr":money,"turnoverCr":money}])
    );
    let report = |ctx: &TenantCtx, key: &str, filters: serde_json::Value| {
        super::analytics::LedgerRead::compile(
            ctx,
            QueryRequest {
                view_key: key.into(),
                filters,
                cursor: None,
                limit: 20,
            },
        )?
        .execute(&conn, ctx)
    };
    let mut filters = json!({"period":{"start":"2026-03-01","end":"2026-03-31"},"bookCode":"MGMT","currency":"EUR"});
    let osv = report(&ctx, "reports.osv", filters.clone())?;
    filters["accountId"] = osv.data["rows"][0]["accountId"].clone();
    filters["token"] = osv.data["rows"][0]["debitToken"].clone();
    let drill = |ctx: &TenantCtx, filters| report(ctx, "reports.drilldown", filters);
    assert_eq!(
        drill(&restricted, filters.clone())
            .expect_err("hidden corresponding leg")
            .status,
        403
    );
    let mut changed = ctx.clone();
    changed.policy_epoch += 1;
    assert_eq!(
        drill(&changed, filters.clone())
            .expect_err("stale policy")
            .status,
        403
    );
    changed = ctx.clone();
    changed.staff_epoch += 1;
    assert_eq!(
        drill(&changed, filters.clone())
            .expect_err("stale staff")
            .status,
        403
    );
    assert_eq!(
        drill(&ctx, json!({"token":false}))
            .expect_err("malformed scope")
            .status,
        403
    );
    let mut foreign = ctx.clone();
    foreign.org_id = OrgId::generate();
    assert_eq!(
        drill(&foreign, filters.clone())
            .expect_err("foreign token")
            .status,
        403
    );
    filters["token"] = format!("{}x", filters["token"].as_str().ok_or("token")?).into();
    assert_eq!(drill(&ctx, filters).expect_err("forged token").status, 403);
    post(&ctx, 150)?;
    assert_eq!(query(&conn, &restricted, &sealed)?.data["rows"], json!([]));
    conn.execute_batch("CREATE TRIGGER reject_read_audit BEFORE INSERT ON authz_read_audit BEGIN SELECT RAISE(ABORT,'audit unavailable'); END;")?;
    assert_eq!(
        query(&conn, &ctx, &sealed)
            .expect_err("no release on failed audit")
            .code,
        "aifina.analytics.audit_obligation_failed"
    );
    ctx.org_id = OrgId::generate();
    ctx.read_sensitive = false;
    assert_eq!(query(&conn, &ctx, &sealed)?.data["rows"], json!([]));
    Ok(())
}

#[path = "report_windows.rs"]
mod report_windows;
