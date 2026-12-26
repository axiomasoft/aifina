//! Real encrypted SQLite end-to-end checks for completeness, opening restrictions, and lineage.
use super::*;
use aifina_treasury::{
    adapters::sql::forecast::{
        ForecastTaxRules,
        cockpit::{LineageVerification, load_reserve_buffer},
        completeness::{OptionalIntegrationCheck, SourceState, load_completeness},
    },
    forecast::{
        CashGapForecastQuery,
        commitment_lineage::{
            BankExecutionFact, CommitmentRecord, FactStatus, reconcile_commitments,
        },
        query::WorkCalendar,
        tax_piggy_bank::ScheduledOutflow,
    },
};

const BANK_LEDGER_SQL: &str = "(o.settings -> 'bankLedgerAccounts' ->> a.id)";
const BANK_2: &str = "bnk_01J00000000000000000000002";
const DEC_20: &str = "2026-12-20";
const DEC_21: &str = "2026-12-21";
const DEC_28: &str = "2026-12-28";
const DEC_18: &str = "2026-12-18";

struct TestRules;

impl ForecastTaxRules for TestRules {
    fn jurisdiction(&self) -> &'static str {
        "RU"
    }

    fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails> {
        Ok(matches!(
            day_kind,
            "WORKING" | "WORKDAY" | "SHORTENED" | "PRE_HOLIDAY"
        ))
    }

    fn outstanding_tax(
        &self,
        obligation: Money,
        reserved_minor: i64,
    ) -> Result<Money, ProblemDetails> {
        Money::new(
            (obligation.minor - reserved_minor).max(0),
            obligation.currency,
        )
        .map_err(|e| ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()))
    }

    fn verify_due(
        &self,
        _calendar: &WorkCalendar,
        _first: BusinessDate,
        _end: BusinessDate,
        _row: &ScheduledOutflow,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

fn rub(minor: i64) -> Test<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn query_for(day: &str) -> Test<CashGapForecastQuery> {
    Ok(CashGapForecastQuery {
        as_of_day: BusinessDate::parse(day)?,
        horizon_days: 30,
        currency: CurrencyCode::RUB,
    })
}

fn restricted_ctx(base: &TenantCtx, visible: &str, read_sensitive: bool) -> TenantCtx {
    TenantCtx {
        visible_direction_ids: visible.to_owned(),
        read_sensitive,
        correlation_id: CommandReceiptId::generate(),
        ..base.clone()
    }
}

impl Fixture {
    pub(super) fn bank_zero(&self, day: &str) -> Test {
        self.insert_bank_account(BANK, "12345678901234567890", day, 0, day, 0, 0, true)?;
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "compact fixture builder for real SQLite bank balance scenarios"
    )]
    fn insert_bank_account(
        &self,
        account_id: &str,
        account_20: &str,
        balance_date: &str,
        closing_minor: i64,
        import_end: &str,
        art76_frozen: i64,
        irreducible_min: i64,
        include_connection: bool,
    ) -> Test {
        let db = self.db()?;
        let org = self.org();
        let conn_id = source("con", 1)?;
        if include_connection {
            db.execute(
                "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'bank','local')",
                params![org, &conn_id],
            )?;
        }
        db.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
             VALUES(?1,?2,?3,?4,'123456789','RUB')",
            params![org, account_id, &conn_id, account_20],
        )?;
        db.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
             VALUES(?1,?2,?3,?4,'2026-01-01',?5)",
            params![org, source("imp", if account_id == BANK { 1 } else { 2 })?, account_id, "a".repeat(64), import_end],
        )?;
        db.execute(
            "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
             VALUES(?1,?2,?3,?4,'RUB',?5,0,0,?5,?5,0,0,'RECONCILED')",
            params![org, source("bal", if account_id == BANK { 1 } else { 2 })?, account_id, balance_date, closing_minor],
        )?;
        db.execute(
            "INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
             VALUES(?1,?2,?3,?4,1,?5)",
            params![
                org,
                source("inf", if account_id == BANK { 9001 } else { 9002 })?,
                account_id,
                balance_date,
                canonicalize_jcs_string(&json!({
                    "art76Frozen": money(&art76_frozen.to_string()),
                    "irreducibleMin": money(&irreducible_min.to_string()),
                    "fullDebitStop": false
                }))?
            ],
        )?;
        Ok(())
    }

    fn insert_connection_only(&self) -> Test {
        self.db()?.execute(
            "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'bank','local')",
            params![self.org(), source("con", 1)?],
        )?;
        Ok(())
    }

    fn insert_earmarked_account(
        &self,
        account_id: &str,
        account_20: &str,
        day: &str,
        closing_minor: i64,
    ) -> Test {
        let db = self.db()?;
        let org = self.org();
        let conn_id = source("con", 2)?;
        db.execute(
            "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref,igk_contract_id)
             VALUES(?1,?2,'bank','local',?3)",
            params![org, &conn_id, source("ctr", 1)?],
        )?;
        db.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
             VALUES(?1,?2,?3,?4,'123456789','RUB')",
            params![org, account_id, &conn_id, account_20],
        )?;
        db.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
             VALUES(?1,?2,?3,?4,'2026-01-01',?5)",
            params![org, source("imp", 2)?, account_id, "a".repeat(64), day],
        )?;
        db.execute(
            "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
             VALUES(?1,?2,?3,?4,'RUB',?5,0,0,?5,?5,0,0,'RECONCILED')",
            params![org, source("bal", 2)?, account_id, day, closing_minor],
        )?;
        db.execute(
            "INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
             VALUES(?1,?2,?3,?4,1,?5)",
            params![
                org,
                source("inf", 2)?,
                account_id,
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

    fn insert_payment_request(
        &self,
        n: u64,
        due: &str,
        amount: i64,
        paid: i64,
        state: &str,
    ) -> Test {
        let db = self.db()?;
        let org = self.org();
        let party = source("pty", 1)?;
        let limit = source("lim", 1)?;
        db.execute(
            "INSERT OR IGNORE INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
             VALUES(?1,?2,1,'LEGAL_ENTITY','supplier','supplier','{}',1,0,'/')",
            params![org, &party],
        )?;
        db.execute(
            "INSERT OR IGNORE INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
             VALUES(?1,?2,'RUB',999999999999,0,0,'SIGNAL')",
            params![org, &limit],
        )?;
        db.execute(
            "INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state,bec_quarantine_hold)
             VALUES(?1,?2,?3,?4,?5,?6,'12345678901234567890','RUB',?7,5,0,?8,?9,?10,0)",
            params![org, source("pay", n)?, &limit, BANK, &party, self.ctx.actor_id.as_str(), due, amount, paid, state],
        )?;
        Ok(())
    }
}

#[tokio::test]
async fn e4_no_accounts_dual_reasons_loading_disconnect_and_confirmed_zero() -> Test {
    let f = Fixture::new(DEC_21).await?;
    let q = query_for(DEC_21)?;

    // 1. New firm with zero bank accounts MUST fail closed (no numeric 0, no snapshot, no outbox).
    let no_acct = f
        .command(f.db()?)
        .err()
        .ok_or("NO_ACCOUNTS unexpectedly generated snapshot")?;
    assert_eq!(no_acct.status, 409);
    assert_eq!(no_acct.code, "aifina.treasury.source_no_accounts");
    let counts: (i64, i64) = f.db()?.query_row(
        "SELECT (SELECT COUNT(*) FROM trs_cash_forecast_snap),(SELECT COUNT(*) FROM sync_outbox)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(counts, (0, 0));

    // 2. Stale balance (2026-12-18) AND incomplete import period (2026-12-18) on as_of 2026-12-21
    // MUST preserve BOTH reasons simultaneously in completeness report and GENERATE error.
    f.insert_bank_account(BANK, "12345678901234567890", DEC_18, 0, DEC_18, 0, 0, true)?;
    let mut tx = f.tx;
    let ctx = f.ctx.clone();
    let report = load_completeness(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
    )
    .await?;
    assert!(!report.complete);
    assert!(!report.numeric_balance_allowed);
    assert!(report.sources.iter().any(|s| s.state == SourceState::Stale));
    assert!(
        report
            .sources
            .iter()
            .any(|s| s.state == SourceState::IncompletePeriod)
    );
    let dual_err = tax::command(
        tx.conn()?,
        &ctx,
        f.call.key,
        &f.call.body,
        &f.call.idempotency,
        NOW,
    )
    .err()
    .ok_or("stale+incomplete unexpectedly generated snapshot")?;
    assert_eq!(dual_err.status, 409);
    assert_eq!(dual_err.code, "aifina.treasury.source_stale");
    assert!(dual_err.detail.contains("balance_stale"));
    assert!(dual_err.detail.contains("statement_period_incomplete"));

    // 3. Loading sync job -> 503 source_loading while keeping stale & incomplete reasons.
    tx.conn()?.execute(
        "INSERT INTO bnk_sync_job(org_id,id,connection_id,job_kind,request_key,request_jcs,state)
         VALUES(?1,?2,?3,'STATEMENT','sync_e4_1','{}','QUEUED')",
        params![ctx.org_id.as_str(), source("job", 1)?, source("con", 1)?],
    )?;
    let load_err = tax::command(
        tx.conn()?,
        &ctx,
        f.call.key,
        &f.call.body,
        &f.call.idempotency,
        NOW,
    )
    .err()
    .ok_or("loading unexpectedly generated snapshot")?;
    assert_eq!(load_err.status, 503);
    assert_eq!(load_err.code, "aifina.treasury.source_loading");
    assert!(load_err.detail.contains("balance_stale"));
    assert!(load_err.detail.contains("statement_period_incomplete"));

    // 4. Disconnected connection -> 503 source_disconnected.
    tx.conn()?.execute(
        "UPDATE bnk_sync_job SET state='DONE' WHERE id=?1",
        [source("job", 1)?],
    )?;
    tx.conn()?.execute(
        "UPDATE bnk_connection SET refresh_pending=1 WHERE id=?1",
        [source("con", 1)?],
    )?;
    let disc_err = tax::command(
        tx.conn()?,
        &ctx,
        f.call.key,
        &f.call.body,
        &f.call.idempotency,
        NOW,
    )
    .err()
    .ok_or("disconnected unexpectedly generated snapshot")?;
    assert_eq!(disc_err.status, 503);
    assert_eq!(disc_err.code, "aifina.treasury.source_disconnected");

    // 5. Restricted role (no sensitive read / partial direction scope) -> 403, zero snapshots.
    for denied in [
        restricted_ctx(&ctx, "dir_a", true),
        restricted_ctx(&ctx, "*", false),
    ] {
        let err = load_completeness(
            &mut tx,
            &denied,
            &q,
            BANK_LEDGER_SQL,
            &TestRules,
            false,
            &[],
            &[],
        )
        .await
        .expect_err("restricted role rejected");
        assert_eq!(err.status, 403);
    }

    // 6. Confirmed zero statement on 2026-12-21 with unconfigured optional POS integration succeeds.
    tx.commit()?;
    let f_zero = Fixture::new(DEC_21).await?;
    f_zero.bank_zero(DEC_21)?;
    let mut tx = f_zero.tx;
    let ctx = f_zero.ctx.clone();

    let unconfigured = [OptionalIntegrationCheck {
        integration_id: "pos_shifts".to_owned(),
        configured: false,
        last_received_date: None,
        missing_period_data: false,
    }];
    let outlook = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &unconfigured,
        rub(0)?,
        None,
    )
    .await?;
    assert!(outlook.completeness.complete);
    assert!(outlook.completeness.confirmed_zero_cash);
    assert_eq!(outlook.buffer_summary.opening_available.minor, 0);

    // 7. Configured missing optional integration & undated outflow gate load_reserve_buffer (409).
    let missing_shift = [OptionalIntegrationCheck {
        integration_id: "pos_shifts".to_owned(),
        configured: true,
        last_received_date: Some(BusinessDate::parse(DEC_20)?),
        missing_period_data: true,
    }];
    let shift_err = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &missing_shift,
        rub(0)?,
        None,
    )
    .await
    .err()
    .ok_or("missing shift unexpectedly passed")?;
    assert_eq!(shift_err.status, 409);
    assert_eq!(shift_err.code, "aifina.treasury.source_incomplete");
    assert!(shift_err.detail.contains("integration_period_missing"));

    let undated_err = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &["pay_undated_1".to_owned()],
        &[],
        rub(0)?,
        None,
    )
    .await
    .err()
    .ok_or("undated outflow unexpectedly passed")?;
    assert_eq!(undated_err.status, 409);
    assert!(undated_err.detail.contains("due_date_missing"));

    // Confirmed zero GENERATE persists a valid snapshot with freeCashB0 = 0.
    tax::command(
        tx.conn()?,
        &ctx,
        f_zero.call.key,
        &f_zero.call.body,
        &f_zero.call.idempotency,
        NOW,
    )?;
    tx.commit()?;
    let reader = f_zero.host.begin_immediate_write().await?;
    let page = tax::query(reader.conn()?, &ctx, VIEW, &f_zero.call.body, NOW)?;
    assert_eq!(page.data["freeCashB0"], money("0"));
    assert_eq!(page.data["asOfDay"], DEC_21);
    Ok(())
}

#[tokio::test]
async fn e6_pending_hold_and_earmarked_through_sql_adapter_and_rollback_parity() -> Test {
    // Variant A: single operating account 470,000 + PENDING_HOLD 50,000.
    let f = Fixture::new(DEC_21).await?;
    f.calendar(DEC_28, "WORKING")?;
    f.insert_bank_account(
        BANK,
        "12345678901234567890",
        DEC_21,
        47_000_000,
        DEC_21,
        0,
        0,
        true,
    )?;
    f.db()?.execute(
        "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
         VALUES(?1,?2,?3,?4,?5,5000000,'RUB',0,0,?6,0,?6,'PENDING_HOLD','vendor','','hold')",
        params![f.org(), source("txn", 1)?, BANK, source("imp", 1)?, DEC_21, "b".repeat(64)],
    )?;
    f.obligation(1, DEC_28, 18_000_000)?;
    f.insert_payment_request(1, DEC_28, 36_000_000, 0, "APPROVED_IN_CALENDAR")?;

    let q = query_for(DEC_21)?;
    let mut tx = f.tx;
    let ctx = f.ctx.clone();
    let outlook = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
        rub(10_000_000)?,
        None,
    )
    .await?;
    let s = &outlook.buffer_summary;
    assert_eq!(s.gross_opening.minor, 47_000_000);
    assert_eq!(s.restricted_amount.minor, 5_000_000);
    assert_eq!(s.opening_available.minor, 42_000_000);
    assert_eq!(s.tax_reserve.minor, 18_000_000);
    assert_eq!(s.free_after_reserves.minor, 24_000_000);
    assert_eq!(s.forecast_minimum.minor, -12_000_000);
    assert_eq!(s.headroom.minor, -22_000_000);
    assert_eq!(s.required_top_up.minor, 22_000_000);

    // Rollback parity: legacy owner_liquidity agrees on the exact same DB snapshot.
    assert_eq!(outlook.legacy_liquidity.free_cash.minor, 24_000_000);
    assert_eq!(outlook.legacy_liquidity.tax_reserve.minor, 18_000_000);
    assert_eq!(outlook.legacy_liquidity.forecast_minimum.minor, -12_000_000);

    // Persist snapshot via legacy GENERATE, then verify restricted role gets 403 and snapshot stays intact.
    tax::command(
        tx.conn()?,
        &ctx,
        f.call.key,
        &f.call.body,
        &f.call.idempotency,
        NOW,
    )?;
    let denied = restricted_ctx(&ctx, "*", false);
    let err = load_reserve_buffer(
        &mut tx,
        &denied,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        false,
        &[],
        &[],
        rub(10_000_000)?,
        None,
    )
    .await
    .err()
    .ok_or("restricted role unexpectedly read reserve buffer")?;
    assert_eq!(err.status, 403);
    let snap_count: i64 =
        tx.conn()?
            .query_row("SELECT COUNT(*) FROM trs_cash_forecast_snap", [], |r| {
                r.get(0)
            })?;
    assert_eq!(snap_count, 1);
    tx.commit()?;

    // Variant B: split 420,000 operating + 50,000 earmarked account (igk_contract_id).
    let f2 = Fixture::new(DEC_21).await?;
    f2.db()?.execute(
        "UPDATE core_organization SET settings=?1 WHERE id=?2",
        params![
            canonicalize_jcs_string(&json!({
                "bankLedgerAccounts": {
                    (BANK): "acc_01J00000000000000000000051",
                    (BANK_2): "acc_01J00000000000000000000051"
                }
            }))?,
            f2.org()
        ],
    )?;
    f2.calendar(DEC_28, "WORKING")?;
    f2.insert_connection_only()?;
    f2.insert_bank_account(
        BANK,
        "12345678901234567890",
        DEC_21,
        42_000_000,
        DEC_21,
        0,
        0,
        false,
    )?;
    f2.insert_earmarked_account(BANK_2, "12345678901234567891", DEC_21, 5_000_000)?;
    f2.obligation(1, DEC_28, 18_000_000)?;
    f2.insert_payment_request(1, DEC_28, 36_000_000, 0, "APPROVED_IN_CALENDAR")?;
    let mut tx2 = f2.tx;
    let outlook2 = load_reserve_buffer(
        &mut tx2,
        &f2.ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
        rub(10_000_000)?,
        None,
    )
    .await?;
    assert_eq!(outlook2.buffer_summary.gross_opening.minor, 47_000_000);
    assert_eq!(outlook2.buffer_summary.restricted_amount.minor, 5_000_000);
    assert_eq!(outlook2.buffer_summary.opening_available.minor, 42_000_000);
    assert_eq!(outlook2.buffer_summary.forecast_minimum.minor, -12_000_000);
    assert_eq!(outlook2.buffer_summary.headroom.minor, -22_000_000);
    tx2.commit()?;
    Ok(())
}

#[tokio::test]
async fn e9_joint_bank_slices_lineage_conflict_future_and_rollback_on_sqlite() -> Test {
    let f = Fixture::new(DEC_21).await?;
    f.insert_bank_account(
        BANK,
        "12345678901234567890",
        DEC_21,
        42_000_000,
        DEC_21,
        0,
        0,
        true,
    )?;
    f.insert_payment_request(1, DEC_28, 18_000_000, 0, "APPROVED_IN_CALENDAR")?;
    f.insert_payment_request(2, DEC_28, 36_000_000, 0, "APPROVED_IN_CALENDAR")?;

    let q = query_for(DEC_21)?;
    let org = f.ctx.org_id.clone();
    let d20 = BusinessDate::parse(DEC_20)?;
    let d21 = BusinessDate::parse(DEC_21)?;
    let d28 = BusinessDate::parse(DEC_28)?;
    let commitments = vec![
        CommitmentRecord {
            obligation_id: source("obl", 1)?.parse()?,
            org_id: org.clone(),
            due_day: d28,
            currency: CurrencyCode::RUB,
            budget_minor: 18_000_000,
            linked_invoice_id: Some(source("doc", 1)?.parse()?),
            linked_invoice_minor: Some(18_000_000),
            linked_request_id: Some(source("pay", 1)?.parse()?),
        },
        CommitmentRecord {
            obligation_id: source("obl", 2)?.parse()?,
            org_id: org.clone(),
            due_day: d28,
            currency: CurrencyCode::RUB,
            budget_minor: 36_000_000,
            linked_invoice_id: None,
            linked_invoice_minor: None,
            linked_request_id: Some(source("pay", 2)?.parse()?),
        },
    ];
    let confirmed_d20 =
        reconcile_commitments(&org, d20, CurrencyCode::RUB, &commitments, &[], &[], None)?;

    let mut tx = f.tx;
    let ctx = f.ctx.clone();

    // Slice 0: independent bank balance 420,000, rent 180,000 + supplier 360,000 -> min -120,000.
    let s0 = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
        rub(10_000_000)?,
        Some(LineageVerification {
            commitments: &commitments,
            facts: &[],
            reversals: &[],
            opening_before_facts: rub(42_000_000)?,
            last_confirmed_as_of_day: Some(d20),
        }),
    )
    .await?;
    assert_eq!(s0.buffer_summary.forecast_minimum.minor, -12_000_000);
    assert_eq!(s0.legacy_liquidity.forecast_minimum.minor, -12_000_000);

    // Slice 1: independent bank closing updated to 350,000; rent request paid 70,000 (open 110,000).
    tx.conn()?.execute(
        "UPDATE bnk_daily_balance SET opening_minor=35000000, closing_minor=35000000, gl_closing_minor=35000000 WHERE account_id=?1",
        [BANK],
    )?;
    tx.conn()?.execute(
        "UPDATE trs_payment_request SET paid_minor=7000000, state='PARTIALLY_PAID' WHERE id=?1",
        [source("pay", 1)?],
    )?;
    let f1 = BankExecutionFact {
        execution_id: source("txn", 1)?.parse()?,
        org_id: org.clone(),
        obligation_id: Some(source("obl", 1)?.parse()?),
        invoice_id: Some(source("doc", 1)?.parse()?),
        request_id: None,
        amount: rub(7_000_000)?,
        booked_on: d21,
        statement_synced: true,
    };
    let s1 = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
        rub(10_000_000)?,
        Some(LineageVerification {
            commitments: &commitments,
            facts: std::slice::from_ref(&f1),
            reversals: &[],
            opening_before_facts: rub(42_000_000)?,
            last_confirmed_as_of_day: Some(d20),
        }),
    )
    .await?;
    assert_eq!(s1.buffer_summary.opening_available.minor, 35_000_000);
    assert_eq!(s1.buffer_summary.forecast_minimum.minor, -12_000_000);
    assert_eq!(
        s1.lineage
            .as_ref()
            .ok_or("missing lineage")?
            .open_commitments[0]
            .open
            .minor,
        11_000_000
    );

    // Slice 2: independent bank closing updated to 240,000; rent request PAID (open 0).
    tx.conn()?.execute(
        "UPDATE bnk_daily_balance SET opening_minor=24000000, closing_minor=24000000, gl_closing_minor=24000000 WHERE account_id=?1",
        [BANK],
    )?;
    tx.conn()?.execute(
        "UPDATE trs_payment_request SET paid_minor=18000000, state='PAID' WHERE id=?1",
        [source("pay", 1)?],
    )?;
    let f2 = BankExecutionFact {
        execution_id: source("txn", 2)?.parse()?,
        org_id: org.clone(),
        obligation_id: Some(source("obl", 1)?.parse()?),
        invoice_id: None,
        request_id: Some(source("pay", 1)?.parse()?),
        amount: rub(11_000_000)?,
        booked_on: d21,
        statement_synced: true,
    };
    let s2 = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
        rub(10_000_000)?,
        Some(LineageVerification {
            commitments: &commitments,
            facts: &[f1.clone(), f2],
            reversals: &[],
            opening_before_facts: rub(42_000_000)?,
            last_confirmed_as_of_day: Some(d20),
        }),
    )
    .await?;
    assert_eq!(s2.buffer_summary.opening_available.minor, 24_000_000);
    assert_eq!(s2.buffer_summary.forecast_minimum.minor, -12_000_000);
    assert!(
        s2.lineage
            .as_ref()
            .ok_or("missing lineage")?
            .open_commitments[0]
            .settled
    );

    // Mismatch against independent bank balance (240,000 vs expected 350,000) -> 409.
    let mismatch = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
        rub(10_000_000)?,
        Some(LineageVerification {
            commitments: &commitments,
            facts: std::slice::from_ref(&f1),
            reversals: &[],
            opening_before_facts: rub(42_000_000)?,
            last_confirmed_as_of_day: Some(d20),
        }),
    )
    .await
    .err()
    .ok_or("bank mismatch unexpectedly passed")?;
    assert_eq!(mismatch.status, 409);
    assert_eq!(mismatch.code, "aifina.treasury.opening_lineage_mismatch");

    // Conflicting execution_id & future-dated synced execution halt output (409) with rollback target.
    let f_conflict = BankExecutionFact {
        amount: rub(11_000_000)?,
        ..f1.clone()
    };
    let conflict_err = load_reserve_buffer(
        &mut tx,
        &ctx,
        &q,
        BANK_LEDGER_SQL,
        &TestRules,
        true,
        &[],
        &[],
        rub(10_000_000)?,
        Some(LineageVerification {
            commitments: &commitments,
            facts: &[f1, f_conflict],
            reversals: &[],
            opening_before_facts: rub(42_000_000)?,
            last_confirmed_as_of_day: Some(d20),
        }),
    )
    .await
    .err()
    .ok_or("conflict unexpectedly passed")?;
    assert_eq!(conflict_err.status, 409);
    assert_eq!(
        conflict_err.code,
        "aifina.treasury.reconciliation_review_required"
    );
    assert!(conflict_err.detail.contains(DEC_20));

    let future_fact = BankExecutionFact {
        execution_id: source("txn", 9)?.parse()?,
        org_id: org.clone(),
        obligation_id: Some(source("obl", 2)?.parse()?),
        invoice_id: None,
        request_id: None,
        amount: rub(10_000_000)?,
        booked_on: d28,
        statement_synced: true,
    };
    let future_res = reconcile_commitments(
        &org,
        d21,
        CurrencyCode::RUB,
        &commitments,
        &[future_fact],
        &[],
        Some(d20),
    )?;
    assert_eq!(
        future_res.outcomes[0].status,
        FactStatus::FutureDatedForReview
    );
    assert_eq!(
        future_res.to_outflows().err().ok_or("future halts")?.status,
        409
    );
    assert_eq!(
        future_res.rollback_to_confirmed(&confirmed_d20)?.as_of_day,
        d20
    );

    tx.commit()?;
    Ok(())
}
