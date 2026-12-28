use super::*;
use aifina_core::{AccountId, JournalEntryId, PrefixedUlid};
use aifina_store_sqlite::rusqlite::Connection;
use aifina_testkit::journal_fixture::JournalFixture;

fn post_tax_credit(db: &Connection, org: &str, code: &str, amount: i64) -> Result<(), Error> {
    let account = AccountId::generate();
    let version = PrefixedUlid::generate("acv")?;
    db.execute(
        "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
        VALUES(?1,?2,1,?3,'SHARED','active','RUB','2026-01-01')",
        [org, account.as_str(), code],
    )?;
    db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
        VALUES(?1,?2,1,?3,?4,'balance','active',TRUE,'{}','/','2026-01-01',1)",[org,version.as_str(),account.as_str(),code])?;
    let credit = aifina_testkit::journal_fixture::CASH_VERSION;
    let entry = JournalEntryId::generate();
    let mut posting = JournalFixture::new(
        org,
        "operator",
        entry.as_str(),
        "2026-06-05",
        version.as_str(),
        credit,
    );
    posting.amount = amount;
    posting.statutory = true;
    db.execute_batch(&posting.sql()?.complete())?;
    Ok(())
}

#[tokio::test]
async fn forecast_snapshot_http_reads_exact_immutable_quantiles() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let org = f.org.as_str();
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let account: String = db.query_row(
        "SELECT id FROM fin_account WHERE org_id=?1 AND code='51' AND book_scope='RSBU'",
        [org],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        [
            org,
            &json!({"bankLedgerAccounts":{f.account.as_str():account}}).to_string(),
        ],
    )?;
    db.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
        VALUES(?1,?2,?3,'2026-06-05','RUB',40000000,0,0,40000000,40000000,0,0,'RECONCILED')",[org,PaymentId::generate().as_str(),f.account.as_str()])?;
    db.execute_batch(&aifina_testkit::journal_fixture::cash_and_receivable_accounts(
        org, "RUB",
    ))?;
    db.execute("INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
        VALUES(?1,?2,?3,'2026-01-01',1,?4)",[org,PrefixedUlid::generate("inf")?.as_str(),f.account.as_str(),
        &json!({"art76Frozen":{"minor":"5000000","currency":"RUB"},"irreducibleMin":{"minor":"0","currency":"RUB"},"fullDebitStop":false}).to_string()])?;
    let tax = PrefixedUlid::generate("tax")?;
    let jur = PrefixedUlid::generate("jur")?;
    db.execute("INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
        VALUES(?1,?2,1,'VAT','2026-05','2026-06-28',80000000,'ACCRUED',?3)",[org,tax.as_str(),PrefixedUlid::generate("tax")?.as_str()])?;
    db.execute("INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
        VALUES(?1,1,'2026-01-01',1,'COUNTRY','RU','/RU','{}')",[jur.as_str()])?;
    for (date, kind) in [("2026-06-28", "WEEKEND"), ("2026-06-29", "WORKING")] {
        db.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
            VALUES(?1,?2,1,'2026-01-01',1,?3,?4,2026,?5)",[PrefixedUlid::generate("cal")?.as_str(),jur.as_str(),date,kind,PrefixedUlid::generate("src")?.as_str()])?;
    }
    post_tax_credit(db, org, "68.90", 15_000_000)?;
    post_tax_credit(db, org, "68.90.P", 20_000_000)?;
    tx.commit()?;
    let query = "/api/v1/treasury/forecast?asOfDay=2026-06-05&currency=RUB&horizonDays=30";
    let args = json!({"asOfDay":"2026-06-05","currency":"RUB","horizonDays":30});
    assert_eq!(call(&f.app, query, None, "").await?.0, 403);
    f.state
        .register_bearer_session("operator", super::treasury::finance_session(&f)?);
    let (status, raw) = call(&f.app, query, None, "").await?;
    assert_eq!(status, 404, "{}", String::from_utf8_lossy(&raw));
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/treasury/forecast",
        Some(&args),
        "",
        "forecast-closing-june",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let receipt: Value = serde_json::from_slice(&raw)?;
    let snap_id = receipt["data"]["aggregateId"]
        .as_str()
        .ok_or("aggregateId")?
        .to_owned();
    let mut prior = None;
    for path in [query.to_owned(), format!("{query}&snapshotId={snap_id}")] {
        let (status, raw) = call(&f.app, &path, None, "").await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
        let envelope: Value = serde_json::from_slice(&raw)?;
        assert_eq!(raw, canonicalize_jcs_bytes(&envelope)?);
        let snap = &envelope["data"];
        assert_eq!(snap["id"], snap_id.as_str());
        assert_eq!(snap["orgId"], org);
        assert!(
            snap["permissionsVersion"]
                .as_str()
                .is_some_and(|v| v.starts_with('p'))
        );
        assert!(snap["policyEpoch"].as_u64().is_some());
        assert_eq!(snap["freshness"], "2026-06-05T23:59:59Z");
        assert_eq!(snap["minimumDay"], "2026-06-29");
        let money = |minor: &str| json!({"currency":"RUB","minor":minor});
        assert_eq!(snap["freeCashB0"], money("35000000"));
        assert_eq!(snap["ensUpcomingReserve"], money("65000000"));
        assert_eq!(snap["minBalance"]["p50"], money("-30000000"));
        let daily = snap["dailySeries"].as_array().ok_or("dailySeries")?;
        assert_eq!(daily.len(), 30);
        assert_eq!(daily[22]["p50"], money("35000000"));
        assert_eq!(daily[23]["day"], "2026-06-29");
        assert_eq!(daily[23]["p50"], money("-30000000"));
        assert!(
            snap["drilldownTrace"]
                .as_array()
                .ok_or("trace")?
                .iter()
                .any(|e| e["sourceId"] == tax.as_str()
                    && e["day"] == "2026-06-29"
                    && e["contribution"]["p50"] == money("-65000000"))
        );
        let bytes = canonicalize_jcs_bytes(snap)?;
        if let Some(first) = prior.replace(bytes.clone()) {
            assert_eq!(first, bytes);
        }
    }
    // Fail-closed: unknown pinned snapshotId must return 404 without falling back to latest.
    let (status, raw) = call(
        &f.app,
        &format!("{query}&snapshotId=pay_01J00000000000000000000999"),
        None,
        "",
    )
    .await?;
    assert_eq!(status, 404, "{}", String::from_utf8_lossy(&raw));
    // Negative: invalid snapshotId rejected with 422.
    let (status, raw) = call(&f.app, &format!("{query}&snapshotId=bad!id"), None, "").await?;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&raw));
    // Negative: POST generate must reject snapshotId (strict CashGapForecastQuery).
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/treasury/forecast",
        Some(
            &json!({"asOfDay":"2026-06-05","currency":"RUB","horizonDays":30,"snapshotId":snap_id}),
        ),
        "",
        "forecast-reject-pin-on-post",
    )
    .await?;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&raw));
    let tx = f.host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT COUNT(*) FROM trs_cash_forecast_snap WHERE org_id=?1",
            [org],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn day_composition_http_pins_snapshot_guards_and_returns_pages() -> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let org = f.org.as_str();
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let account: String = db.query_row(
        "SELECT id FROM fin_account WHERE org_id=?1 AND code='51' AND book_scope='RSBU'",
        [org],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        [
            org,
            &json!({"bankLedgerAccounts":{f.account.as_str():account}}).to_string(),
        ],
    )?;
    db.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
        VALUES(?1,?2,?3,'2026-06-05','RUB',40000000,0,0,40000000,40000000,0,0,'RECONCILED')",[org,PaymentId::generate().as_str(),f.account.as_str()])?;
    db.execute_batch(&aifina_testkit::journal_fixture::cash_and_receivable_accounts(
        org, "RUB",
    ))?;
    db.execute("INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
        VALUES(?1,?2,?3,'2026-01-01',1,?4)",[org,PrefixedUlid::generate("inf")?.as_str(),f.account.as_str(),
        &json!({"art76Frozen":{"minor":"5000000","currency":"RUB"},"irreducibleMin":{"minor":"0","currency":"RUB"},"fullDebitStop":false}).to_string()])?;
    let tax = PrefixedUlid::generate("tax")?;
    let jur = PrefixedUlid::generate("jur")?;
    db.execute("INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
        VALUES(?1,?2,1,'VAT','2026-05','2026-06-28',80000000,'ACCRUED',?3)",[org,tax.as_str(),PrefixedUlid::generate("tax")?.as_str()])?;
    db.execute("INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
        VALUES(?1,1,'2026-01-01',1,'COUNTRY','RU','/RU','{}')",[jur.as_str()])?;
    for (date, kind) in [("2026-06-28", "WEEKEND"), ("2026-06-29", "WORKING")] {
        db.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
            VALUES(?1,?2,1,'2026-01-01',1,?3,?4,2026,?5)",[PrefixedUlid::generate("cal")?.as_str(),jur.as_str(),date,kind,PrefixedUlid::generate("src")?.as_str()])?;
    }
    post_tax_credit(db, org, "68.90", 15_000_000)?;
    post_tax_credit(db, org, "68.90.P", 20_000_000)?;
    tx.commit()?;

    // Unauthenticated / missing bearer rejected with 403 before registering a session.
    let base = "/api/v1/treasury/forecast/day-composition?asOfDay=2026-06-05&horizonDays=30&currency=RUB&day=2026-06-29";
    assert_eq!(call(&f.app, base, None, "").await?.0, 403);

    // Generate snapshot under finance session, then verify Owner persona reads composition.
    f.state
        .register_bearer_session("operator", super::treasury::finance_session(&f)?);
    let args = json!({"asOfDay":"2026-06-05","currency":"RUB","horizonDays":30});
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/treasury/forecast",
        Some(&args),
        "",
        "forecast-day-comp-seed",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let receipt: Value = serde_json::from_slice(&raw)?;
    let snap_id = receipt["data"]["aggregateId"]
        .as_str()
        .ok_or("aggregateId")?
        .to_owned();

    // Owner persona (treasury.calendar.read without doc.primary.read) can read day composition.
    let owner_session = super::treasury::persona_session(&f, aifina_authz::PersonaId::Owner)?;
    let epoch = owner_session.policy_epoch;
    let scope_tok = owner_session.visible_direction_ids.clone();
    f.state.register_bearer_session("operator", owner_session);

    let (status, raw) = call(
        &f.app,
        &format!("{base}&snapshotId={snap_id}&expectedOrgId={org}&expectedPolicyEpoch={epoch}&expectedScope={scope_tok}&expectedPurpose=cash_day_composition&expectedScenario=p50&offset=0&limit=1"),
        None,
        "",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let envelope: Value = serde_json::from_slice(&raw)?;
    assert_eq!(raw, canonicalize_jcs_bytes(&envelope)?);
    let data = &envelope["data"];
    assert_eq!(data["snapshotId"], snap_id.as_str());
    assert_eq!(data["orgId"], org);
    assert_eq!(data["permissionsVersion"], format!("p{epoch}"));
    assert_eq!(data["policyEpoch"], epoch);
    assert_eq!(data["day"], "2026-06-29");
    assert_eq!(
        data["dayNetFlow"],
        json!({"currency":"RUB","minor":"-65000000"})
    );
    assert_eq!(data["totalCount"], 1);
    assert_eq!(data["offset"], 0);
    assert_eq!(data["endOffset"], 1);
    assert_eq!(data["hasMore"], false);
    assert_eq!(data["complete"], true);
    assert!(
        data["items"]
            .as_array()
            .ok_or("items")?
            .iter()
            .any(|e| e["sourceId"] == tax.as_str())
    );

    // Negative: continuation without snapshotId rejected with 422.
    assert_eq!(
        call(&f.app, &format!("{base}&offset=1"), None, "").await?.0,
        422
    );
    // Negative: out-of-range offset rejected with 422.
    assert_eq!(
        call(
            &f.app,
            &format!("{base}&snapshotId={snap_id}&offset=5&limit=1"),
            None,
            ""
        )
        .await?
        .0,
        422
    );
    // Negative: unknown snapshotId returns 404.
    assert_eq!(
        call(
            &f.app,
            &format!("{base}&snapshotId=pay_01J00000000000000000000999"),
            None,
            ""
        )
        .await?
        .0,
        404
    );
    // Negative: missing day returns 404.
    assert_eq!(
        call(
            &f.app,
            &format!("/api/v1/treasury/forecast/day-composition?asOfDay=2026-06-05&horizonDays=30&currency=RUB&day=2026-05-01&snapshotId={snap_id}"),
            None,
            "",
        )
        .await?
        .0,
        404
    );
    // Negative: org/epoch/scope mismatch rejected with 403.
    assert_eq!(
        call(
            &f.app,
            &format!("{base}&snapshotId={snap_id}&expectedOrgId=org_01J00000000000000000000999"),
            None,
            ""
        )
        .await?
        .0,
        403
    );
    assert_eq!(
        call(
            &f.app,
            &format!(
                "{base}&snapshotId={snap_id}&expectedPolicyEpoch={}",
                epoch + 99
            ),
            None,
            ""
        )
        .await?
        .0,
        403
    );
    assert_eq!(
        call(
            &f.app,
            &format!("{base}&snapshotId={snap_id}&expectedScope=dir_other"),
            None,
            ""
        )
        .await?
        .0,
        403
    );
    // Read-only invariant: still exactly one forecast snapshot.
    let tx = f.host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT COUNT(*) FROM trs_cash_forecast_snap WHERE org_id=?1",
            [org],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}
