//! B42b integration tests: atomic dual-register settlement on one confirmed debit (Z123, Z134, Z138).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, PartyId,
    PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BankStatementEntryStatus, DualDbSqlTx, RawBankStatementEntry, SqlCell, SqlParam, SqlRow,
    ValidatedPaymentOrder58n,
};
use aifina_treasury::{
    adapters::sql::treasury_requests::{SETTLE, TreasurySqlHost, command},
    bdds_guard::LimitPolicy,
    budget_limits::{
        BudgetKind, BudgetLimitPool, BudgetRegisterEntry, BudgetReportTotal,
        reconcile_budget_totals,
    },
    dedup::{StatementDedupEngine, StatementRow, StatementScope},
    execution_limit_guard::{ExecutionLimitGuard, HandoffRequest},
    payment_request::{PaymentRequestDraft, PaymentRequestService, PaymentRequestState},
};
use serde_json::{Value, json};

type Check<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const INN: &str = "7727406020";
const ACCOUNT_20: &str = "40702810200000000001";
const PAYEE_20: &str = "40702810200000000002";
const ORG: &str = "org_01J00000000000000000000001";
const LINE_Q: &str = "bgl_01J00000000000000000000001";
const LINE_R: &str = "bgl_01J00000000000000000000002";
const HUMAN_1: &str = "usr_01J00000000000000000000001";
const PAY_Q: &str = "pay_01J00000000000000000000001";
const DIGEST_Q: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const NOW_MS: i64 = 1_767_225_600_000;

fn rub(minor: i64) -> Check<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn err(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(500)
}

fn sql_row(pairs: Vec<(&str, &str)>) -> SqlRow {
    SqlRow(
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), SqlCell::Text(v.to_owned())))
            .collect(),
    )
}

struct OrderRow {
    state: &'static str,
    external_draft_id: Option<String>,
    account_id: PrefixedUlid,
    payee_party_id: PartyId,
    payee_account: String,
    currency: CurrencyCode,
    amount_minor: i64,
    document_date: BusinessDate,
    payee_inn: String,
}

struct ReqRow {
    draft: PaymentRequestDraft,
    state: PaymentRequestState,
    paid_minor: i64,
    settled_rows: BTreeMap<PrefixedUlid, Money>,
}

struct LimitRow {
    limit_minor: i64,
    reserved_minor: i64,
    consumed_minor: i64,
}

struct CounterRow {
    currency: &'static str,
    split_status: &'static str,
    request_reserved_minor: i64,
    execution_reserved_minor: i64,
    executed_minor: i64,
    updates: usize,
}

#[derive(Default)]
struct DualCounterHost {
    requests: BTreeMap<String, ReqRow>,
    orders: BTreeMap<String, OrderRow>,
    limits: BTreeMap<String, LimitRow>,
    counters: BTreeMap<String, CounterRow>,
    statements: BTreeMap<String, StatementRow>,
    limit_updates: usize,
    request_updates: usize,
}

impl DualCounterHost {
    fn seed(
        &mut self,
        req_id: PaymentId,
        limit_id: &PrefixedUlid,
        request_amount: i64,
        limit_minor: i64,
        counter: CounterRow,
    ) -> Check {
        let day = BusinessDate::new(2026, 12, 21)?;
        let draft = PaymentRequestDraft {
            org_id: OrgId::from_parts(1, 0, 1),
            id: req_id.clone(),
            limit_id: limit_id.clone(),
            initiator: ActorId::from_parts(1, 0, 1),
            payer_account_id: PrefixedUlid::from_parts("bnk", 1, 0, 1)?,
            payee_id: PartyId::from_parts(1, 0, 1),
            payee_account: PAYEE_20.into(),
            earmarked_contract: None,
            planned_day: day,
            statutory_priority_21: 5,
            priority_bucket: 1,
            amount: Money::new(request_amount, CurrencyCode::RUB)?,
        };
        self.orders.insert(
            req_id.to_string(),
            OrderRow {
                state: "EXPORTED_FOR_HUMAN_SIGN_IN_BANK",
                external_draft_id: Some(format!("ext-{req_id}")),
                account_id: draft.payer_account_id.clone(),
                payee_party_id: draft.payee_id.clone(),
                payee_account: PAYEE_20.into(),
                currency: CurrencyCode::RUB,
                amount_minor: request_amount,
                document_date: day,
                payee_inn: INN.into(),
            },
        );
        self.requests.insert(
            req_id.to_string(),
            ReqRow {
                draft,
                state: PaymentRequestState::ApprovedInCalendar,
                paid_minor: 0,
                settled_rows: BTreeMap::new(),
            },
        );
        self.limits.insert(
            limit_id.to_string(),
            LimitRow {
                limit_minor,
                reserved_minor: counter.request_reserved_minor,
                consumed_minor: counter.executed_minor,
            },
        );
        self.counters.insert(limit_id.to_string(), counter);
        Ok(())
    }

    fn text_arg(args: &[SqlParam], idx: usize) -> Result<String, ProblemDetails> {
        match args.get(idx) {
            Some(SqlParam::Text(s)) => Ok(s.clone()),
            other => Err(err(format!("expected text arg at {idx}, got {other:?}"))),
        }
    }

    fn i64_arg(args: &[SqlParam], idx: usize) -> Result<i64, ProblemDetails> {
        match args.get(idx) {
            Some(SqlParam::Int(n)) => Ok(*n),
            other => Err(err(format!("expected i64 arg at {idx}, got {other:?}"))),
        }
    }
}

impl DualDbSqlTx for DualCounterHost {
    async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        if sql.starts_with("SELECT limit_id FROM trs_payment_request") {
            let id = Self::text_arg(&args, 1)?;
            return Ok(self
                .requests
                .get(&id)
                .map(|r| sql_row(vec![("limit_id", r.draft.limit_id.as_str())]))
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_payment_request p JOIN balances b") {
            let id = Self::text_arg(&args, 3)?;
            let Some(req) = self.requests.get(&id) else {
                return Ok(Vec::new());
            };
            let lim = &self.limits[req.draft.limit_id.as_str()];
            let state = serde_json::to_value(req.state).map_err(err)?;
            let settled_jcs = serde_json::to_string(&req.settled_rows).map_err(err)?;
            let ceiling = lim.limit_minor.to_string();
            let reserved = lim.reserved_minor.to_string();
            let consumed = lim.consumed_minor.to_string();
            let planned_day = req.draft.planned_day.to_string();
            let priority = req.draft.statutory_priority_21.to_string();
            let bucket = req.draft.priority_bucket.to_string();
            let amount = req.draft.amount.minor.to_string();
            return Ok(vec![sql_row(vec![
                ("id", req.draft.limit_id.as_str()),
                ("policy", "SIGNAL"),
                ("currency_code", "RUB"),
                ("ceiling", ceiling.as_str()),
                ("reserved", reserved.as_str()),
                ("consumed", consumed.as_str()),
                ("request_id", req.draft.id.as_str()),
                ("limit_id", req.draft.limit_id.as_str()),
                ("payer_account_id", req.draft.payer_account_id.as_str()),
                ("payee_id", req.draft.payee_id.as_str()),
                ("initiator_principal_id", req.draft.initiator.as_str()),
                ("payee_account", req.draft.payee_account.as_str()),
                ("request_currency", req.draft.amount.currency.as_str()),
                ("planned_day", planned_day.as_str()),
                ("priority", priority.as_str()),
                ("bucket", bucket.as_str()),
                ("amount", amount.as_str()),
                (
                    "state",
                    state.as_str().ok_or_else(|| err("non-string state"))?,
                ),
                ("settled_rows_jcs", settled_jcs.as_str()),
            ])]);
        }
        if sql.contains("replace(settled_rows_jcs") {
            let exclude_id = Self::text_arg(&args, 1)?;
            let needle = Self::text_arg(&args, 2)?;
            let mut hits = Vec::new();
            for (rid, r) in &self.requests {
                if rid.as_str() != exclude_id
                    && serde_json::to_string(&r.settled_rows)
                        .map_err(err)?
                        .contains(&needle)
                {
                    hits.push(sql_row(vec![("id", rid.as_str())]));
                }
            }
            return Ok(hits);
        }
        if sql.contains("FROM bnk_payment_order_58n") {
            let id = Self::text_arg(&args, 1)?;
            let Some(o) = self.orders.get(&id) else {
                return Ok(Vec::new());
            };
            let form = json!({
                "orderId": id,
                "documentNumber": "1",
                "documentDate": o.document_date.to_string(),
                "payerAccount20": ACCOUNT_20,
                "payeeAccount20": o.payee_account,
                "payeeBik9": "044525225",
                "payeeInn": o.payee_inn,
                "payeeName": "Beneficiary",
                "amount": {"minor": o.amount_minor.to_string(), "currency": o.currency.as_str()},
                "vatCode": "NONE",
                "purpose": "Approved obligation",
                "priority58n": 5
            });
            let order_jcs = form.to_string();
            let amount_minor = o.amount_minor.to_string();
            let mut pairs = vec![
                ("order_jcs", order_jcs.as_str()),
                ("state", o.state),
                ("account_id", o.account_id.as_str()),
                ("payee_party_id", o.payee_party_id.as_str()),
                ("payee_account", o.payee_account.as_str()),
                ("currency_code", o.currency.as_str()),
                ("amount_minor", amount_minor.as_str()),
            ];
            if let Some(ext) = &o.external_draft_id {
                pairs.push(("external_draft_id", ext.as_str()));
            }
            return Ok(vec![sql_row(pairs)]);
        }
        if sql.contains("FROM trs_budget_counter") {
            let limit_id = Self::text_arg(&args, 1)?;
            let Some(c) = self.counters.get(&limit_id) else {
                return Ok(Vec::new());
            };
            let req_res = c.request_reserved_minor.to_string();
            let exec_res = c.execution_reserved_minor.to_string();
            let executed = c.executed_minor.to_string();
            return Ok(vec![sql_row(vec![
                ("currency_code", c.currency),
                ("split_status", c.split_status),
                ("request_reserved_minor", req_res.as_str()),
                ("execution_reserved_minor", exec_res.as_str()),
                ("executed_minor", executed.as_str()),
            ])]);
        }
        Err(err(format!("unexpected query_rows SQL: {sql}")))
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        if sql.starts_with("UPDATE trs_budget_counter") {
            let id = Self::text_arg(&args, 1)?;
            let c = self
                .counters
                .get_mut(&id)
                .ok_or_else(|| err("missing counter"))?;
            c.request_reserved_minor = Self::i64_arg(&args, 2)?;
            c.execution_reserved_minor = Self::i64_arg(&args, 3)?;
            c.executed_minor = Self::i64_arg(&args, 4)?;
            c.updates += 1;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_bdds_limit") {
            let id = Self::text_arg(&args, 1)?;
            let lim = self
                .limits
                .get_mut(&id)
                .ok_or_else(|| err("missing limit"))?;
            lim.reserved_minor = Self::i64_arg(&args, 2)?;
            lim.consumed_minor = Self::i64_arg(&args, 3)?;
            self.limit_updates += 1;
            return Ok(1);
        }
        if sql.starts_with("UPDATE trs_payment_request") {
            let id = Self::text_arg(&args, 1)?;
            let state: PaymentRequestState =
                serde_json::from_value(json!(Self::text_arg(&args, 2)?)).map_err(err)?;
            let paid_minor = Self::i64_arg(&args, 3)?;
            let settled_rows: BTreeMap<PrefixedUlid, Money> =
                serde_json::from_str(&Self::text_arg(&args, 4)?).map_err(err)?;
            let req = self
                .requests
                .get_mut(&id)
                .ok_or_else(|| err("missing request"))?;
            req.state = state;
            req.paid_minor = paid_minor;
            req.settled_rows = settled_rows;
            self.request_updates += 1;
            return Ok(1);
        }
        Err(err(format!("unexpected execute SQL: {sql}")))
    }

    async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

impl TreasurySqlHost for DualCounterHost {
    fn payer_identifier_scheme(&self) -> &'static str {
        "ru.inn"
    }

    fn bank_ledger_account_sql(&self) -> &'static str {
        "a.ledger_account_id"
    }

    async fn lock_budget(&mut self, _org: &str, _id: &str) -> Result<(), ProblemDetails> {
        Ok(())
    }

    fn validate_payment_order(
        &self,
        form: &Value,
    ) -> Result<ValidatedPaymentOrder58n, ProblemDetails> {
        serde_json::from_value(form.clone()).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        })
    }

    fn preflight_payee(
        &self,
        _dir: &Path,
        _ctx: &TenantCtx,
        _payee_id: &PartyId,
        _order: &ValidatedPaymentOrder58n,
        _now: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn create_payment_order(
        &mut self,
        _ctx: &TenantCtx,
        _body: &str,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }

    async fn load_statement_row(
        &mut self,
        _ctx: &TenantCtx,
        id: &PrefixedUlid,
    ) -> Result<Option<StatementRow>, ProblemDetails> {
        Ok(self.statements.get(id.as_str()).cloned())
    }
}

fn tenant_ctx() -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: OrgId::from_parts(1, 0, 1),
        actor_id: ActorId::from_parts(1, 0, 2),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 7,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

fn make_row(
    row_id: &PrefixedUlid,
    external_id: &str,
    status: BankStatementEntryStatus,
    amount_minor: i64,
) -> Check<StatementRow> {
    let day = BusinessDate::new(2026, 12, 21)?;
    let scope = StatementScope {
        org: OrgId::from_parts(1, 0, 1),
        account: PrefixedUlid::from_parts("bnk", 1, 0, 1)?,
    };
    let entry = RawBankStatementEntry {
        external_entry_id: external_id.into(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status,
        booking_date: day,
        amount: Money::new(amount_minor, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Beneficiary".into(),
        counterparty_inn: INN.into(),
        purpose: "Approved obligation".into(),
        occurrence_seq: 0,
    };
    Ok(
        StatementDedupEngine::merge(&scope, &[], &[entry], || row_id.clone())?
            .pop()
            .ok_or("missing statement row")?,
    )
}

#[tokio::test]
async fn z123_lease_partial_debit_settles_both_reserves_once_and_blocks_second_request() -> Check {
    let ctx = tenant_ctx();
    let mut host = DualCounterHost::default();
    let req_1 = PaymentId::from_parts(1, 0, 1);
    let req_2 = PaymentId::from_parts(1, 0, 2);
    let limit_r = PrefixedUlid::parse_with_prefix("bgl", LINE_R)?;
    let tx_r = PrefixedUlid::from_parts("bnk", 9, 0, 1)?;
    host.seed(
        req_1.clone(),
        &limit_r,
        18_000_000,
        18_000_000,
        CounterRow {
            currency: "RUB",
            split_status: "VERIFIED",
            request_reserved_minor: 18_000_000,
            execution_reserved_minor: 18_000_000,
            executed_minor: 0,
            updates: 0,
        },
    )?;
    host.seed(
        req_2.clone(),
        &PrefixedUlid::parse_with_prefix("bgl", LINE_Q)?,
        18_000_000,
        18_000_000,
        CounterRow {
            currency: "RUB",
            split_status: "VERIFIED",
            request_reserved_minor: 18_000_000,
            execution_reserved_minor: 18_000_000,
            executed_minor: 0,
            updates: 0,
        },
    )?;
    host.statements.insert(
        tx_r.to_string(),
        make_row(
            &tx_r,
            &format!("ext-{req_1}"),
            BankStatementEntryStatus::PostedSettled,
            7_000_000,
        )?,
    );

    let payload_1 = json!({
        "operation": "settle",
        "id": req_1,
        "statementId": tx_r,
    })
    .to_string();
    let first: Value =
        serde_json::from_str(&command(&mut host, &ctx, SETTLE, &payload_1, NOW_MS).await?)?;
    assert_eq!(first["status"], "PARTIALLY_PAID");
    assert_eq!(first["paid"]["minor"], "7000000");
    assert_eq!(first["outstanding"]["minor"], "11000000");
    assert_eq!(first["requestReserved"]["minor"], "11000000");
    assert_eq!(first["executionReserved"]["minor"], "11000000");
    assert_eq!(first["executed"]["minor"], "7000000");
    assert_eq!(first["replayed"], false);
    assert_eq!(host.counters[LINE_R].updates, 1);

    // Replay same statement row: zero additional mutations.
    let replay: Value =
        serde_json::from_str(&command(&mut host, &ctx, SETTLE, &payload_1, NOW_MS + 1).await?)?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["paid"]["minor"], "7000000");
    assert_eq!(replay["requestReserved"]["minor"], "11000000");
    assert_eq!(replay["executionReserved"]["minor"], "11000000");
    assert_eq!(replay["executed"]["minor"], "7000000");
    assert_eq!(host.counters[LINE_R].updates, 1);
    assert_eq!(host.limit_updates, 1);
    assert_eq!(host.request_updates, 1);

    // Attempting to reuse R on a second request fails and leaves it untouched.
    let payload_2 = json!({
        "operation": "settle",
        "id": req_2,
        "statementId": tx_r,
    })
    .to_string();
    let reuse_err = command(&mut host, &ctx, SETTLE, &payload_2, NOW_MS + 2)
        .await
        .err()
        .ok_or("expected duplicate debit rejection")?;
    assert!(reuse_err.detail.contains("already allocated"));
    assert_eq!(host.requests[&req_2.to_string()].paid_minor, 0);
    assert_eq!(host.counters[LINE_Q].request_reserved_minor, 18_000_000);
    assert_eq!(host.counters[LINE_Q].execution_reserved_minor, 18_000_000);
    Ok(())
}

#[tokio::test]
async fn z138_dual_register_settlement_replay_hold_replacement_and_insufficient_reserve() -> Check {
    // 1. Domain guard on signal branch of Z134 with concurrent replay from two devices.
    let mut pool = BudgetLimitPool::new(
        OrgId::parse(ORG)?,
        BudgetKind::Bdds,
        "2026-12",
        PrefixedUlid::parse_with_prefix("bgl", LINE_Q)?,
        rub(10_000_000)?,
        rub(8_000_000)?,
        LimitPolicy::Signal,
    )?
    .with_opening_balances(rub(11_000_000)?, rub(1_000_000)?, rub(6_000_000)?)?;
    pool.set_execution_policy(LimitPolicy::Signal);
    let mut guard = ExecutionLimitGuard::new(pool);
    let _ = guard.authorize_handoff(
        HandoffRequest {
            attempt_key: "k-z138".into(),
            intent_digest: DIGEST_Q.into(),
            order_id: PaymentId::parse(PAY_Q)?,
            order_version: 1,
            actor_id: ActorId::parse(HUMAN_1)?,
            actor_kind: ActorKind::Human,
            policy_epoch: 7,
            amount: rub(2_000_000)?,
            expires_at_ms: NOW_MS + 60_000,
        },
        NOW_MS,
    )?;
    let _ = guard.record_queued("k-z138", "job_01J00000000000000000000001")?;
    let tx_q = PrefixedUlid::from_parts("bnk", 8, 0, 1)?;

    let shared = Arc::new(Mutex::new(guard));
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let g = Arc::clone(&shared);
        let b = Arc::clone(&barrier);
        let row_id = tx_q.clone();
        handles.push(thread::spawn(
            move || -> Check<(bool, i64, i64, i64, i64)> {
                let amt = Money::new(500_000, CurrencyCode::RUB)?;
                b.wait();
                let mut locked = g.lock().unwrap_or_else(|e| e.into_inner());
                let receipt = locked.settle_debit(
                    "k-z138",
                    &row_id,
                    BankStatementEntryStatus::PostedSettled,
                    amt,
                )?;
                Ok((
                    receipt.replayed,
                    receipt.open_amount.minor,
                    receipt.request_reserved_after.minor,
                    receipt.execution_reserved_after.minor,
                    receipt.executed_after.minor,
                ))
            },
        ));
    }
    let mut results = Vec::new();
    for h in handles {
        results.push(h.join().map_err(|_| "thread panicked")??);
    }
    assert_eq!(results.iter().filter(|r| !r.0).count(), 1);
    assert_eq!(results.iter().filter(|r| r.0).count(), 1);
    for r in results {
        assert_eq!(r.1, 1_500_000);
        assert_eq!(r.2, 10_500_000);
        assert_eq!(r.3, 2_500_000);
        assert_eq!(r.4, 6_500_000);
    }

    // Replacing/submitting an unconfirmed hold fails closed without touching reserves.
    {
        let mut locked = shared.lock().unwrap_or_else(|e| e.into_inner());
        let hold_err = locked
            .settle_debit(
                "k-z138",
                &PrefixedUlid::from_parts("bnk", 8, 0, 2)?,
                BankStatementEntryStatus::PendingHold,
                rub(500_000)?,
            )
            .err()
            .ok_or("expected pending hold rejection")?;
        assert_eq!(hold_err.status, 409);
        assert_eq!(hold_err.code, "aifina.treasury.debit_not_settled");
        assert_eq!(locked.balances().0, rub(10_500_000)?);
        assert_eq!(locked.balances().2, rub(2_500_000)?);
        assert_eq!(locked.balances().3, rub(6_500_000)?);
    }

    // 2. SQL settlement path (lifecycle::apply) with VERIFIED trs_budget_counter.
    let ctx = tenant_ctx();
    let mut host = DualCounterHost::default();
    let req_q = PaymentId::parse(PAY_Q)?;
    let limit_q = PrefixedUlid::parse_with_prefix("bgl", LINE_Q)?;
    host.seed(
        req_q.clone(),
        &limit_q,
        2_000_000,
        10_000_000,
        CounterRow {
            currency: "RUB",
            split_status: "VERIFIED",
            request_reserved_minor: 11_000_000,
            execution_reserved_minor: 3_000_000,
            executed_minor: 6_000_000,
            updates: 0,
        },
    )?;
    host.statements.insert(
        tx_q.to_string(),
        make_row(
            &tx_q,
            &format!("ext-{req_q}"),
            BankStatementEntryStatus::PostedSettled,
            500_000,
        )?,
    );
    let payload = json!({"operation": "settle", "id": req_q, "statementId": tx_q}).to_string();
    let out: Value =
        serde_json::from_str(&command(&mut host, &ctx, SETTLE, &payload, NOW_MS).await?)?;
    assert_eq!(out["outstanding"]["minor"], "1500000");
    assert_eq!(out["requestReserved"]["minor"], "10500000");
    assert_eq!(out["executionReserved"]["minor"], "2500000");
    assert_eq!(out["executed"]["minor"], "6500000");
    assert_eq!(out["replayed"], false);

    // Calendar outflow reflects remaining 1_500_000 on Q.
    let req_state = &host.requests[&req_q.to_string()];
    let svc = PaymentRequestService::restore(
        req_state.draft.clone(),
        req_state.state,
        req_state.settled_rows.clone(),
    )?;
    let (_, move_q) = svc.calendar_outflow()?.ok_or("expected calendar outflow")?;
    assert_eq!(move_q.cash, rub(-1_500_000)?);

    // Replace statement row with PendingHold -> rejected, counters unchanged.
    host.statements.insert(
        tx_q.to_string(),
        make_row(
            &tx_q,
            &format!("ext-{req_q}"),
            BankStatementEntryStatus::PendingHold,
            500_000,
        )?,
    );
    assert!(
        command(&mut host, &ctx, SETTLE, &payload, NOW_MS + 1)
            .await
            .is_err()
    );
    assert_eq!(host.counters[LINE_Q].request_reserved_minor, 10_500_000);
    assert_eq!(host.counters[LINE_Q].execution_reserved_minor, 2_500_000);
    assert_eq!(host.counters[LINE_Q].executed_minor, 6_500_000);
    assert_eq!(host.counters[LINE_Q].updates, 1);

    // Reconciliation check matches executed register.
    assert!(
        reconcile_budget_totals(
            &[BudgetReportTotal {
                kind: BudgetKind::Bdds,
                period: "2026-12".into(),
                total: rub(6_500_000)?,
            }],
            &[
                BudgetRegisterEntry {
                    kind: BudgetKind::Bdds,
                    period: "2026-12".into(),
                    amount: rub(6_000_000)?,
                },
                BudgetRegisterEntry {
                    kind: BudgetKind::Bdds,
                    period: "2026-12".into(),
                    amount: rub(500_000)?,
                },
            ],
        )
        .is_ok()
    );

    // 3. Negative case: UNSPLIT_LEGACY_HOLD blocks settlement with 409 and zero mutations.
    let mut legacy = DualCounterHost::default();
    legacy.seed(
        req_q.clone(),
        &limit_q,
        2_000_000,
        10_000_000,
        CounterRow {
            currency: "RUB",
            split_status: "UNSPLIT_LEGACY_HOLD",
            request_reserved_minor: 11_000_000,
            execution_reserved_minor: 3_000_000,
            executed_minor: 6_000_000,
            updates: 0,
        },
    )?;
    legacy.statements.insert(
        tx_q.to_string(),
        make_row(
            &tx_q,
            &format!("ext-{req_q}"),
            BankStatementEntryStatus::PostedSettled,
            500_000,
        )?,
    );
    let legacy_err = command(&mut legacy, &ctx, SETTLE, &payload, NOW_MS)
        .await
        .err()
        .ok_or("expected unsplit legacy hold error")?;
    assert_eq!(legacy_err.status, 409);
    assert_eq!(
        legacy_err.code,
        "aifina.treasury.budget_unsplit_legacy_hold"
    );
    assert_eq!(legacy.limit_updates, 0);
    assert_eq!(legacy.request_updates, 0);

    // 4. Negative case: BudgetLimitPool::settle_both leaves both reserves untouched on insufficiency.
    let mut short_pool = BudgetLimitPool::new(
        OrgId::parse(ORG)?,
        BudgetKind::Bdds,
        "2026-12",
        limit_q,
        rub(10_000_000)?,
        rub(8_000_000)?,
        LimitPolicy::Signal,
    )?
    .with_opening_balances(rub(1_000_000)?, rub(400_000)?, rub(6_000_000)?)?;
    let insuff_err = short_pool
        .settle_both(rub(500_000)?)
        .err()
        .ok_or("expected insufficient execution reserve")?;
    assert_eq!(insuff_err.status, 409);
    assert_eq!(short_pool.request_balances().0, rub(1_000_000)?);
    assert_eq!(short_pool.execution_balances().0, rub(400_000)?);
    assert_eq!(short_pool.execution_balances().1, rub(6_000_000)?);
    Ok(())
}
