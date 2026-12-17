use super::*;
use aifina_core::{ProblemDetails, TaxId, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use aifina_store_pg::{PgPool, PgSemanticQuery};
use aifina_testkit::{
    month_close_fixtures::seed_weekday_production_calendar_sql, vat_scenario::fixtures,
};
use tokio::{
    sync::{OnceCell, mpsc, oneshot},
    time::{Duration, timeout},
};

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const TOPIC: &str = "ru.ausn.bank_markup.v1_3_3";
const SETTLE: &str = "ru.regimes.ausn.settle";

pub(super) async fn install(
    admin: &PgPool,
    bus: &crate::pg_session::SessionBus,
    c: &TenantCtx,
    osno: bool,
) -> TestResult<String> {
    static REQUEST: OnceCell<Value> = OnceCell::const_new();
    let request = REQUEST
        .get_or_try_init(|| async {
            let rel = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
            // Keep the VAT fixture's posted documents out of the close and settlement books.
            let seed = ctx();
            database::seed_pg_org_and_accounts(
                admin,
                seed.tenant_id.as_str(),
                seed.org_id.as_str(),
                1,
                "ACTIVE",
                false,
            )
            .await?;
            let calendar = seed_weekday_production_calendar_sql("RU", 2026)?;
            let sql = fixtures::seed_ru_vat_sql(&seed.org_id, &rel, true)?;
            let mut tx = TenantTx::begin(
                admin,
                TenantTxPrologue::write(TenantPrologueCtx::from_verified_tenant_ctx(
                    &seed, 1, false,
                )?),
            )
            .await?;
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("{calendar}{sql}")))
                .execute(tx.conn())
                .await?;
            tx.commit().await?;
            Ok::<_, Box<dyn std::error::Error>>(rel.request)
        })
        .await?;
    let prologue =
        || TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false).map(TenantTxPrologue::write);
    let mut tx = TenantTx::begin(admin, prologue()?).await?;
    sqlx::query("UPDATE core_organization SET country_jurisdiction_id='RU' WHERE id=$1")
        .bind(c.org_id.as_str())
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let mut publisher = c.clone();
    publisher.active_role_id = "org_admin".into();
    command(
        bus,
        &publisher,
        Call::new("tax.install_pack", "regimes-install", request.clone()),
    )
    .await?;
    if osno {
        let body = json!({
            "packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22",
            "period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"
        });
        let call = Call::new("tax.provision_filing_unit", "osno-unit", body);
        return Ok(command(bus, c, call).await?.0);
    }
    // The signed pack has no AUSN onboarding preset. Use the monthly regime from the SQLite smoke.
    let unit = TaxId::generate();
    let mut tx = TenantTx::begin(admin, prologue()?).await?;
    let inserted = sqlx::query("WITH regime AS (
        INSERT INTO tax_regime(id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,jurisdiction_id,pack_install_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json)
        SELECT $1,org_id,1000,'ru_ausn','{}','[]','[]',jurisdiction_id,id,'AUSN','TURNOVER_SIMPLIFIED','CASH','NO_CREDIT','MONTHLY','2026-01-01',1000,'{}'
        FROM tax_pack_install WHERE org_id=$2 AND tenant_id=$3 AND status='ACTIVE' AND pack_code='pack.ru.vat.2026'
        RETURNING id,org_id,jurisdiction_id)
        INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref)
        SELECT $4,$3,org_id,jurisdiction_id,id,'RUB',2,'2026-01-01',1000,'rsbu_94n' FROM regime")
        .bind(TaxId::generate().as_str()).bind(c.org_id.as_str()).bind(c.tenant_id.as_str()).bind(unit.as_str()).execute(tx.conn()).await?;
    tx.commit().await?;
    assert_eq!(inserted.rows_affected(), 1);
    Ok(unit.to_string())
}

pub(super) fn markup(unit: &str, month: &str, key: &str, submit: bool) -> CommandEnvelope {
    CommandEnvelope {
        command_key: SETTLE.into(),
        idempotency_key: key.into(),
        payload: json!({
            "filing_unit_id":unit,"period_month":month,"ausn_object":"INCOME_MINUS_EXP_20",
            "is_ausn_authorized_bank":true,"avg_headcount":3,"branches_count":0,
            "ytd_income_before_month":rub_json(50_000_000),"prior_loss_pool":rub_json(0),
            "operations":[{"amount":rub_json(100_000_000),"classification":"TAXABLE_INC","confirmed":true},
                          {"amount":rub_json(95_000_000),"classification":"TAXABLE_EXP","confirmed":true}],
            "submit_markup":submit,"submitted_on":if month=="2026-03" {"2026-04-06"} else {"2026-05-06"}
        }),
    }
}

pub(super) async fn reader<'a>(pool: &'a PgPool, c: &TenantCtx) -> TestResult<TenantTx<'a>> {
    let p = TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false)?;
    Ok(TenantTx::begin(pool, TenantTxPrologue::read(p)).await?)
}

async fn race(
    pool: &PgPool,
    bus: &crate::pg_session::SessionBus,
    c: &TenantCtx,
    first: CommandEnvelope,
    second: CommandEnvelope,
) -> TestResult<(CommandReceipt, Result<CommandReceipt, ProblemDetails>)> {
    let month = first.payload["period_month"].as_str().map(str::to_owned);
    let mut observer = reader(pool, c).await?;
    let (ready, mut held) = mpsc::channel(1);
    let hook: aifina_store_pg::PgTx2Hook = Arc::new(move |tx| {
        let ready = ready.clone();
        Box::pin(async move {
            let pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
                .fetch_one(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            let (release, wait) = oneshot::channel();
            let cancelled = || PgStoreError::Backend("observer cancelled".into());
            ready.send((pid, release)).await.map_err(|_| cancelled())?;
            wait.await.map_err(|_| cancelled())
        })
    });
    let winner = with_pg_tx_hook(hook, bus.dispatch(c, first));
    tokio::pin!(winner);
    let (pid, release) = tokio::select! {
        result = &mut winner => panic!("winner missed pre-commit hook: {result:?}"),
        signal = held.recv() => signal.ok_or("no winner")?,
    };
    let contender = bus.dispatch(c, second);
    tokio::pin!(contender);
    let blocked = async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND $1=ANY(pg_blocking_pids(pid)))")
                .bind(pid).fetch_one(observer.conn()).await?;
            if waiting {
                break;
            }
        }
        if let Some(month) = month {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM sys_outbox
                WHERE org_id=$1 AND topic=$2 AND payload_jcs::jsonb->>'periodMonth'=$3",
            )
            .bind(c.org_id.as_str())
            .bind(TOPIC)
            .bind(month)
            .fetch_one(observer.conn())
            .await?;
            assert_eq!(count, 0);
        }
        Ok::<_, sqlx::Error>(())
    };
    // These are local futures. Dropping either on failure also rolls back its TenantTx.
    let observed = tokio::select! {
        result = &mut contender => panic!("contender did not wait: {result:?}"),
        result = timeout(Duration::from_millis(1500), blocked) => result,
    };
    release.send(()).map_err(|()| "winner cancelled")?;
    observed??;
    let (a, b) = tokio::join!(winner, contender);
    Ok((a?, b))
}

async fn mismatch(
    bus: &crate::pg_session::SessionBus,
    reads: &PgSemanticQuery,
    c: &TenantCtx,
    unit: &str,
    foreign: &TenantCtx,
) -> TestResult {
    let mut wrong = c.clone();
    wrong.tenant_id = foreign.tenant_id.clone();
    let q = QueryRequest {
        view_key: "ru.regimes.ausn_settlement".into(),
        filters: json!({}),
        limit: 1,
        cursor: None,
    };
    for (denied, code) in [
        (
            reads
                .execute(&wrong, q)
                .await
                .err()
                .ok_or("accepted foreign read")?,
            "axioma.authz.access_denied",
        ),
        (
            bus.dispatch(&wrong, markup(unit, "2026-03", "new-key", true))
                .await
                .err()
                .ok_or("accepted foreign submission")?,
            "SEAT_LEASE_INVALID",
        ),
        (
            bus.dispatch(&wrong, markup(unit, "2026-03", "submit", true))
                .await
                .err()
                .ok_or("accepted foreign replay")?,
            "SEAT_LEASE_INVALID",
        ),
    ] {
        assert_eq!(denied.status, 403, "{denied:?}");
        assert_eq!(denied.code, code);
    }
    Ok(())
}

#[tokio::test]
async fn markup_submits_once_across_distinct_and_shared_command_keys() -> TestResult {
    let pg = shared_pg()?;
    let c = ctx();
    let foreign = ctx();
    let admin = ensure_schema_and_orgs(pg, &[&c, &foreign], 15, 3).await?;
    // Exercise the underlying command bus without incidental license clock writes
    // serializing distinct submission keys before they reach the settlement adapter.
    let (pool, bus, reads) = open(pg, &[&c]).await?;
    let bus = crate::pg_session::SessionBus::new(bus, crate::placement(&pool, &[&c]))?;
    let unit = install(&admin, &bus, &c, false).await?;
    for (month, key, other, deadline) in [
        ("2026-03", "submit", "other", "2026-04-07"),
        ("2026-04", "repeat", "repeat", "2026-05-07"),
    ] {
        let draft = bus
            .dispatch(&c, markup(&unit, month, &format!("draft-{month}"), false))
            .await?;
        assert_eq!(draft.data["status"], "DRAFT");
        let id = draft.data["settlementId"].as_str().ok_or("draft id")?;
        let submit = |k| markup(&unit, month, k, true);
        let (win, rival) = race(&pool, &bus, &c, submit(key), submit(other)).await?;
        assert_eq!(win.status_code, 201);
        assert!(!win.idempotency_replayed);
        assert_eq!(win.data["settlementId"], id);
        assert_eq!(win.data["status"], "MARKUP_SUBMITTED");
        assert_eq!(win.data["protocolVersion"], "1.3.3");
        assert_eq!(win.data["bankMarkupDeadlineOn"], deadline);
        assert_eq!(
            win.data["localProjectedTax"],
            json!({"minor":"3000000","currency":"RUB"})
        );
        assert_eq!(win.data["minTaxApplied"], true);
        let event = win.data["outboxEventId"].as_str().ok_or("missing event")?;
        if key != other {
            let err = rival.expect_err("second transition");
            assert_eq!(err.status, 409);
            assert_eq!(err.code, "aifina.tax.ausn_period_already_settled");
            mismatch(&bus, &reads, &c, &unit, &foreign).await?;
        } else {
            let replay = match rival {
                Err(e) if e.code == "aifina.idempotency.command_in_progress" => {
                    bus.dispatch(&c, submit(key)).await?
                }
                r => r?,
            };
            assert!(replay.idempotency_replayed);
            assert_eq!(replay.cmd_receipt_id, win.cmd_receipt_id);
            assert_eq!(replay.data["settlementId"], id);
            assert_eq!(replay.data["outboxEventId"], event);
            assert_eq!(replay.data["status"], "MARKUP_SUBMITTED");
        }
        let rows = query(
            &reads,
            &c,
            "ru.regimes.ausn_settlement",
            json!({"periodMonth":month}),
        )
        .await?;
        let row = &rows["settlements"][0];
        assert_eq!(rows["settlements"].as_array().map(Vec::len), Some(1));
        assert_eq!(row["id"], id);
        assert_eq!(row["status"], "MARKUP_SUBMITTED");
        assert_eq!(row["filingUnitId"], unit);
        assert_eq!(row["periodMonth"], month);
        assert!(row["markupSubmittedAt"].is_i64());
        assert_eq!(row["localProjectedTax"], rub_json(3_000_000));
        assert_eq!(row["bankMarkupDeadlineOn"], deadline);
        let mut tx = reader(&pool, &c).await?;
        let events: Vec<String> = sqlx::query_scalar("SELECT concat_ws('/',event_id,status,payload_jcs::jsonb->>'settlementId',payload_jcs::jsonb->>'idempotencyKey')
            FROM sys_outbox WHERE org_id=$1 AND topic=$2 AND payload_jcs::jsonb->>'periodMonth'=$3")
            .bind(c.org_id.as_str()).bind(TOPIC).bind(month).fetch_all(tx.conn()).await?;
        assert_eq!(events, [format!("{event}/PENDING/{id}/{key}")]);
        let receipts: Vec<String> = sqlx::query_scalar("SELECT concat_ws('/',id,idempotency_key,
            status,status_code,result_json::jsonb->>'settlementId',result_json::jsonb->>'outboxEventId')
            FROM cmd_receipt WHERE org_id=$1 AND command_type=$2
              AND result_json::jsonb->>'periodMonth'=$3 AND result_json::jsonb->>'status'='MARKUP_SUBMITTED'")
            .bind(c.org_id.as_str()).bind(SETTLE).bind(month).fetch_all(tx.conn()).await?;
        assert_eq!(
            receipts,
            [format!(
                "{}/{key}/COMPLETED/201/{id}/{event}",
                win.cmd_receipt_id
            )]
        );
        tx.commit().await?;
    }
    Ok(())
}

pub(super) async fn june_close(
    admin: &PgPool,
    pool: &PgPool,
    bus: &crate::pg_session::SessionBus,
    reads: &PgSemanticQuery,
    c: &TenantCtx,
) -> TestResult {
    let unit = install(admin, bus, c, true).await?;
    let (lot, _) = command(
        bus,
        c,
        Call::new(
            "ru.regimes.osno.loss_pool.record",
            "prior-loss",
            json!({"filing_unit_id":unit,"origin_tax_year":2025,"original_loss":rub_json(10_000)}),
        ),
    )
    .await?;
    let period = || json!({"bookCode":"RSBU","postingPeriod":"2026-06"});
    let close = |key: &str| CommandEnvelope {
        command_key: "ledger.month_close.run".into(),
        idempotency_key: key.into(),
        payload: period(),
    };
    let runs = || query(reads, c, "fin.month_close_run", period());
    let balances = async || -> TestResult<Vec<String>> {
        let mut tx = reader(pool, c).await?;
        let rows = sqlx::query_scalar("SELECT concat_ws('/',id,status,currency_code,original_loss_minor,utilized_loss_minor,remaining_loss_minor)
            FROM ru_tax_loss_pool").fetch_all(tx.conn()).await?;
        tx.commit().await?;
        Ok(rows)
    };
    let postings = async || -> TestResult<Vec<String>> {
        let mut tx = reader(pool, c).await?;
        let rows = sqlx::query_scalar("SELECT concat_ws('/',e.close_run_id,e.description,l.side,a.code,l.currency,l.base_amount_minor)
            FROM fin_journal_entry e JOIN fin_journal_line l ON (l.org_id,l.entry_id)=(e.org_id,e.id)
            JOIN fin_account_version a ON (a.org_id,a.id)=(l.org_id,l.account_version_id)
            WHERE e.posting_period='2026-06' AND e.book_code='RSBU' AND e.recon_bridge_code='CURRENT_PROFIT_TAX'
            ORDER BY e.description,l.line_no").fetch_all(tx.conn()).await?;
        tx.commit().await?;
        Ok(rows)
    };
    assert_eq!(runs().await?["runs"], json!([]));
    assert!(postings().await?.is_empty());
    assert_eq!(balances().await?, [format!("{lot}/OPEN/RUB/10000/0/10000")]);
    let (win, rival) = race(pool, bus, c, close("cc-race-a"), close("cc-race-b")).await?;
    let other = rival?;
    let id = win.data["closeRunId"].as_str().ok_or("missing run")?;
    assert_eq!(win.data["outcome"], "EXECUTED_FRESH");
    assert_eq!(other.data["outcome"], "NOOP_ALREADY_CURRENT");
    assert_eq!(other.data["closeRunId"], id);
    assert_ne!(other.cmd_receipt_id, win.cmd_receipt_id);
    for replay in [false, true] {
        if replay {
            let again = bus.dispatch(c, close("cc-race-a")).await?;
            assert!(again.idempotency_replayed);
            assert_eq!(again.cmd_receipt_id, win.cmd_receipt_id);
            assert_eq!(again.data["closeRunId"], id);
        }
        let current = runs().await?;
        assert_eq!(current["runs"].as_array().map(Vec::len), Some(1));
        assert_eq!(current["runs"][0]["status"], "SUCCEEDED");
        assert_eq!(current["runs"][0]["id"], id);
        assert_eq!(
            balances().await?,
            [format!("{lot}/EXHAUSTED/RUB/10000/10000/0")]
        );
        assert_eq!(
            // March deducted 4% of 1,180,000. Its federal share ends in 24 minor units.
            // Whole-ruble YTD rounding gives 39,200 - 24 federal and 122,500 - 39,176 regional.
            postings().await?,
            [
                format!("{id}/Stage 8 OSNO (FB, 2026-06)/debit/99.02.Т/RUB/39176"),
                format!("{id}/Stage 8 OSNO (FB, 2026-06)/credit/68.04.1/RUB/39176"),
                format!("{id}/Stage 8 OSNO (RB, 2026-06)/debit/99.02.Т/RUB/83324"),
                format!("{id}/Stage 8 OSNO (RB, 2026-06)/credit/68.04.1/RUB/83324"),
            ]
        );
    }
    Ok(())
}
