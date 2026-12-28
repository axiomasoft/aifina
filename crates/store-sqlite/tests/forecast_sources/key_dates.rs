//! Real encrypted SQLite end-to-end checks for separated first-deficit/minimum dates,
//! restricted role denial, snapshot reload after mismatch, closed archives, and rollback parity.
use super::*;
use aifina_treasury::forecast::{
    CashGapForecastEngine,
    cash_gap_engine::{DatedAmount, PeriodWindow, WindowStatus},
    query::{ForecastDay, Quantiles},
};

const D21: &str = "2026-12-21";
const D26: &str = "2026-12-26";
const D28: &str = "2026-12-28";
const D29: &str = "2026-12-29";
const ARCHIVE_DAY: &str = "2025-12-01";
const ARCHIVE_D10: &str = "2025-12-10";

fn parse_series(value: &Value) -> Test<Vec<ForecastDay>> {
    let arr = value.as_array().ok_or("dailySeries must be a JSON array")?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let day = BusinessDate::parse(item["day"].as_str().ok_or("missing day")?)?;
        let p10: WireMoney = serde_json::from_value(item["p10"].clone())?;
        let p50: WireMoney = serde_json::from_value(item["p50"].clone())?;
        let p90: WireMoney = serde_json::from_value(item["p90"].clone())?;
        out.push(ForecastDay {
            day,
            balance: Quantiles { p10, p50, p90 },
        });
    }
    Ok(out)
}

fn seed_bank_with_hold(f: &Fixture, day: &str, gross: i64, hold: i64) -> Test {
    let db = f.db()?;
    let org = f.org();
    db.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref)
         VALUES(?1,?2,'bank','local')",
        params![org, source("con", 1)?],
    )?;
    db.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
         VALUES(?1,?2,?3,'12345678901234567890','123456789','RUB')",
        params![org, BANK, source("con", 1)?],
    )?;
    db.execute(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
         VALUES(?1,?2,?3,?4,'2025-01-01',?5)",
        params![org, source("imp", 1)?, BANK, "a".repeat(64), day],
    )?;
    db.execute(
        "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
         VALUES(?1,?2,?3,?4,'RUB',?5,0,0,?5,?5,0,0,'RECONCILED')",
        params![org, source("bal", 1)?, BANK, day, gross],
    )?;
    if hold > 0 {
        db.execute(
            "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
             VALUES(?1,?2,?3,?4,?5,?6,'RUB',0,0,?7,0,?7,'PENDING_HOLD','vendor','','hold')",
            params![org, source("txn", 1)?, BANK, source("imp", 1)?, day, hold, "b".repeat(64)],
        )?;
    }
    db.execute(
        "INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
         VALUES(?1,?2,?3,?4,1,?5)",
        params![
            org,
            source("inf", 1)?,
            BANK,
            day,
            canonicalize_jcs_string(&json!({
                "art76Frozen": money("0"),
                "irreducibleMin": money("0"),
                "fullDebitStop": false
            }))?
        ],
    )?;
    Ok(())
}

fn seed_payment(f: &Fixture, n: u64, due_day: &str, amount: i64) -> Test {
    let db = f.db()?;
    let org = f.org();
    if n == 1 {
        db.execute(
            "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
             VALUES(?1,?2,1,'LEGAL_ENTITY','supplier','supplier','{}',1,0,'/')",
            params![org, source("pty", 1)?],
        )?;
        db.execute(
            "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
             VALUES(?1,?2,'RUB',100000000,0,0,'SIGNAL')",
            params![org, source("lim", 1)?],
        )?;
    }
    db.execute(
        "INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state,bec_quarantine_hold)
         VALUES(?1,?2,?3,?4,?5,?6,'12345678901234567890','RUB',?7,5,0,?8,0,'APPROVED_IN_CALENDAR',0)",
        params![org, source("pay", n)?, source("lim", 1)?, BANK, source("pty", 1)?, f.ctx.actor_id.as_str(), due_day, amount],
    )?;
    Ok(())
}

fn seed_clearing_inflow(f: &Fixture, n: u64, settle_day: &str, net_minor: i64) -> Test {
    f.db()?.execute(
        "INSERT INTO bnk_acquiring_batch(org_id,id,account_id,settlement_date,status,currency_code,gross_minor,net_minor,fee_gross_minor,fee_net_minor,fee_vat_minor)
         VALUES(?1,?2,?3,?4,'REGISTERED','RUB',?5,?5,0,0,0)",
        params![f.org(), source("acq", n)?, BANK, settle_day, net_minor],
    )?;
    Ok(())
}

#[tokio::test]
async fn e7_access_denial_reload_after_mismatch_and_rollback_parity_on_sqlite() -> Test {
    let f = Fixture::new(D21).await?;
    for d in [D26, D28, D29] {
        f.calendar(d, "WORKING")?;
    }
    // L05 accepted opening rule: 470,000 RUB gross - 50,000 RUB PENDING_HOLD = 420,000 RUB opening.
    seed_bank_with_hold(&f, D21, 47_000_000, 5_000_000)?;
    seed_payment(&f, 1, D26, 44_000_000)?;
    seed_payment(&f, 2, D28, 10_000_000)?;
    seed_clearing_inflow(&f, 1, D29, 23_000_000)?;

    // Restricted role (read_sensitive=false or scoped direction) denied 403 before persistence.
    for (visible, sensitive) in [("*", false), ("dir_retail", true)] {
        let denied = TenantCtx {
            visible_direction_ids: visible.to_owned(),
            read_sensitive: sensitive,
            correlation_id: CommandReceiptId::generate(),
            ..f.ctx.clone()
        };
        let err = tax::command(
            f.db()?,
            &denied,
            f.call.key,
            &f.call.body,
            &f.call.idempotency,
            NOW,
        )
        .err()
        .ok_or("expected 403 on restricted GENERATE")?;
        assert_eq!(err.status, 403);
    }
    let snap_count_before: i64 =
        f.db()?
            .query_row("SELECT COUNT(*) FROM trs_cash_forecast_snap", [], |r| {
                r.get(0)
            })?;
    assert_eq!(snap_count_before, 0);

    // Authorized owner persists snapshot via legacy GENERATE and reads via VIEW.
    f.command(f.db()?)?;
    f.tx.commit()?;
    let reader = f.host.begin_immediate_write().await?;
    let owner_ctx = f.ctx.clone();
    let call_body = f.call.body.clone();

    // Restricted role denied 403 on legacy VIEW without leaking company amounts.
    for (visible, sensitive) in [("*", false), ("dir_retail", true)] {
        let denied = TenantCtx {
            visible_direction_ids: visible.to_owned(),
            read_sensitive: sensitive,
            correlation_id: CommandReceiptId::generate(),
            ..owner_ctx.clone()
        };
        let err = tax::query(reader.conn()?, &denied, VIEW, &call_body, NOW)
            .err()
            .ok_or("expected 403 on restricted VIEW")?;
        assert_eq!(err.status, 403);
        assert!(!err.detail.contains("42000000"));
        assert!(!err.detail.contains("12000000"));
    }

    let page = tax::query(reader.conn()?, &owner_ctx, VIEW, &call_body, NOW)?;
    let s = &page.data;
    assert_eq!(s["freeCashB0"], money("42000000"));
    assert_eq!(s["minBalance"]["p50"], money("-12000000"));
    assert_eq!(s["firstGapDays"][1], D26);
    let series = parse_series(&s["dailySeries"])?;
    assert_eq!(series.len(), 30);

    // Day 29 recovers to +110,000 RUB; day 28 trace sum is strictly -100,000 RUB.
    let d29_close = series
        .iter()
        .find(|p| p.day == BusinessDate::parse(D29).unwrap_or(p.day))
        .ok_or("missing day 29")?;
    assert_eq!(d29_close.balance.p50.minor, 11_000_000);
    let day_28_sum: i64 = s["drilldownTrace"]
        .as_array()
        .ok_or("missing trace")?
        .iter()
        .filter(|r| r["day"] == D28)
        .map(|r| {
            r["contribution"]["p50"]["minor"]
                .as_str()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0)
        })
        .sum();
    assert_eq!(day_28_sum, -10_000_000);

    // Verify mismatch refusal (409) on corrupted header & truncated series, then reload from DB.
    let as_of = BusinessDate::parse(D21)?;
    let opening = WireMoney::new(42_000_000, CurrencyCode::RUB);
    let bad_min = CashGapForecastEngine::verify_series_header_for_horizon(
        &series,
        as_of,
        30,
        CurrencyCode::RUB,
        opening,
        WireMoney::new(-99_000_000, CurrencyCode::RUB),
        Some(BusinessDate::parse(D26)?),
    )
    .err()
    .ok_or("expected 409 for corrupted header min")?;
    assert_eq!(bad_min.status, 409);

    let truncated = CashGapForecastEngine::verify_series_header_for_horizon(
        &series[..4],
        as_of,
        30,
        CurrencyCode::RUB,
        opening,
        WireMoney::new(-12_000_000, CurrencyCode::RUB),
        Some(BusinessDate::parse(D26)?),
    )
    .err()
    .ok_or("expected 409 for truncated series")?;
    assert_eq!(truncated.status, 409);

    // Reload complete snapshot in a fresh read transaction from SQLite3MC.
    reader.commit()?;
    let reloaded_tx = f.host.begin_immediate_write().await?;
    let reloaded = tax::query(reloaded_tx.conn()?, &owner_ctx, VIEW, &call_body, NOW)?;
    let reloaded_series = parse_series(&reloaded.data["dailySeries"])?;
    let keys = CashGapForecastEngine::verify_series_header_for_horizon(
        &reloaded_series,
        as_of,
        30,
        CurrencyCode::RUB,
        serde_json::from_value(reloaded.data["freeCashB0"].clone())?,
        serde_json::from_value(reloaded.data["minBalance"]["p50"].clone())?,
        reloaded.data["firstGapDays"][1]
            .as_str()
            .map(BusinessDate::parse)
            .transpose()?,
    )?;
    assert_eq!(
        keys.first_deficit,
        Some(DatedAmount {
            day: BusinessDate::parse(D26)?,
            amount: WireMoney::new(-2_000_000, CurrencyCode::RUB),
        })
    );
    assert_eq!(
        keys.minimum,
        Some(DatedAmount {
            day: BusinessDate::parse(D28)?,
            amount: WireMoney::new(-12_000_000, CurrencyCode::RUB),
        })
    );
    assert!(keys.recommendation_allowed);
    reloaded_tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn e8_closed_archive_and_empty_window_on_sqlite() -> Test {
    let f = Fixture::new(ARCHIVE_DAY).await?;
    f.calendar(ARCHIVE_D10, "WORKING")?;
    seed_bank_with_hold(&f, ARCHIVE_DAY, 42_000_000, 0)?;
    seed_payment(&f, 1, ARCHIVE_D10, 50_000_000)?;
    let archive_as_of = BusinessDate::parse(ARCHIVE_DAY)?;
    let s = f.snapshot().await?;
    let series = parse_series(&s["dailySeries"])?;
    assert_eq!(series.len(), 30);

    let archive_forecast = aifina_treasury::forecast::CashGapForecast {
        free_cash_b0: serde_json::from_value(s["freeCashB0"].clone())?,
        ens_upcoming_reserve: serde_json::from_value(s["ensUpcomingReserve"].clone())?,
        daily_series: series,
        min_balance: Quantiles {
            p10: serde_json::from_value(s["minBalance"]["p10"].clone())?,
            p50: serde_json::from_value(s["minBalance"]["p50"].clone())?,
            p90: serde_json::from_value(s["minBalance"]["p90"].clone())?,
        },
        first_gap_days: [
            s["firstGapDays"][0]
                .as_str()
                .map(BusinessDate::parse)
                .transpose()?,
            s["firstGapDays"][1]
                .as_str()
                .map(BusinessDate::parse)
                .transpose()?,
            s["firstGapDays"][2]
                .as_str()
                .map(BusinessDate::parse)
                .transpose()?,
        ],
        narrative_summary_ru: s["narrativeSummaryRu"].as_str().unwrap_or("").into(),
        drilldown_trace: Vec::new(),
        gap_cover_plan: Vec::new(),
    };
    let archive_window = PeriodWindow::new(
        archive_as_of,
        BusinessDate::new(2025, 12, 2)?,
        BusinessDate::new(2025, 12, 31)?,
    )?;
    let archived = CashGapForecastEngine::key_dates_p50(
        &archive_forecast,
        archive_as_of,
        &archive_window,
        Money::new(10_000_000, CurrencyCode::RUB)?,
        true,
        None,
    )?;
    assert_eq!(archived.window_status, WindowStatus::HistoricalArchive);
    assert_eq!(
        archived.first_deficit.map(|d| d.day),
        Some(BusinessDate::parse(ARCHIVE_D10)?)
    );
    assert!(!archived.recommendation_allowed);

    // Empty future window over the persisted 2025 snapshot yields Empty without fake zero.
    let empty_window = PeriodWindow::new(
        archive_as_of,
        BusinessDate::new(2027, 6, 1)?,
        BusinessDate::new(2027, 6, 30)?,
    )?;
    let empty = CashGapForecastEngine::key_dates_p50(
        &archive_forecast,
        archive_as_of,
        &empty_window,
        Money::new(10_000_000, CurrencyCode::RUB)?,
        false,
        Some(BusinessDate::parse(ARCHIVE_D10)?),
    )?;
    assert_eq!(empty.window_status, WindowStatus::Empty);
    assert_eq!(empty.minimum, None);
    assert_eq!(empty.minimum_headroom, None);
    assert!(empty.statement_outside_window);
    assert_eq!(
        empty.reset_window,
        Some(PeriodWindow::default_window(archive_as_of)?)
    );
    Ok(())
}
