//! `PROP-P3.4-01`: Order-independent chronological settlement convergence (1000 proptest cases)
//! with taxable `22/122` `HalfUp` advance VAT across both AR and AP contours.
#![allow(clippy::expect_used, clippy::panic)]

#[path = "settlement_clearing/mem_repo.rs"]
mod mem_repo;

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PartyId, PrefixedUlid, RationalRate,
    RoundingMode,
};
use aifina_ledger::application::settlement_allocation_engine::SettlementAllocationEngine;
use aifina_ledger::application::settlement_commands::{
    PostSettlementInvoiceCommand, PostSettlementPaymentCommand, SettlementConfig,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    AdvanceVatBasis, ChronologicalFact, ChronologicalFactKind, FxSettlementMode,
    PinnedAdvanceVatCoordinator, SettlementAccountMap, SettlementSide, simulate_chronological_fifo,
    verify_inv_settle_zero,
};
use mem_repo::{MemSettlementRepo, block_ready as run};
use proptest::prelude::*;

fn neutral_accounts() -> SettlementAccountMap {
    SettlementAccountMap {
        statutory_cash_code: "P.CASH".to_owned(),
        statutory_ar_code: "P.AR".to_owned(),
        statutory_ar_advance_code: "P.AR_ADV".to_owned(),
        statutory_ap_code: "P.AP".to_owned(),
        statutory_ap_advance_code: "P.AP_ADV".to_owned(),
        statutory_revenue_code: "P.REV".to_owned(),
        statutory_expense_code: "P.EXP".to_owned(),
        statutory_vat_payable_code: "P.VAT_PAY".to_owned(),
        statutory_ar_advance_vat_code: "P.AR_ADV_VAT".to_owned(),
        statutory_ap_advance_vat_code: "P.AP_ADV_VAT".to_owned(),
        mgmt_cash_code: "M.P.CASH".to_owned(),
        mgmt_ar_code: "M.P.AR".to_owned(),
        mgmt_adv_in_code: "M.P.ADV_IN".to_owned(),
        mgmt_ap_code: "M.P.AP".to_owned(),
        mgmt_adv_out_code: "M.P.ADV_OUT".to_owned(),
        mgmt_revenue_code: "M.P.REV".to_owned(),
        mgmt_expense_code: "M.P.EXP".to_owned(),
        mgmt_vat_pay_code: "M.P.VAT_PAY".to_owned(),
        mgmt_vat_rec_code: "M.P.VAT_REC".to_owned(),
    }
}

#[derive(Debug, Clone)]
struct EventSpec {
    is_payment: bool,
    day: u8,
    amount_minor: i64,
}

fn event_strategy() -> impl Strategy<Value = EventSpec> {
    (any::<bool>(), 1u8..=28u8, 1_000i64..=5_000_000i64).prop_map(
        |(is_payment, day, amount_minor)| EventSpec {
            is_payment,
            day,
            amount_minor,
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EngineOutcome {
    cash_saldo: Money,
    obl_saldo: Money,
    adv_saldo: Money,
    vat_saldo: Money,
    open_obl: Money,
    open_adv: Money,
    open_vat: Money,
}

fn run_engine_sequence(
    side: SettlementSide,
    ccy: CurrencyCode,
    events: &[EventSpec],
) -> EngineOutcome {
    let accs = neutral_accounts();
    let mut repo = MemSettlementRepo::new(&accs);
    let party = PartyId::generate();
    let contract = PrefixedUlid::generate("cnt").expect("cnt");
    let dir = PrefixedUlid::generate("dir").expect("dir");
    let art = PrefixedUlid::generate("art").expect("art");
    repo.register_scope(&party, &contract);

    let vat = PinnedAdvanceVatCoordinator;
    let mut now = 1_000_i64;
    for ev in events {
        now += 10;
        let date = BusinessDate::parse(&format!("2026-03-{:02}", ev.day)).expect("date");
        let amt = Money::new(ev.amount_minor, ccy).expect("money");
        let mut engine = SettlementAllocationEngine::new(
            &mut repo,
            &vat,
            SettlementConfig::new(64, 5_000).expect("cfg"),
        );
        if ev.is_payment {
            run(engine.post_payment(
                PostSettlementPaymentCommand {
                    document_id: DocumentId::generate(),
                    side,
                    party_id: party.clone(),
                    contract_id: contract.clone(),
                    agency_principal_party_id: None,
                    economic_date: date,
                    occurred_on: date,
                    functional_currency: ccy,
                    amount: amt,
                    bu_base: amt,
                    nu_base: amt,
                    fx_settlement_mode: FxSettlementMode::None,
                    rounding: RoundingMode::HalfUp,
                    target_invoice_id: None,
                    advance_vat_basis: Some(AdvanceVatBasis {
                        rate_code: Some("STD".to_owned()),
                        rate: RationalRate::new(22, 122).expect("22/122"),
                        rounding: RoundingMode::HalfUp,
                        vat_subaccount_code: None,
                        advance_vat_invoice_id: None,
                        tax_exempt: false,
                    }),
                    direction_id: dir.clone(),
                    article_id: art.clone(),
                    extra_dims: BTreeMap::new(),
                    is_final_payment: false,
                },
                now,
            ))
            .expect("post_payment");
        } else {
            run(engine.post_invoice(
                PostSettlementInvoiceCommand {
                    document_id: DocumentId::generate(),
                    side,
                    party_id: party.clone(),
                    contract_id: contract.clone(),
                    agency_principal_party_id: None,
                    economic_date: date,
                    occurred_on: date,
                    functional_currency: ccy,
                    amount: amt,
                    bu_base: amt,
                    nu_base: amt,
                    fx_settlement_mode: FxSettlementMode::None,
                    rounding: RoundingMode::HalfUp,
                    target_advance_id: None,
                    direction_id: dir.clone(),
                    article_id: art.clone(),
                    extra_dims: BTreeMap::new(),
                },
                now,
            ))
            .expect("post_invoice");
        }
    }

    let items: Vec<_> = repo.open_items.values().cloned().collect();
    verify_inv_settle_zero(&items).expect("INV-SETTLE-ZERO");

    let (_, _, cash_saldo) =
        repo.account_turnover_and_saldo(BookScope::Rsbu, &accs.statutory_cash_code, ccy);
    let (obl_code, adv_code, vat_code) = match side {
        SettlementSide::Ar => (
            &accs.statutory_ar_code,
            &accs.statutory_ar_advance_code,
            &accs.statutory_ar_advance_vat_code,
        ),
        SettlementSide::Ap => (
            &accs.statutory_ap_code,
            &accs.statutory_ap_advance_code,
            &accs.statutory_ap_advance_vat_code,
        ),
    };
    let (_, _, obl_saldo) = repo.account_turnover_and_saldo(BookScope::Rsbu, obl_code, ccy);
    let (_, _, adv_saldo) = repo.account_turnover_and_saldo(BookScope::Rsbu, adv_code, ccy);
    let (_, _, vat_saldo) = repo.account_turnover_and_saldo(BookScope::Rsbu, vat_code, ccy);
    let open_obl: i64 = items
        .iter()
        .filter(|i| i.item_kind.is_obligation())
        .map(|i| i.open_amount.minor)
        .sum();
    let open_adv: i64 = items
        .iter()
        .filter(|i| i.item_kind.is_advance())
        .map(|i| i.open_amount.minor)
        .sum();
    let open_vat: i64 = items
        .iter()
        .filter(|i| i.item_kind.is_advance())
        .map(|i| i.open_vat.minor)
        .sum();

    EngineOutcome {
        cash_saldo: Money::new(cash_saldo, ccy).expect("m"),
        obl_saldo: Money::new(obl_saldo, ccy).expect("m"),
        adv_saldo: Money::new(adv_saldo, ccy).expect("m"),
        vat_saldo: Money::new(vat_saldo, ccy).expect("m"),
        open_obl: Money::new(open_obl, ccy).expect("m"),
        open_adv: Money::new(open_adv, ccy).expect("m"),
        open_vat: Money::new(open_vat, ccy).expect("m"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn prop_chronological_and_engine_convergence_ar_and_ap(
        is_ap in any::<bool>(),
        use_eur in any::<bool>(),
        raw_events in prop::collection::vec(event_strategy(), 1..=8),
    ) {
        let side = if is_ap { SettlementSide::Ap } else { SettlementSide::Ar };
        let ccy = CurrencyCode::parse(if use_eur { "EUR" } else { "USD" }).expect("ccy");

        // Keep at most one event per (day, kind) so FIFO order is uniquely determined by
        // (economic_date, kind) while still exercising same-day (invoice, payment) pairs.
        let mut seen = BTreeSet::new();
        let events: Vec<EventSpec> = raw_events
            .into_iter()
            .filter(|e| seen.insert((e.day, e.is_payment)))
            .collect();
        prop_assume!(!events.is_empty());

        let mut facts: Vec<ChronologicalFact> = events
            .iter()
            .enumerate()
            .map(|(i, e)| ChronologicalFact {
                id: format!("ev_{i:03}"),
                kind: if e.is_payment { ChronologicalFactKind::Payment } else { ChronologicalFactKind::Obligation },
                economic_date: BusinessDate::parse(&format!("2026-03-{:02}", e.day)).expect("date"),
                amount: Money::new(e.amount_minor, ccy).expect("money"),
                advance_vat_rate: if e.is_payment { Some(RationalRate::new(22, 122).expect("rate")) } else { None },
                rounding: RoundingMode::HalfUp,
            })
            .collect();
        let out_a = simulate_chronological_fifo(ccy, &facts).expect("sim A");
        facts.reverse();
        let out_b = simulate_chronological_fifo(ccy, &facts).expect("sim B");
        prop_assert_eq!(out_a.open_obligation_balance, out_b.open_obligation_balance);
        prop_assert_eq!(out_a.open_advance_balance, out_b.open_advance_balance);
        prop_assert_eq!(out_a.open_advance_vat_balance, out_b.open_advance_vat_balance);
        prop_assert_eq!(out_a.bank_turnover, out_b.bank_turnover);
        prop_assert!(out_a.open_obligation_balance.minor == 0 || out_a.open_advance_balance.minor == 0);

        let mut chrono = events;
        chrono.sort_by_key(|e| (e.day, e.is_payment));
        let mut reversed = chrono.clone();
        reversed.reverse();

        let bal_chrono = run_engine_sequence(side, ccy, &chrono);
        let bal_rev = run_engine_sequence(side, ccy, &reversed);
        prop_assert_eq!(&bal_chrono, &bal_rev);
        prop_assert_eq!(bal_chrono.open_obl, out_a.open_obligation_balance);
        prop_assert_eq!(bal_chrono.open_adv, out_a.open_advance_balance);
        prop_assert_eq!(bal_chrono.open_vat, out_a.open_advance_vat_balance);
    }
}
