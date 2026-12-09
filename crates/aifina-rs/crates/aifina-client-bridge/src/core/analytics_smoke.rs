//! Sealed postings traverse the production native command and semantic query dispatchers.
use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{JournalEntryId, OrgId, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_store_sqlite::adapters::journal::analytics::{VIEW, compact};
use aifina_testkit::{
    document_scenario::Call,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
};
use serde_json::{Value, json};

#[tokio::test]
async fn analytics_smoke_report_smoke_native_post_and_compact()
-> Result<(), Box<dyn std::error::Error>> {
    let (_root, _db, _seal, org, init) = initialize().await?;
    let host = &init.core.engine.host;
    let tx = host.begin_immediate_write().await?;
    let foreign = OrgId::generate();
    for owner in [&org, &foreign] {
        tx.conn()?
            .execute_batch(&cash_and_receivable_accounts(owner.as_str(), "EUR"))?;
    }
    let id = JournalEntryId::generate();
    let mut fixture = JournalFixture::new(
        foreign.as_str(),
        "operator",
        id.as_str(),
        "2026-03-06",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    fixture.currency = "EUR";
    tx.conn()?.execute_batch(&fixture.sql()?.complete())?;
    tx.commit()?;
    let post = async |amount, tag: &str| -> Result<(), Box<dyn std::error::Error>> {
        let id = JournalEntryId::generate();
        let mut f = JournalFixture::new(
            org.as_str(),
            "operator",
            id.as_str(),
            "2026-03-06",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        f.amount = amount;
        f.currency = "EUR";
        dispatch_command(
            &init.core,
            envelope(
                &org,
                Call::new(
                    "ledger.post_manual_memo",
                    tag,
                    serde_json::to_value(f.posting()?)?,
                ),
            )?,
        )
        .await?;
        Ok(())
    };
    let verify = async |expected: i64| -> Result<(), Box<dyn std::error::Error>> {
        let filters = json!({"bookCode":"MGMT","period":{"start":"2026-03-01","end":"2026-03-31"},"currency":"EUR","grouping":"cube"});
        let raw =
            query_metadata(&init.core, VIEW.into(), canonicalize_jcs_string(&filters)?).await?;
        let page: Value = serde_json::from_str(&raw)?;
        let rows = page["rows"].as_array().ok_or("missing rows")?;
        assert_eq!(
            rows.iter()
                .map(|r| r["grpMask"].as_i64())
                .collect::<Vec<_>>(),
            [Some(0), Some(0), Some(1), Some(2), Some(2), Some(3)]
        );
        let tx = host.begin_immediate_write().await?;
        let (dr,cr):(i64,i64)=tx.conn()?.query_row("SELECT sum(CASE WHEN side='debit' THEN base_amount_minor ELSE 0 END),sum(CASE WHEN side='credit' THEN base_amount_minor ELSE 0 END) FROM fin_journal_line WHERE org_id=?1 AND book_code='MGMT'",[org.as_str()],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!((dr, cr), (expected, expected));
        let direct = json!({"period":null,"accountVersionId":null,"grpMask":3,"turnoverDr":{"minor":dr.to_string(),"currency":"EUR"},"turnoverCr":{"minor":cr.to_string(),"currency":"EUR"}});
        assert_eq!(
            canonicalize_jcs_bytes(&direct)?,
            canonicalize_jcs_bytes(&rows[5])?
        );
        Ok(())
    };
    post(125, "first-turnover").await?;
    verify(125).await?;
    let publish = async || -> Result<usize, Box<dyn std::error::Error>> {
        let tx = host.begin_immediate_write().await?;
        let n = compact(&tx, &org)?;
        tx.commit()?;
        Ok(n)
    };
    assert_eq!(publish().await?, 2);
    post(25, "second-turnover").await?;
    verify(150).await?;
    assert_eq!(publish().await?, 2);
    assert_eq!(publish().await?, 0);
    verify(150).await?;
    let read = async |key: &str, f: &Value| -> Result<Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_str(
            &query_metadata(&init.core, key.into(), canonicalize_jcs_string(f)?).await?,
        )?)
    };
    let mut f = json!({"bookCode":"MGMT","period":{"start":"2026-03-01","end":"2026-03-31"},"currency":"EUR"});
    let osv = read("reports.osv", &f).await?;
    let cash = &osv["rows"][0];
    assert_eq!(cash["turnoverDr"]["minor"], "150");
    let chess = read("reports.chess", &f).await?;
    assert_eq!(chess["rows"][0]["amount"], cash["turnoverDr"]);
    let mut classified = f.clone();
    classified["roles"] =
        json!({"acc_01J00000000000000000000051":"cash","acc_01J00000000000000000000062":"revenue"});
    for (view, field) in [
        ("reports.pnl", "netIncome"),
        ("reports.cashflow", "indirect"),
        ("reports.balance", "equity"),
    ] {
        assert_eq!(
            read(view, &classified).await?["rows"][0][field],
            cash["turnoverDr"]
        );
    }
    f["accountId"] = cash["accountId"].clone();
    f["token"] = cash["debitToken"].clone();
    let detail = read("reports.drilldown", &f).await?;
    assert_eq!(
        detail["rows"]
            .as_array()
            .ok_or("missing drilldown")?
            .iter()
            .map(|r| r["amount"]["minor"]
                .as_str()
                .ok_or("amount")?
                .parse::<i64>()
                .map_err(|_| "invalid amount"))
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .sum::<i64>(),
        150
    );
    f["limit"] = 1.into();
    let first = read("reports.card", &f).await?;
    f["cursor"] = first["nextCursor"].clone();
    post(300, "outside-page").await?;
    let next = read("reports.card", &f).await?;
    assert_eq!(next["rows"][0]["amount"]["minor"], "25");
    assert_eq!(next["pinnedWatermark"], first["pinnedWatermark"]);
    assert!(next["nextCursor"].is_null());
    Ok(())
}

#[tokio::test]
async fn grid_window_smoke_native() -> Result<(), Box<dyn std::error::Error>> {
    use crate::api::{fetch_grid_window, open_grid_session};
    let (_root, _db, _seal, org, init) = initialize().await?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    tx.conn()?
        .execute_batch(&aifina_testkit::journal_grid::seed(&org)?)?;
    tx.commit()?;
    let form = crate::api::open_form_session(&init.core, "ledger.manual_memo".into(), None).await?;
    let op = json!({"rowId":"row_01J00000000000000000000051","field":"amount","clientOpId":"cmd_01J00000000000000000000051","value":{"minor":"47","currency":"EUR"}});
    let ack: Value = serde_json::from_str(&crate::api::apply_form_edit(
        &form,
        canonicalize_jcs_string(&op)?,
    )?)?;
    assert_eq!(ack["ackClientOpId"], op["clientOpId"]);
    assert_eq!(ack["patch"][0]["value"], op["value"]);
    let handle = open_grid_session(&init.core, "reports.card".into()).await?;
    let oversized = aifina_testkit::journal_grid::request(81);
    assert_eq!(
        fetch_grid_window(&handle, canonicalize_jcs_string(&oversized)?)
            .await
            .err()
            .ok_or("oversized window accepted")?
            .status,
        422
    );
    aifina_testkit::journal_grid::verify(async |q| {
        let wire = fetch_grid_window(&handle, canonicalize_jcs_string(&q)?).await?;
        Ok(serde_json::from_str(&wire)?)
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn dual_persona_smoke_native() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _db, _seal, org, init) = initialize().await?;
    let read = async |key: &str| -> Result<Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_str(
            &crate::api::fetch_ui_schema_v2(&init.core, key.into()).await?,
        )?)
    };
    let tx = init.core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [org.as_str()],
    )?;
    tx.commit()?;
    assert_eq!(
        read("studio.shell").await?["destinations"]
            .as_array()
            .ok_or("destinations")?
            .len(),
        2
    );
    let chief = read("studio.chief_workbench").await?;
    assert_eq!(
        chief["screen"]["bindings"]["page_root"]["layout"],
        "detail-split"
    );
    assert_eq!(read("studio.palette?missing").await?["items"], json!([]));
    let owner = read("studio.owner_cockpit").await?;
    assert_eq!(
        owner["screen"]["bindings"]["tax_reserve"]["intent"],
        "neutral"
    );
    Ok(())
}
