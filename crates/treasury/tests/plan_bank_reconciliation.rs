//! End-to-end plan and bank reconciliation checks on one forecast snapshot (Z120/Z121/Z125/Z126).
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
    PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId, WireMoney,
};
use aifina_ports::{
    BankStatementEntryStatus, DualDbSqlTx, RawBankStatementEntry, SqlCell, SqlParam, SqlRow,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use aifina_treasury::{
    adapters::sql::forecast::{ForecastTaxRules, read_day_composition},
    bdds_guard::{BddsBudgetGuard, LimitPolicy},
    dedup::{StatementDedupEngine, StatementScope},
    forecast::{
        CashGapForecastEngine, CashGapForecastQuery, ForecastInputs,
        cash_gap_engine::PeriodWindow,
        commitment_lineage::{BankExecutionFact, CommitmentRecord, reconcile_commitments},
        free_cash_b0::{CashPosition, FreeCashB0Calculator},
        owner_liquidity::evaluate_buffer,
        query::WorkCalendar,
        tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    },
    payment_calendar::AccountRestriction,
    payment_request::{PaymentRequestDraft, PaymentRequestService},
    reconciler::DailyBalanceReconciler,
};

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const INN: &str = "7727406020";

fn rub(minor: i64) -> Check<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn id(prefix: &str, n: u64) -> Check<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 1, 0, n)?)
}

fn raw_debit(
    ext: &str,
    day: BusinessDate,
    minor: i64,
    purpose: &str,
) -> Check<RawBankStatementEntry> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: day,
        amount: rub(minor)?,
        is_credit: false,
        counterparty_name: "Landlord".into(),
        counterparty_inn: INN.into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    })
}

fn query_30(as_of_day: BusinessDate) -> CashGapForecastQuery {
    CashGapForecastQuery {
        as_of_day,
        horizon_days: 30,
        currency: CurrencyCode::RUB,
    }
}

fn cash_inputs(
    org_id: &OrgId,
    as_of_day: BusinessDate,
    opening_minor: i64,
    outflows: Vec<ScheduledOutflow>,
) -> Check<ForecastInputs> {
    Ok(ForecastInputs {
        org_id: org_id.clone(),
        as_of_day,
        accounts: vec![CashPosition {
            account_id: id("bnk", 1)?,
            ledger_code: "51".into(),
            fin_cash_scope: true,
            restriction: AccountRestriction::Operating,
            balance: rub(opening_minor)?,
            frozen: rub(0)?,
        }],
        ens_credit: rub(0)?,
        outflows,
        receivables: Vec::new(),
        acquiring: Default::default(),
        calendar: WorkCalendar::default(),
        cover_options: Vec::new(),
    })
}

struct SnapshotOnlyTx {
    returned: SqlRow,
    queried: usize,
    executed: usize,
}

impl DualDbSqlTx for SnapshotOnlyTx {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn execute(&mut self, _sql: &str, _args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        self.executed += 1;
        Ok(0)
    }

    async fn query_rows(
        &mut self,
        _sql: &str,
        _args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        self.queried += 1;
        Ok(vec![self.returned.clone()])
    }
}

struct NoopRules;
impl ForecastTaxRules for NoopRules {
    fn jurisdiction(&self) -> &'static str {
        "RU"
    }
    fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails> {
        Ok(day_kind == "WORKING")
    }
    fn outstanding_tax(
        &self,
        obligation: Money,
        reserved_minor: i64,
    ) -> Result<Money, ProblemDetails> {
        Ok(Money::new(
            (obligation.minor - reserved_minor).max(0),
            obligation.currency,
        )
        .unwrap_or(obligation))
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

fn owner_ctx(org: &OrgId) -> TenantCtx {
    TenantCtx {
        org_id: org.clone(),
        actor_id: ActorId::from_parts(1, 0, 1),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::from_parts(1, 0, 1),
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

fn snap_row(
    id_str: &str,
    opening: i64,
    min_val: i64,
    first_gap: &str,
    series: Value,
    trace: Value,
) -> SqlRow {
    let mut map = BTreeMap::new();
    for (k, v) in [
        ("id", id_str.to_owned()),
        ("opening", opening.to_string()),
        ("reserve", "0".to_owned()),
        ("low", min_val.to_string()),
        ("median", min_val.to_string()),
        ("high", min_val.to_string()),
        ("first_gap_p10_day", first_gap.to_owned()),
        ("first_gap_p50_day", first_gap.to_owned()),
        ("first_gap_p90_day", first_gap.to_owned()),
        ("daily_series_jcs", series.to_string()),
        ("narrative_summary_ru", "ok".to_owned()),
        ("drilldown_trace_jcs", trace.to_string()),
        ("gap_cover_plan_jcs", "[]".to_owned()),
    ] {
        map.insert(k.to_owned(), SqlCell::Text(v));
    }
    SqlRow(map)
}

#[tokio::test]
async fn z125_reconciled_r_and_u_with_file_and_api_replay_keep_min_minus_19m() -> Check {
    let org = OrgId::from_parts(1, 0, 1);
    let as_of = BusinessDate::new(2026, 12, 21)?;
    let due = BusinessDate::new(2026, 12, 28)?;
    let scope = StatementScope {
        org: org.clone(),
        account: id("bnk", 1)?,
    };

    // File import with R (rent, 7,000,000) and U (one-off service, 7,000,000), then API replay in reverse order.
    let r_entry = raw_debit("ref-r", as_of, 7_000_000, "Rent December 2026")?;
    let u_entry = raw_debit("ref-u", as_of, 7_000_000, "One-off service")?;
    let mut seq = 0_u64;
    let file_rows =
        StatementDedupEngine::merge(&scope, &[], &[r_entry.clone(), u_entry.clone()], || {
            seq += 1;
            PrefixedUlid::from_parts("txn", 1, 0, seq)
                .unwrap_or_else(|_| PaymentId::generate().into())
        })?;
    let api_replay = StatementDedupEngine::merge(&scope, &file_rows, &[u_entry, r_entry], || {
        seq += 1;
        PrefixedUlid::from_parts("txn", 1, 0, seq).unwrap_or_else(|_| PaymentId::generate().into())
    })?;
    assert_eq!(file_rows.len(), 2);
    assert_eq!(api_replay.len(), 2);
    assert_eq!(file_rows[0].id, api_replay[0].id);
    assert_eq!(file_rows[1].id, api_replay[1].id);
    assert_eq!(seq, 2);

    // Reconcile the day: 42,000,000 - 7,000,000 - 7,000,000 = 28,000,000 (Z120 book variance 0).
    let wire = |n| WireMoney::new(n, CurrencyCode::RUB);
    let recon = DailyBalanceReconciler::reconcile(
        wire(42_000_000),
        wire(0),
        wire(14_000_000),
        wire(28_000_000),
        wire(28_000_000),
    )?;
    assert_eq!(recon.status(), "RECONCILED");
    assert_eq!(recon.movement_variance.minor, 0);
    assert_eq!(recon.gl_variance.minor, 0);

    // Apply only R (7,000,000) to the approved rent request (18,000,000) -> 11,000,000 remains.
    let limit_id = id("lim", 1)?;
    let mut budget = BddsBudgetGuard::new(
        org.clone(),
        limit_id.clone(),
        rub(18_000_000)?,
        rub(18_000_000)?,
        rub(0)?,
        LimitPolicy::BlockingEscalate,
    )?;
    let draft = PaymentRequestDraft {
        org_id: org.clone(),
        id: PaymentId::from_parts(1, 0, 1),
        limit_id,
        initiator: ActorId::from_parts(1, 0, 1),
        payer_account_id: id("bnk", 1)?,
        payee_id: PartyId::from_parts(1, 0, 1),
        payee_account: "40702810200000000002".into(),
        earmarked_contract: None,
        planned_day: due,
        statutory_priority_21: 5,
        priority_bucket: 1,
        amount: rub(18_000_000)?,
    };
    let mut rent_req = PaymentRequestService::restore(
        draft,
        aifina_treasury::payment_request::PaymentRequestState::ApprovedInCalendar,
        BTreeMap::new(),
    )?;
    let row_r = api_replay
        .iter()
        .find(|r| r.entry.external_entry_id == "ref-r")
        .ok_or("missing R")?;
    rent_req.settle(&mut budget, row_r)?;
    let (_, rent_mv) = rent_req.calendar_outflow()?.ok_or("missing outflow")?;
    let rent_remaining = -rent_mv.cash.minor;
    assert_eq!(rent_remaining, 11_000_000);
    assert_eq!(budget.balances(), (rub(11_000_000)?, rub(7_000_000)?));

    // Remaining rent (11,000,000) + supplier (36,000,000) = 47,000,000 on 2026-12-28.
    let outflows = vec![
        ScheduledOutflow {
            source_id: rent_req.draft().id.clone().into(),
            due_day: due,
            outstanding: rub(rent_remaining)?,
            kind: OutflowKind::Request(rent_req.state()),
        },
        ScheduledOutflow {
            source_id: id("pay", 2)?,
            due_day: due,
            outstanding: rub(36_000_000)?,
            kind: OutflowKind::Request(
                aifina_treasury::payment_request::PaymentRequestState::ApprovedInCalendar,
            ),
        },
    ];
    let q = query_30(as_of);
    let inputs = cash_inputs(&org, as_of, 28_000_000, outflows)?;
    let fc = CashGapForecastEngine::project(&org, &q, &inputs)?;
    assert_eq!(fc.free_cash_b0.minor, 28_000_000);
    assert_eq!(fc.daily_series.len(), 30);
    assert_eq!(fc.first_gap_days[1], Some(due));
    assert_eq!(fc.min_balance.p50.minor, -19_000_000);

    let win = PeriodWindow::from_query(&q)?;
    let key = CashGapForecastEngine::key_dates_p50(&fc, as_of, &win, rub(0)?, false, Some(as_of))?;
    assert_eq!(
        key.first_deficit.map(|d| (d.day, d.amount.minor)),
        Some((due, -19_000_000))
    );
    assert_eq!(
        key.minimum.map(|d| (d.day, d.amount.minor)),
        Some((due, -19_000_000))
    );
    assert_eq!(
        key.first_deficit_shortfall.map(|m| m.minor),
        Some(19_000_000)
    );

    // Late/stale snapshot response on pinned read must return 409 instead of mixing versions.
    let mut stale_tx = SnapshotOnlyTx {
        returned: snap_row(
            "snap-new",
            28_000_000,
            -19_000_000,
            "2026-12-28",
            json!([{"day": "2026-12-28", "p10": {"minor": "-19000000", "currency": "RUB"}, "p50": {"minor": "-19000000", "currency": "RUB"}, "p90": {"minor": "-19000000", "currency": "RUB"}}]),
            json!([]),
        ),
        queried: 0,
        executed: 0,
    };
    let ctx = owner_ctx(&org);
    let err = read_day_composition(
        &mut stale_tx,
        &ctx,
        &json!({
            "asOfDay": "2026-12-21",
            "horizonDays": 30,
            "currency": "RUB",
            "day": "2026-12-28",
            "snapshotId": "snap-old"
        })
        .to_string(),
    )
    .await
    .expect_err("stale snapshot must be rejected");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.treasury.snapshot_version_changed");
    assert_eq!(stale_tx.executed, 0);
    let _ = NoopRules.jurisdiction();
    Ok(())
}

#[test]
fn z126_e9_part_e9_full_e7_and_mixed_snapshot_rejection() -> Check {
    let org = OrgId::from_parts(1, 0, 1);
    let as_of = BusinessDate::new(2026, 12, 21)?;
    let d26 = BusinessDate::new(2026, 12, 26)?;
    let d28 = BusinessDate::new(2026, 12, 28)?;
    let d29 = BusinessDate::new(2026, 12, 29)?;
    let q = query_30(as_of);

    let commitments = vec![
        CommitmentRecord {
            obligation_id: id("obl", 1)?,
            org_id: org.clone(),
            due_day: d28,
            currency: CurrencyCode::RUB,
            budget_minor: 18_000_000,
            linked_invoice_id: Some(id("doc", 1)?),
            linked_invoice_minor: Some(18_000_000),
            linked_request_id: Some(id("pay", 1)?),
        },
        CommitmentRecord {
            obligation_id: id("obl", 2)?,
            org_id: org.clone(),
            due_day: d28,
            currency: CurrencyCode::RUB,
            budget_minor: 36_000_000,
            linked_invoice_id: None,
            linked_invoice_minor: None,
            linked_request_id: None,
        },
    ];

    // E9-part: opening 35,000,000, rent remaining 11,000,000 + supplier 36,000,000 -> min -12,000,000.
    let part = reconcile_commitments(
        &org,
        as_of,
        CurrencyCode::RUB,
        &commitments,
        &[BankExecutionFact {
            execution_id: id("txn", 1)?,
            org_id: org.clone(),
            obligation_id: Some(id("obl", 1)?),
            invoice_id: Some(id("doc", 1)?),
            request_id: None,
            amount: rub(7_000_000)?,
            booked_on: as_of,
            statement_synced: true,
        }],
        &[],
        Some(as_of),
    )?;
    let e9_part_in = cash_inputs(&org, as_of, 35_000_000, part.to_outflows()?)?;
    let e9_part_fc = CashGapForecastEngine::project(&org, &q, &e9_part_in)?;
    assert_eq!(e9_part_fc.free_cash_b0.minor, 35_000_000);
    assert_eq!(e9_part_fc.min_balance.p50.minor, -12_000_000);
    assert_eq!(e9_part_fc.first_gap_days[1], Some(d28));

    // E9-full: opening 24,000,000, rent settled (excluded), supplier 36,000,000 -> min -12,000,000.
    let full = reconcile_commitments(
        &org,
        as_of,
        CurrencyCode::RUB,
        &commitments,
        &[
            BankExecutionFact {
                execution_id: id("txn", 1)?,
                org_id: org.clone(),
                obligation_id: Some(id("obl", 1)?),
                invoice_id: Some(id("doc", 1)?),
                request_id: None,
                amount: rub(7_000_000)?,
                booked_on: as_of,
                statement_synced: true,
            },
            BankExecutionFact {
                execution_id: id("txn", 2)?,
                org_id: org.clone(),
                obligation_id: Some(id("obl", 1)?),
                invoice_id: None,
                request_id: Some(id("pay", 1)?),
                amount: rub(11_000_000)?,
                booked_on: as_of,
                statement_synced: true,
            },
        ],
        &[],
        Some(as_of),
    )?;
    let e9_full_in = cash_inputs(&org, as_of, 24_000_000, full.to_outflows()?)?;
    let e9_full_fc = CashGapForecastEngine::project(&org, &q, &e9_full_in)?;
    assert_eq!(e9_full_fc.free_cash_b0.minor, 24_000_000);
    assert_eq!(e9_full_fc.min_balance.p50.minor, -12_000_000);
    assert_eq!(e9_full_fc.first_gap_days[1], Some(d28));

    // Mixed snapshot guard: pairing pre-payment opening breakdown (35M) with post-payment forecast (24M) fails 409.
    let stale_opening = FreeCashB0Calculator::breakdown(&q, &e9_part_in.accounts)?;
    let mixed_err = evaluate_buffer(as_of, &stale_opening, &e9_full_fc, rub(0)?)
        .expect_err("mixed opening and forecast must be rejected");
    assert_eq!(mixed_err.status, 409);
    assert_eq!(mixed_err.code, "aifina.treasury.double_deduction_detected");

    // E7: opening 42,000,000, outflow 44,000,000 on 26th + 10,000,000 on 28th, inflow 23,000,000 on 29th.
    let e7_in = cash_inputs(
        &org,
        as_of,
        42_000_000,
        vec![
            ScheduledOutflow {
                source_id: id("pay", 26)?,
                due_day: d26,
                outstanding: rub(44_000_000)?,
                kind: OutflowKind::Request(
                    aifina_treasury::payment_request::PaymentRequestState::ApprovedInCalendar,
                ),
            },
            ScheduledOutflow {
                source_id: id("pay", 28)?,
                due_day: d28,
                outstanding: rub(10_000_000)?,
                kind: OutflowKind::Request(
                    aifina_treasury::payment_request::PaymentRequestState::ApprovedInCalendar,
                ),
            },
        ],
    )?;
    let mut e7_in = e7_in;
    e7_in
        .acquiring
        .clearing
        .push(aifina_treasury::forecast::b2c_projector::PendingSettlement {
            source_id: id("clr", 29)?,
            value_day: d29,
            net: rub(23_000_000)?,
        });
    let e7_fc = CashGapForecastEngine::project(&org, &q, &e7_in)?;
    let e7_win = PeriodWindow::from_query(&q)?;
    let e7_key =
        CashGapForecastEngine::key_dates_p50(&e7_fc, as_of, &e7_win, rub(0)?, false, Some(as_of))?;
    assert_eq!(
        e7_key.first_deficit.map(|d| (d.day, d.amount.minor)),
        Some((d26, -2_000_000))
    );
    assert_eq!(
        e7_key.first_deficit_shortfall.map(|m| m.minor),
        Some(2_000_000)
    );
    assert_eq!(
        e7_key.minimum.map(|d| (d.day, d.amount.minor)),
        Some((d28, -12_000_000))
    );
    let _ = WireMoney::new(0, CurrencyCode::RUB);
    Ok(())
}
