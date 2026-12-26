//! Settlement basis checks for bank debits sharing one beneficiary INN (Z123/Z124).
use aifina_core::{
    ActorId, BusinessDate, CurrencyCode, Money, OrgId, PartyId, PaymentId, PrefixedUlid,
    ProblemDetails, TenantCtx,
};
use aifina_ports::{
    BankStatementEntryStatus, DualDbSqlTx, RawBankStatementEntry, SqlCell, SqlParam, SqlRow,
    ValidatedPaymentOrder58n,
};
use aifina_treasury::{
    adapters::sql::treasury_requests::{SETTLE, TreasurySqlHost, command},
    bdds_guard::{BddsBudgetGuard, LimitPolicy},
    dedup::{StatementDedupEngine, StatementRow, StatementScope},
    payment_request::{PaymentRequestDraft, PaymentRequestService, PaymentRequestState},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const INN: &str = "7727406020";
const ACCOUNT_20: &str = "40702810200000000001";
const PAYEE_20: &str = "40702810200000000002";

struct OrderState {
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

struct RequestState {
    draft: PaymentRequestDraft,
    state: PaymentRequestState,
    paid_minor: i64,
    settled_rows: BTreeMap<PrefixedUlid, Money>,
}

struct LimitState {
    limit_minor: i64,
    reserved_minor: i64,
    consumed_minor: i64,
}

#[derive(Default)]
struct LedgerHost {
    org_id: Option<OrgId>,
    requests: BTreeMap<String, RequestState>,
    orders: BTreeMap<String, OrderState>,
    limits: BTreeMap<String, LimitState>,
    statements: BTreeMap<String, StatementRow>,
    locks: Vec<String>,
}

impl LedgerHost {
    fn seed_request(
        &mut self,
        req_id: PaymentId,
        limit_id: &PrefixedUlid,
        amount_minor: i64,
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
            amount: Money::new(amount_minor, CurrencyCode::RUB)?,
        };
        self.orders.insert(
            req_id.to_string(),
            OrderState {
                state: "EXPORTED_FOR_HUMAN_SIGN_IN_BANK",
                external_draft_id: Some(format!("ext-{req_id}")),
                account_id: draft.payer_account_id.clone(),
                payee_party_id: draft.payee_id.clone(),
                payee_account: PAYEE_20.into(),
                currency: CurrencyCode::RUB,
                amount_minor,
                document_date: day,
                payee_inn: INN.into(),
            },
        );
        self.requests.insert(
            req_id.to_string(),
            RequestState {
                draft,
                state: PaymentRequestState::ApprovedInCalendar,
                paid_minor: 0,
                settled_rows: BTreeMap::new(),
            },
        );
        self.limits.insert(
            limit_id.to_string(),
            LimitState {
                limit_minor: amount_minor,
                reserved_minor: amount_minor,
                consumed_minor: 0,
            },
        );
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

impl DualDbSqlTx for LedgerHost {
    async fn lock_entity(&mut self, _org_id: &str, key: &str) -> Result<(), ProblemDetails> {
        self.locks.push(key.to_owned());
        Ok(())
    }

    async fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        let query_org = Self::text_arg(&args, 0)?;
        if self
            .org_id
            .as_ref()
            .is_some_and(|expected| expected.as_str() != query_org)
        {
            return Ok(Vec::new());
        }
        if sql.starts_with("SELECT limit_id FROM trs_payment_request") {
            let id = Self::text_arg(&args, 1)?;
            return Ok(self
                .requests
                .get(&id)
                .filter(|r| r.draft.org_id.as_str() == query_org)
                .map(|r| sql_row(vec![("limit_id", r.draft.limit_id.as_str())]))
                .into_iter()
                .collect());
        }
        if sql.contains("FROM trs_payment_request p JOIN balances b") {
            let scope = Self::text_arg(&args, 1)?;
            if scope != "*" {
                return Ok(Vec::new());
            }
            let id = Self::text_arg(&args, 3)?;
            let Some(req) = self
                .requests
                .get(&id)
                .filter(|r| r.draft.org_id.as_str() == query_org)
            else {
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
                ("policy", "BLOCKING_ESCALATE"),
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
                "payeeName": "Landlord",
                "amount": {"minor": o.amount_minor.to_string(), "currency": o.currency.as_str()},
                "vatCode": "NONE",
                "purpose": "Rent December 2026",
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
            return Ok(Vec::new());
        }
        Err(err(format!("unexpected query_rows SQL: {sql}")))
    }

    async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
        if sql.starts_with("UPDATE trs_bdds_limit") {
            let id = Self::text_arg(&args, 1)?;
            let lim = self
                .limits
                .get_mut(&id)
                .ok_or_else(|| err("missing limit"))?;
            lim.reserved_minor = Self::i64_arg(&args, 2)?;
            lim.consumed_minor = Self::i64_arg(&args, 3)?;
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
            return Ok(1);
        }
        Err(err(format!("unexpected execute SQL: {sql}")))
    }

    async fn verify_org(&mut self, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
        if self
            .org_id
            .as_ref()
            .is_some_and(|expected| *expected != ctx.org_id)
        {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "Organization mismatch",
            )
            .with_status(403));
        }
        Ok(())
    }
}

impl TreasurySqlHost for LedgerHost {
    fn payer_identifier_scheme(&self) -> &'static str {
        "ru.inn"
    }

    fn bank_ledger_account_sql(&self) -> &'static str {
        "a.ledger_account_id"
    }

    async fn lock_budget(&mut self, _org: &str, id: &str) -> Result<(), ProblemDetails> {
        self.locks.push(id.to_owned());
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
        tenant_id: aifina_core::TenantId::from_parts(1, 0, 1),
        org_id: OrgId::from_parts(1, 0, 1),
        actor_id: ActorId::from_parts(1, 0, 2),
        actor_kind: aifina_core::ActorKind::Human,
        session_id: aifina_core::SessionId::from_parts(1, 0, 1),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_row(
    row_id: &PrefixedUlid,
    external_id: &str,
    mutable: bool,
    status: BankStatementEntryStatus,
    booking_date: BusinessDate,
    amount_minor: i64,
    inn: &str,
    purpose: &str,
) -> Check<StatementRow> {
    let scope = StatementScope {
        org: OrgId::from_parts(1, 0, 1),
        account: PrefixedUlid::from_parts("bnk", 1, 0, 1)?,
    };
    let entry = RawBankStatementEntry {
        external_entry_id: external_id.into(),
        provider_tx_id_mutable: mutable,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status,
        booking_date,
        amount: Money::new(amount_minor, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Landlord".into(),
        counterparty_inn: inn.into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    };
    Ok(
        StatementDedupEngine::merge(&scope, &[], &[entry], || row_id.clone())?
            .pop()
            .ok_or("missing statement row")?,
    )
}

async fn run_settle(
    host: &mut LedgerHost,
    ctx: &TenantCtx,
    req_id: &PaymentId,
    tx_id: &PrefixedUlid,
) -> Result<String, ProblemDetails> {
    let raw = json!({"operation": "settle", "id": req_id, "statementId": tx_id}).to_string();
    command(host, ctx, SETTLE, &raw, 1_766_300_000).await
}

#[tokio::test]
async fn z123_settle_r_replay_and_block_cross_request_reuse() -> Check {
    let ctx = tenant_ctx();
    let mut host = LedgerHost {
        org_id: Some(ctx.org_id.clone()),
        ..Default::default()
    };
    let rent_req = PaymentId::from_parts(1, 0, 1);
    let other_req = PaymentId::from_parts(1, 0, 2);
    let rent_lim = PrefixedUlid::from_parts("lim", 1, 0, 1)?;
    let other_lim = PrefixedUlid::from_parts("lim", 1, 0, 2)?;
    host.seed_request(rent_req.clone(), &rent_lim, 18_000_000)?;
    host.seed_request(other_req.clone(), &other_lim, 10_000_000)?;

    let day = BusinessDate::new(2026, 12, 21)?;
    let row_r_id = PrefixedUlid::from_parts("txn", 1, 0, 1)?;
    let row_u_id = PrefixedUlid::from_parts("txn", 1, 0, 2)?;
    let row_r = make_row(
        &row_r_id,
        rent_req.as_str(),
        false,
        BankStatementEntryStatus::PostedSettled,
        day,
        7_000_000,
        INN,
        "Rent December 2026",
    )?;
    let row_u = make_row(
        &row_u_id,
        "u-service-ref",
        false,
        BankStatementEntryStatus::PostedSettled,
        day,
        7_000_000,
        INN,
        "One-off consulting service",
    )?;
    host.statements.insert(row_r_id.to_string(), row_r);
    host.statements.insert(row_u_id.to_string(), row_u);

    // Foreign organization and restricted scope must be denied with zero mutation.
    let mut foreign_ctx = ctx.clone();
    foreign_ctx.org_id = OrgId::from_parts(1, 0, 99);
    let foreign_err = run_settle(&mut host, &foreign_ctx, &rent_req, &row_r_id)
        .await
        .expect_err("foreign org cannot settle R");
    assert_eq!(foreign_err.status, 403);
    assert_eq!(host.requests[rent_req.as_str()].paid_minor, 0);

    let mut restricted_ctx = ctx.clone();
    restricted_ctx.visible_direction_ids = "dir_only_other".into();
    let scope_err = run_settle(&mut host, &restricted_ctx, &rent_req, &row_r_id)
        .await
        .expect_err("restricted direction scope cannot settle R");
    assert_eq!(scope_err.status, 403);
    assert_eq!(host.requests[rent_req.as_str()].paid_minor, 0);

    // Apply R -> paid 7,000,000; reserve and calendar outflow drop to 11,000,000.
    let raw = run_settle(&mut host, &ctx, &rent_req, &row_r_id).await?;
    let resp: Value = serde_json::from_str(&raw)?;
    assert_eq!(resp["status"], "PARTIALLY_PAID");
    assert_eq!(resp["paid"], json!({"minor": "7000000", "currency": "RUB"}));
    let r = &host.requests[rent_req.as_str()];
    let l = &host.limits[rent_lim.as_str()];
    assert_eq!(r.paid_minor, 7_000_000);
    assert_eq!(r.settled_rows.len(), 1);
    assert_eq!(r.settled_rows[&row_r_id].minor, 7_000_000);
    assert_eq!(
        (l.reserved_minor, l.consumed_minor),
        (11_000_000, 7_000_000)
    );

    let restored =
        PaymentRequestService::restore(r.draft.clone(), r.state, r.settled_rows.clone())?;
    assert_eq!(
        restored
            .calendar_outflow()?
            .ok_or("missing outflow")?
            .1
            .cash
            .minor,
        -11_000_000
    );

    // Replay R after lost response: zero extra consumption.
    let replay_raw = run_settle(&mut host, &ctx, &rent_req, &row_r_id).await?;
    let replay: Value = serde_json::from_str(&replay_raw)?;
    assert_eq!(replay["status"], "PARTIALLY_PAID");
    assert_eq!(
        replay["paid"],
        json!({"minor": "7000000", "currency": "RUB"})
    );
    let l = &host.limits[rent_lim.as_str()];
    assert_eq!(
        (l.reserved_minor, l.consumed_minor),
        (11_000_000, 7_000_000)
    );

    // Attempt to reuse R in a second request -> rejected 422, second request untouched.
    let err = run_settle(&mut host, &ctx, &other_req, &row_r_id)
        .await
        .expect_err("R cannot settle a second request");
    assert_eq!(err.status, 422);
    assert_eq!(err.detail, "Statement debit already allocated");
    let other_r = &host.requests[other_req.as_str()];
    let other_l = &host.limits[other_lim.as_str()];
    assert_eq!(other_r.state, PaymentRequestState::ApprovedInCalendar);
    assert_eq!(other_r.paid_minor, 0);
    assert!(other_r.settled_rows.is_empty());
    assert_eq!(
        (other_l.reserved_minor, other_l.consumed_minor),
        (10_000_000, 0)
    );

    // U remains completely unlinked to the rent request.
    assert!(
        !host.requests[rent_req.as_str()]
            .settled_rows
            .contains_key(&row_u_id)
    );
    Ok(())
}

#[tokio::test]
async fn z124_rejects_same_inn_wrong_basis_hold_mutable_ref_and_overpay() -> Check {
    let ctx = tenant_ctx();
    let mut host = LedgerHost {
        org_id: Some(ctx.org_id.clone()),
        ..Default::default()
    };
    let rent_req = PaymentId::from_parts(1, 0, 10);
    let rent_lim = PrefixedUlid::from_parts("lim", 1, 0, 10)?;
    host.seed_request(rent_req.clone(), &rent_lim, 18_000_000)?;
    let day = BusinessDate::new(2026, 12, 21)?;

    // U matches INN and amount (7,000,000) but has a different bank ref -> must be refused.
    let row_u_id = PrefixedUlid::from_parts("txn", 1, 0, 11)?;
    let row_u = make_row(
        &row_u_id,
        "u-service-ref",
        false,
        BankStatementEntryStatus::PostedSettled,
        day,
        7_000_000,
        INN,
        "One-off consulting service",
    )?;
    // Mutable ref, pending hold, expired hold, changed INN, early booking date, overpay.
    let row_mut_id = PrefixedUlid::from_parts("txn", 1, 0, 12)?;
    let row_mut = make_row(
        &row_mut_id,
        rent_req.as_str(),
        true,
        BankStatementEntryStatus::PostedSettled,
        day,
        7_000_000,
        INN,
        "Rent",
    )?;
    let row_hold_id = PrefixedUlid::from_parts("txn", 1, 0, 13)?;
    let row_hold = make_row(
        &row_hold_id,
        rent_req.as_str(),
        false,
        BankStatementEntryStatus::PendingHold,
        day,
        7_000_000,
        INN,
        "Rent",
    )?;
    let row_exp_id = PrefixedUlid::from_parts("txn", 1, 0, 14)?;
    let mut row_exp = row_hold.clone();
    row_exp.id = row_exp_id.clone();
    row_exp.expired = true;
    let row_inn_id = PrefixedUlid::from_parts("txn", 1, 0, 15)?;
    let row_inn = make_row(
        &row_inn_id,
        rent_req.as_str(),
        false,
        BankStatementEntryStatus::PostedSettled,
        day,
        7_000_000,
        "7700000001",
        "Rent",
    )?;
    let row_early_id = PrefixedUlid::from_parts("txn", 1, 0, 16)?;
    let row_early = make_row(
        &row_early_id,
        rent_req.as_str(),
        false,
        BankStatementEntryStatus::PostedSettled,
        BusinessDate::new(2026, 12, 20)?,
        7_000_000,
        INN,
        "Rent",
    )?;
    let row_over_id = PrefixedUlid::from_parts("txn", 1, 0, 17)?;
    let row_over = make_row(
        &row_over_id,
        rent_req.as_str(),
        false,
        BankStatementEntryStatus::PostedSettled,
        day,
        18_000_001,
        INN,
        "Rent",
    )?;
    for (id, row) in [
        (&row_u_id, row_u),
        (&row_mut_id, row_mut),
        (&row_hold_id, row_hold),
        (&row_exp_id, row_exp),
        (&row_inn_id, row_inn),
        (&row_early_id, row_early),
        (&row_over_id, row_over),
    ] {
        host.statements.insert(id.to_string(), row);
    }

    for bad_id in [
        &row_u_id,
        &row_mut_id,
        &row_hold_id,
        &row_exp_id,
        &row_inn_id,
        &row_early_id,
        &row_over_id,
    ] {
        let err = run_settle(&mut host, &ctx, &rent_req, bad_id)
            .await
            .expect_err("invalid debit must be rejected");
        assert_eq!(err.status, 422);
        let r = &host.requests[rent_req.as_str()];
        let l = &host.limits[rent_lim.as_str()];
        assert_eq!(r.state, PaymentRequestState::ApprovedInCalendar);
        assert_eq!(r.paid_minor, 0);
        assert!(r.settled_rows.is_empty());
        assert_eq!((l.reserved_minor, l.consumed_minor), (18_000_000, 0));
        let _ = BddsBudgetGuard::new(
            OrgId::from_parts(1, 0, 1),
            rent_lim.clone(),
            Money::new(l.limit_minor, CurrencyCode::RUB)?,
            Money::new(l.reserved_minor, CurrencyCode::RUB)?,
            Money::new(l.consumed_minor, CurrencyCode::RUB)?,
            LimitPolicy::BlockingEscalate,
        )?;
    }

    // Draft (not yet exported) order must also reject a matching stable ref.
    let row_ok_id = PrefixedUlid::from_parts("txn", 1, 0, 18)?;
    let row_ok = make_row(
        &row_ok_id,
        rent_req.as_str(),
        false,
        BankStatementEntryStatus::PostedSettled,
        day,
        7_000_000,
        INN,
        "Rent December 2026",
    )?;
    host.statements.insert(row_ok_id.to_string(), row_ok);
    host.orders.get_mut(rent_req.as_str()).ok_or("order")?.state = "DRAFT";
    let err = run_settle(&mut host, &ctx, &rent_req, &row_ok_id)
        .await
        .expect_err("draft order cannot settle");
    assert_eq!(err.status, 422);
    assert_eq!(host.requests[rent_req.as_str()].paid_minor, 0);

    // Exported order with the exact matching ref R succeeds; conflicting replay fails.
    host.orders.get_mut(rent_req.as_str()).ok_or("order")?.state =
        "EXPORTED_FOR_HUMAN_SIGN_IN_BANK";
    run_settle(&mut host, &ctx, &rent_req, &row_ok_id).await?;
    assert_eq!(host.requests[rent_req.as_str()].paid_minor, 7_000_000);
    let mut conflict = host.statements[row_ok_id.as_str()].clone();
    conflict.entry.amount = Money::new(7_000_001, CurrencyCode::RUB)?;
    host.statements.insert(row_ok_id.to_string(), conflict);
    let err = run_settle(&mut host, &ctx, &rent_req, &row_ok_id)
        .await
        .expect_err("conflicting replay amount must fail");
    assert_eq!(err.status, 422);
    assert_eq!(host.requests[rent_req.as_str()].paid_minor, 7_000_000);
    assert_eq!(host.limits[rent_lim.as_str()].reserved_minor, 11_000_000);
    assert_eq!(host.limits[rent_lim.as_str()].consumed_minor, 7_000_000);
    Ok(())
}
