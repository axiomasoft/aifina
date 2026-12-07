//! Fast domain & application tests for `SettlementAllocationEngine` (0 SQL, 0 country tokens).
#![allow(clippy::expect_used, clippy::panic)]

#[path = "settlement_clearing/guards_and_netting.rs"]
mod guards_and_netting;
#[path = "settlement_clearing/mem_repo.rs"]
mod mem_repo;

use std::collections::BTreeMap;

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
    AdvanceVatBasis, FxSettlementMode, PeriodLockState, PinnedAdvanceVatCoordinator, ReclassPolicy,
    SettlementAccountMap, SettlementSide, TaxPeriodLockState, TelescopicVatAllocator, VatSheetKind,
};
use mem_repo::{MemSettlementRepo, block_ready as run};

fn neutral_accounts(prefix: &str) -> SettlementAccountMap {
    SettlementAccountMap {
        statutory_cash_code: format!("{prefix}.CASH"),
        statutory_ar_code: format!("{prefix}.AR"),
        statutory_ar_advance_code: format!("{prefix}.AR_ADV"),
        statutory_ap_code: format!("{prefix}.AP"),
        statutory_ap_advance_code: format!("{prefix}.AP_ADV"),
        statutory_revenue_code: format!("{prefix}.REV"),
        statutory_expense_code: format!("{prefix}.EXP"),
        statutory_vat_payable_code: format!("{prefix}.VAT_PAY"),
        statutory_ar_advance_vat_code: format!("{prefix}.AR_ADV_VAT"),
        statutory_ap_advance_vat_code: format!("{prefix}.AP_ADV_VAT"),
        mgmt_cash_code: format!("M.{prefix}.CASH"),
        mgmt_ar_code: format!("M.{prefix}.AR"),
        mgmt_adv_in_code: format!("M.{prefix}.ADV_IN"),
        mgmt_ap_code: format!("M.{prefix}.AP"),
        mgmt_adv_out_code: format!("M.{prefix}.ADV_OUT"),
        mgmt_revenue_code: format!("M.{prefix}.REV"),
        mgmt_expense_code: format!("M.{prefix}.EXP"),
        mgmt_vat_pay_code: format!("M.{prefix}.VAT_PAY"),
        mgmt_vat_rec_code: format!("M.{prefix}.VAT_REC"),
    }
}

fn ccy(code: &str) -> CurrencyCode {
    CurrencyCode::parse(code).expect("currency")
}
fn m(minor: i64, code: &str) -> Money {
    Money::new(minor, ccy(code)).expect("money")
}
fn d(iso: &str) -> BusinessDate {
    BusinessDate::parse(iso).expect("date")
}
fn cfg() -> SettlementConfig {
    SettlementConfig::new(64, 5_000).expect("cfg")
}

struct Fixture {
    accs: SettlementAccountMap,
    repo: MemSettlementRepo,
    party: PartyId,
    contract: PrefixedUlid,
    dir: PrefixedUlid,
    art: PrefixedUlid,
}

impl Fixture {
    fn new(prefix: &str) -> Self {
        let accs = neutral_accounts(prefix);
        let mut repo = MemSettlementRepo::new(&accs);
        let party = PartyId::generate();
        let contract = PrefixedUlid::generate("cnt").expect("cnt");
        let dir = PrefixedUlid::generate("dir").expect("dir");
        let art = PrefixedUlid::generate("art").expect("art");
        repo.register_scope(&party, &contract);
        Self {
            accs,
            repo,
            party,
            contract,
            dir,
            art,
        }
    }

    fn inv_cmd(
        &self,
        side: SettlementSide,
        econ: &str,
        occ: &str,
        amt: i64,
    ) -> PostSettlementInvoiceCommand {
        PostSettlementInvoiceCommand {
            document_id: DocumentId::generate(),
            side,
            party_id: self.party.clone(),
            contract_id: self.contract.clone(),
            agency_principal_party_id: None,
            economic_date: d(econ),
            occurred_on: d(occ),
            functional_currency: ccy("USD"),
            amount: m(amt, "USD"),
            bu_base: m(amt, "USD"),
            nu_base: m(amt, "USD"),
            fx_settlement_mode: FxSettlementMode::None,
            rounding: RoundingMode::HalfUp,
            target_advance_id: None,
            direction_id: self.dir.clone(),
            article_id: self.art.clone(),
            extra_dims: BTreeMap::new(),
            accounts: self.accs.clone(),
        }
    }

    fn pay_cmd(
        &self,
        side: SettlementSide,
        econ: &str,
        occ: &str,
        amt: i64,
        basis: Option<AdvanceVatBasis>,
    ) -> PostSettlementPaymentCommand {
        PostSettlementPaymentCommand {
            document_id: DocumentId::generate(),
            side,
            party_id: self.party.clone(),
            contract_id: self.contract.clone(),
            agency_principal_party_id: None,
            economic_date: d(econ),
            occurred_on: d(occ),
            functional_currency: ccy("USD"),
            amount: m(amt, "USD"),
            bu_base: m(amt, "USD"),
            nu_base: m(amt, "USD"),
            fx_settlement_mode: FxSettlementMode::None,
            rounding: RoundingMode::HalfUp,
            target_invoice_id: None,
            advance_vat_basis: basis,
            direction_id: self.dir.clone(),
            article_id: self.art.clone(),
            extra_dims: BTreeMap::new(),
            accounts: self.accs.clone(),
        }
    }

    fn vat_basis(&self, side: SettlementSide, num: i64, den: i64, exempt: bool) -> AdvanceVatBasis {
        let sub = match side {
            SettlementSide::Ar => self.accs.statutory_ar_advance_vat_code.clone(),
            SettlementSide::Ap => self.accs.statutory_ap_advance_vat_code.clone(),
        };
        AdvanceVatBasis {
            rate_code: Some(if exempt { "EXEMPT" } else { "STD" }.to_owned()),
            rate: RationalRate::new(num, den).expect("rate"),
            rounding: RoundingMode::HalfUp,
            vat_subaccount_code: sub,
            advance_vat_invoice_id: if exempt {
                None
            } else {
                Some(PrefixedUlid::generate("doc").expect("doc"))
            },
            tax_exempt: exempt,
        }
    }
}

#[test]
fn direct_on_pay_ar_and_ap_with_neutral_code_swap_invariance() {
    let vat = PinnedAdvanceVatCoordinator;
    for side in [SettlementSide::Ar, SettlementSide::Ap] {
        let mut results = Vec::new();
        for prefix in ["S1", "ALT99"] {
            let mut fx = Fixture::new(prefix);
            let inv_cmd = fx.inv_cmd(side, "2026-03-01", "2026-03-01", 10_000_000);
            let pay_cmd = fx.pay_cmd(
                side,
                "2026-03-05",
                "2026-03-05",
                15_000_000,
                Some(fx.vat_basis(side, 22, 122, false)),
            );
            let mut engine = SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg());
            let inv_rec = run(engine.post_invoice(inv_cmd, 1000)).expect("inv");
            let pay_rec = run(engine.post_payment(pay_cmd, 2000)).expect("pay");

            let inv_item = &fx.repo.open_items[inv_rec.open_item_id.as_ref().expect("inv")];
            let adv_item = &fx.repo.open_items[pay_rec.advance_open_item_id.as_ref().expect("adv")];
            assert_eq!(inv_item.open_amount.minor, 0);
            assert_eq!(adv_item.open_amount.minor, 5_000_000);
            assert_eq!(adv_item.open_vat.minor, 901_639);
            results.push((
                inv_item.open_amount,
                adv_item.open_amount,
                adv_item.open_vat,
            ));
        }
        assert_eq!(
            results[0], results[1],
            "neutral account-code swap must preserve identical allocations"
        );
    }
}

#[test]
fn telescopic_clearing_three_tranches_and_transitional_advance_zero_drift() {
    let vat = PinnedAdvanceVatCoordinator;
    for side in [SettlementSide::Ar, SettlementSide::Ap] {
        let mut fx = Fixture::new("TEL");
        let pay_cmd = fx.pay_cmd(
            side,
            "2026-03-01",
            "2026-03-01",
            1_000_000,
            Some(fx.vat_basis(side, 22, 122, false)),
        );
        let pay =
            run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg())
                .post_payment(pay_cmd, 1000))
            .expect("adv");
        let adv_id = pay.advance_open_item_id.expect("adv");
        assert_eq!(fx.repo.open_items[&adv_id].orig_vat.minor, 180_328);

        let mut vat_slices = Vec::new();
        for (i, tranche) in [333_333_i64, 333_333, 333_334].into_iter().enumerate() {
            let day = format!("2026-03-0{}", i + 2);
            let cmd = fx.inv_cmd(side, &day, &day, tranche);
            let rec = run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg())
                .post_invoice(cmd, 2000 + i as i64))
            .expect("tranche");
            let bid = rec.batch_ids.last().expect("batch");
            vat_slices.push(-fx.repo.batches[bid].legs[1].delta_vat.minor);
        }
        assert_eq!(vat_slices, vec![60_109, 60_109, 60_110]);
        assert_eq!(fx.repo.open_items[&adv_id].open_amount.minor, 0);
        assert_eq!(fx.repo.open_items[&adv_id].open_vat.minor, 0);
    }

    let s1 = TelescopicVatAllocator::allocate_vat_slice(
        m(4_000_000, "USD"),
        m(12_000_000, "USD"),
        m(2_000_000, "USD"),
        RoundingMode::HalfUp,
    )
    .expect("s1");
    let s2 = TelescopicVatAllocator::allocate_vat_slice(
        m(4_000_000, "USD"),
        m(8_000_000, "USD"),
        m(2_000_000 - s1.minor, "USD"),
        RoundingMode::HalfUp,
    )
    .expect("s2");
    let s3 = TelescopicVatAllocator::allocate_vat_slice(
        m(4_000_000, "USD"),
        m(4_000_000, "USD"),
        m(2_000_000 - s1.minor - s2.minor, "USD"),
        RoundingMode::HalfUp,
    )
    .expect("s3");
    assert_eq!(s1.minor + s2.minor + s3.minor, 2_000_000);
}

#[test]
fn retro_reclass_open_four_leg_and_closed_period_open_remainder_only() {
    let vat = PinnedAdvanceVatCoordinator;
    let mut fx = Fixture::new("RC");

    let pay1 = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-15",
        "2026-03-15",
        12_200_000,
        Some(fx.vat_basis(SettlementSide::Ar, 22, 122, false)),
    );
    let inv1 = fx.inv_cmd(SettlementSide::Ar, "2026-03-10", "2026-03-10", 12_200_000);
    run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_payment(pay1, 1000))
        .expect("pay");
    let rc =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(inv1, 2000))
            .expect("late inv");
    assert_eq!(rc.reclass_policy, Some(ReclassPolicy::RewindFull));
    assert_eq!(rc.vat_sheet_kind, Some(VatSheetKind::Main));
    let (cash_dr, cash_cr, _) = fx.repo.account_turnover_and_saldo(
        BookScope::Rsbu,
        &fx.accs.statutory_cash_code,
        ccy("USD"),
    );
    let (_, _, adv_saldo) = fx.repo.account_turnover_and_saldo(
        BookScope::Rsbu,
        &fx.accs.statutory_ar_advance_code,
        ccy("USD"),
    );
    let (_, _, ar_saldo) =
        fx.repo
            .account_turnover_and_saldo(BookScope::Rsbu, &fx.accs.statutory_ar_code, ccy("USD"));
    let (_, _, vat_saldo) = fx.repo.account_turnover_and_saldo(
        BookScope::Rsbu,
        &fx.accs.statutory_ar_advance_vat_code,
        ccy("USD"),
    );
    assert_eq!(
        (cash_dr, cash_cr),
        (12_200_000, 0),
        "4-leg red storno preserves exact bank turnover (0 inflation)"
    );
    assert_eq!((adv_saldo, ar_saldo, vat_saldo), (0, 0, 0));

    fx.repo.locked_periods.insert(
        (BookScope::Rsbu, "2026-03".to_owned()),
        PeriodLockState::HardClosed,
    );
    fx.repo.locked_tax_periods.insert(
        ("VAT".to_owned(), "2026-Q1".to_owned()),
        TaxPeriodLockState::FiledLocked,
    );
    let pay2 = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-20",
        "2026-04-01",
        5_000_000,
        Some(fx.vat_basis(SettlementSide::Ar, 22, 122, false)),
    );
    let inv2 = fx.inv_cmd(SettlementSide::Ar, "2026-03-18", "2026-04-01", 5_000_000);
    run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_payment(pay2, 3000))
        .expect("closed pay");
    let closed_rc =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(inv2, 4000))
            .expect("closed late inv");
    assert_eq!(
        closed_rc.reclass_policy,
        Some(ReclassPolicy::OpenRemainderOnly)
    );
    assert_eq!(
        closed_rc.vat_sheet_kind,
        Some(VatSheetKind::AdditionalSheet)
    );
}
