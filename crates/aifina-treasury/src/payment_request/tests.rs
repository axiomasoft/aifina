use super::*;
use crate::{
    bdds_guard::LimitPolicy::{self, BlockingEscalate, Signal},
    dedup::{StatementDedupEngine, StatementScope},
    payments::payee_preflight::{AccountChange, PayeePreflightFacts},
};
use PaymentRequestState::*;
use aifina_authz::adaptive_sod::InMemorySodAuditSink;
use aifina_core::CurrencyCode;
use aifina_ports::RawBankStatementEntry;

mod governance;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const INVALID: &str = "aifina.validation.invalid_payload";
const BEC: &str = "aifina.bank.bec_account_quarantined";

fn denied<T>(result: Result<T, ProblemDetails>, code: &str) -> Test<ProblemDetails> {
    let e = result.err().ok_or("unexpected success")?;
    assert_eq!(e.code, code);
    Ok(e)
}

fn cash(n: i64) -> Test<Money> {
    Ok(Money::new(n, CurrencyCode::EUR)?)
}
fn actor(n: u64) -> ActorId {
    ActorId::from_parts(1, 0, n)
}
fn org() -> OrgId {
    OrgId::from_parts(1, 0, 1)
}
fn key(prefix: &str, n: u64) -> Test<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 1, 0, n)?)
}

fn draft(n: u64, amount: i64) -> Test<PaymentRequestDraft> {
    Ok(PaymentRequestDraft {
        org_id: org(),
        id: PaymentId::from_parts(1, 0, n),
        initiator: actor(1),
        limit_id: key("lim", 1)?,
        payer_account_id: key("bnk", 1)?,
        payee_id: PartyId::from_parts(1, 0, 1),
        payee_account: "12345678901234567890".into(),
        earmarked_contract: None,
        planned_day: BusinessDate::new(2026, 12, 8)?,
        statutory_priority_21: 5,
        priority_bucket: 1,
        amount: cash(amount)?,
    })
}

struct Case {
    request: PaymentRequestService,
    line: BddsBudgetGuard,
    engine: AdaptiveSodEngine,
    ctx: SodExecutionContext,
    audit: InMemorySodAuditSink,
}

impl Case {
    fn new(n: u64, total: i64, limit: i64, policy: LimitPolicy) -> Test<Self> {
        Ok(Self {
            request: PaymentRequestService::new(draft(n, total)?, &org(), &actor(1), false)?,
            // Other commitments and expenditure must survive every transition.
            line: BddsBudgetGuard::new(
                org(),
                key("lim", 1)?,
                cash(limit)?,
                cash(20)?,
                cash(30)?,
                policy,
            )?,
            engine: AdaptiveSodEngine::default(),
            ctx: SodExecutionContext::new(
                org(),
                actor(2).to_string(),
                "treasury.payment_request.approve",
                "trs_payment_request",
                PaymentId::from_parts(1, 0, n).to_string(),
                100,
            ),
            audit: InMemorySodAuditSink::default(),
        })
    }

    fn approve(
        &mut self,
        proof: Option<&BreakGlassInput<'_>>,
    ) -> Result<Reservation, ProblemDetails> {
        self.request.approve(
            &mut self.line,
            &mut self.engine,
            &self.ctx,
            proof,
            &mut self.audit,
        )
    }

    fn settle(&mut self, row: &StatementRow) -> Result<(), ProblemDetails> {
        self.request.settle(&mut self.line, row)
    }

    fn check(&self, state: PaymentRequestState, outstanding: i64, debits: &[(u64, i64)]) -> Test {
        let paid: i64 = debits.iter().map(|(_, amount)| amount).sum();
        assert_eq!(self.request.state(), state);
        assert_eq!(self.request.paid(), cash(paid)?);
        assert_eq!(self.request.settled_rows().len(), debits.len());
        for &(id, amount) in debits {
            assert_eq!(
                self.request.settled_rows().get(&key("txn", id)?),
                Some(&cash(amount)?)
            );
        }
        assert_eq!(
            self.line.balances(),
            (cash(20 + outstanding)?, cash(30 + paid)?)
        );
        let flow = self
            .request
            .calendar_outflow()?
            .map(|(_, movement)| movement.cash);
        assert_eq!(flow, (outstanding > 0).then_some(cash(-outstanding)?));
        Ok(())
    }
}

struct Evidence(AccountChange);
impl PayeePreflight for Evidence {
    fn facts(&self, _: &OrgId, _: &PartyId, _: &ValidatedPaymentOrder58n) -> PayeePreflightFacts {
        PayeePreflightFacts {
            payee_active: true,
            bank_active: true,
            account_matches_payee: true,
            account_change: self.0,
        }
    }
}

fn order(total: i64) -> Test<ValidatedPaymentOrder58n> {
    Ok(ValidatedPaymentOrder58n {
        order_id: key("pay", 1)?,
        document_number: "1".into(),
        document_date: BusinessDate::new(2026, 12, 8)?,
        payer_account20: "12345678901234567891".into(),
        payee_account20: "12345678901234567890".into(),
        payee_bik9: "123456789".into(),
        payee_inn: "1234567890".into(),
        payee_name: "Payee".into(),
        amount: cash(total)?,
        vat_code: "NONE".into(),
        purpose: "Services".into(),
        priority_58n: 5,
    })
}

fn debit(id: u64, amount: i64) -> Test<StatementRow> {
    let scope = StatementScope {
        org: org(),
        account: key("bnk", 1)?,
    };
    let entry = RawBankStatementEntry {
        external_entry_id: format!("debit-{id}"),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: BusinessDate::new(2026, 12, 8)?,
        amount: cash(amount)?,
        is_credit: false,
        counterparty_name: String::new(),
        counterparty_inn: String::new(),
        purpose: String::new(),
        occurrence_seq: 0,
    };
    let row_id = key("txn", id)?;
    Ok(
        StatementDedupEngine::merge(&scope, &[], &[entry], || row_id.clone())?
            .pop()
            .ok_or("missing debit")?,
    )
}

#[test]
fn seeded_reservations_track_only_unique_confirmed_debits() -> Test {
    // Deterministic permutation of 1,000 amounts. Each block covers all policy/exit pairs.
    const SEED: i64 = 713;
    for n in 0..1000_u64 {
        let sample = (SEED + 791 * i64::try_from(n)?) % 1000;
        let total = 1000 + sample;
        let first = 1 + (sample * 137) % (total - 1);
        let rest = total - first;
        let (policy, limit, expected) = match n % 4 {
            0 => (BlockingEscalate, total + 49, Reservation::EscalatedCfo),
            1 => (Signal, total + 49, Reservation::Signalled),
            2 => (BlockingEscalate, total + 50, Reservation::WithinLimit),
            _ => (Signal, total + 50, Reservation::WithinLimit),
        };
        let mut c = Case::new(n, total, limit, policy)?;
        let order = order(total)?;
        c.check(Draft, 0, &[])?;
        denied(
            c.request
                .preflight(&order, &Evidence(AccountChange::Unconfirmed)),
            BEC,
        )?;
        c.check(BecHold, 0, &[])?;
        denied(c.approve(None), BEC)?;
        c.check(BecHold, 0, &[])?;
        c.request
            .preflight(&order, &Evidence(AccountChange::Confirmed))?;
        c.check(Draft, 0, &[])?;
        assert_eq!(c.approve(None)?, expected);
        if expected == Reservation::EscalatedCfo {
            c.check(EscalatedCfo, 0, &[])?;
            assert_eq!(c.approve(None)?, Reservation::EscalatedCfo);
            c.check(EscalatedCfo, 0, &[])?;
            c.request.cancel(&mut c.line)?;
            c.check(Cancelled, 0, &[])?;
            continue;
        }
        c.check(ApprovedInCalendar, total, &[])?;
        denied(c.approve(None), INVALID)?;
        c.check(ApprovedInCalendar, total, &[])?;
        let mut pending = debit(1, first)?;
        pending.entry.status = BankStatementEntryStatus::PendingHold;
        c.settle(&pending)?;
        c.check(ApprovedInCalendar, total, &[])?;
        if n % 5 == 0 {
            c.request.cancel(&mut c.line)?;
            c.check(Cancelled, 0, &[])?;
            denied(c.settle(&debit(1, first)?), INVALID)?;
            c.check(Cancelled, 0, &[])?;
            continue;
        }
        c.settle(&debit(1, first)?)?;
        c.check(PartiallyPaid, rest, &[(1, first)])?;
        // Rebuild independently from the known event prefix, including the budget line.
        c.request = PaymentRequestService::restore(
            draft(n, total)?,
            PartiallyPaid,
            BTreeMap::from([(key("txn", 1)?, cash(first)?)]),
        )?;
        c.line = BddsBudgetGuard::new(
            org(),
            key("lim", 1)?,
            cash(limit)?,
            cash(20 + rest)?,
            cash(30 + first)?,
            policy,
        )?;
        c.check(PartiallyPaid, rest, &[(1, first)])?;
        c.settle(&debit(1, first)?)?;
        c.check(PartiallyPaid, rest, &[(1, first)])?;
        for bad in [debit(1, first + 1)?, debit(2, rest + 1)?] {
            denied(c.settle(&bad), INVALID)?;
            c.check(PartiallyPaid, rest, &[(1, first)])?;
        }
        if n % 5 <= 2 {
            c.request.cancel(&mut c.line)?;
            c.check(Cancelled, 0, &[(1, first)])?;
            c.request.cancel(&mut c.line)?;
            c.settle(&debit(1, first)?)?;
            denied(c.settle(&debit(2, rest)?), INVALID)?;
            c.check(Cancelled, 0, &[(1, first)])?;
        } else {
            c.settle(&debit(2, rest)?)?;
            c.check(Paid, 0, &[(1, first), (2, rest)])?;
            c.settle(&debit(2, rest)?)?;
            denied(c.request.cancel(&mut c.line), INVALID)?;
            c.check(Paid, 0, &[(1, first), (2, rest)])?;
        }
    }
    Ok(())
}

#[test]
fn incorrect_debit_scope_or_direction_never_consumes_the_line() -> Test {
    let mut c = Case::new(1, 1250, 1300, BlockingEscalate)?;
    assert_eq!(c.approve(None)?, Reservation::WithinLimit);
    let mut credit = debit(1, 500)?;
    credit.entry.is_credit = true;
    let mut foreign = debit(2, 500)?;
    foreign.scope.org = OrgId::from_parts(1, 0, 2);
    let mut unrelated = debit(3, 500)?;
    unrelated.scope.account = key("bnk", 2)?;
    let mut fx = debit(4, 500)?;
    fx.entry.amount = Money::new(500, CurrencyCode::USD)?;
    for bad in [credit, foreign, unrelated, fx] {
        denied(c.settle(&bad), INVALID)?;
        c.check(ApprovedInCalendar, 1250, &[])?;
    }
    for (tenant, id) in [(org(), 2), (OrgId::from_parts(1, 0, 2), 1)] {
        let mut wrong = BddsBudgetGuard::new(
            tenant,
            key("lim", id)?,
            cash(2000)?,
            cash(1300)?,
            cash(42)?,
            Signal,
        )?;
        denied(c.request.settle(&mut wrong, &debit(1, 500)?), INVALID)?;
        denied(c.request.cancel(&mut wrong), INVALID)?;
        assert_eq!(wrong.balances(), (cash(1300)?, cash(42)?));
        c.check(ApprovedInCalendar, 1250, &[])?;
    }
    Ok(())
}

#[test]
fn restore_refuses_contradictory_evidence() -> Test {
    for (state, paid) in [
        (Draft, 1),
        (BecHold, 1),
        (EscalatedCfo, 1),
        (ApprovedInCalendar, 1),
        (PartiallyPaid, 0),
        (PartiallyPaid, -1),
        (PartiallyPaid, 1250),
        (Paid, 1249),
        (Paid, 1251),
        (Cancelled, 1250),
    ] {
        denied(
            PaymentRequestService::restore(
                draft(1, 1250)?,
                state,
                BTreeMap::from([(key("txn", 1)?, cash(paid)?)]),
            ),
            INVALID,
        )?;
    }
    denied(
        PaymentRequestService::restore(draft(1, 1250)?, PartiallyPaid, BTreeMap::new()),
        INVALID,
    )?;
    Ok(())
}

#[test]
fn restored_terminal_states_replay_only_recorded_debits() -> Test {
    for (state, consumed, debits) in [
        (Cancelled, 451, vec![(1, 421)]),
        (Paid, 1280, vec![(1, 421), (2, 829)]),
    ] {
        let mut c = Case::new(1, 1250, 1300, BlockingEscalate)?;
        let mut history = BTreeMap::from([(key("txn", 1)?, cash(421)?)]);
        if state == Paid {
            history.insert(key("txn", 2)?, cash(829)?);
        }
        c.request = PaymentRequestService::restore(draft(1, 1250)?, state, history)?;
        c.line = BddsBudgetGuard::new(
            org(),
            key("lim", 1)?,
            cash(1300)?,
            cash(20)?,
            cash(consumed)?,
            BlockingEscalate,
        )?;
        c.check(state, 0, &debits)?;
        c.settle(&debit(1, 421)?)?;
        c.check(state, 0, &debits)?;
        denied(c.settle(&debit(1, 420)?), INVALID)?;
        denied(c.settle(&debit(3, 1)?), INVALID)?;
        c.check(state, 0, &debits)?;
    }
    Ok(())
}
