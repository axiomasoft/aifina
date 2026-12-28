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
    UnallocateBatchCommand,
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
            is_final_payment: false,
        }
    }

    fn vat_basis(
        &self,
        _side: SettlementSide,
        num: i64,
        den: i64,
        exempt: bool,
    ) -> AdvanceVatBasis {
        AdvanceVatBasis {
            rate_code: Some(if exempt { "EXEMPT" } else { "STD" }.to_owned()),
            rate: RationalRate::new(num, den).expect("rate"),
            rounding: RoundingMode::HalfUp,
            vat_subaccount_code: None,
            advance_vat_invoice_id: (!exempt).then(|| PrefixedUlid::generate("doc").expect("doc")),
            tax_exempt: exempt,
        }
    }

    fn saldo(&self, code: &str) -> i64 {
        self.repo
            .account_turnover_and_saldo(BookScope::Rsbu, code, ccy("USD"))
            .2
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
        assert_eq!(results[0], results[1]);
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
fn retro_reclass_order_independent_vat_and_unalloc_reverses_gl() {
    let vat = PinnedAdvanceVatCoordinator;

    // Exact HalfUp 22/122 counterexample: invoice 1_012 + payment 3_000 -> open_vat == 358 in BOTH orders.
    let mut fx_a = Fixture::new("ORD1");
    let inv_a = fx_a.inv_cmd(SettlementSide::Ar, "2026-03-01", "2026-03-01", 1_012);
    let pay_a = fx_a.pay_cmd(
        SettlementSide::Ar,
        "2026-03-05",
        "2026-03-05",
        3_000,
        Some(fx_a.vat_basis(SettlementSide::Ar, 22, 122, false)),
    );
    run(SettlementAllocationEngine::new(&mut fx_a.repo, &vat, cfg()).post_invoice(inv_a, 1000))
        .expect("inv A");
    let p_a =
        run(SettlementAllocationEngine::new(&mut fx_a.repo, &vat, cfg()).post_payment(pay_a, 2000))
            .expect("pay A");
    let adv_a = &fx_a.repo.open_items[p_a.advance_open_item_id.as_ref().expect("adv A")];
    assert_eq!(
        (adv_a.open_amount.minor, adv_a.open_vat.minor),
        (1_988, 358)
    );

    let mut fx_b = Fixture::new("ORD2");
    let pay_b = fx_b.pay_cmd(
        SettlementSide::Ar,
        "2026-03-05",
        "2026-03-05",
        3_000,
        Some(fx_b.vat_basis(SettlementSide::Ar, 22, 122, false)),
    );
    let inv_b = fx_b.inv_cmd(SettlementSide::Ar, "2026-03-01", "2026-03-01", 1_012);
    let p_b =
        run(SettlementAllocationEngine::new(&mut fx_b.repo, &vat, cfg()).post_payment(pay_b, 1000))
            .expect("pay B");
    let rc_b =
        run(SettlementAllocationEngine::new(&mut fx_b.repo, &vat, cfg()).post_invoice(inv_b, 2000))
            .expect("inv B");
    let adv_b_id = p_b.advance_open_item_id.expect("adv B");
    let adv_b = &fx_b.repo.open_items[&adv_b_id];
    assert_eq!(
        (adv_b.open_amount.minor, adv_b.open_vat.minor),
        (1_988, 358)
    );
    assert_eq!(fx_b.saldo(&fx_b.accs.statutory_ar_advance_vat_code), 358);

    // Unallocating retro_reclass must reverse BOTH 4-leg GL and VAT storno, and allow re-reclass!
    let rc_bid = rc_b.batch_ids[0].clone();
    let unalloc = run(SettlementAllocationEngine::new(&mut fx_b.repo, &vat, cfg())
        .unallocate_batch(
            UnallocateBatchCommand {
                batch_id: rc_bid.clone(),
                occurred_on: d("2026-03-06"),
                reason: "reverse_retro_reclass".to_owned(),
            },
            3000,
        ))
    .expect("unalloc retro_reclass");
    let unalloc_batch = &fx_b.repo.batches[&unalloc.batch_ids[0]].batch;
    assert_ne!(
        unalloc_batch.clearing_entry_id,
        fx_b.repo.batches[&rc_bid].batch.clearing_entry_id
    );
    assert!(unalloc_batch.vat_deduction_entry_id.is_some());
    assert_eq!(fx_b.repo.open_items[&adv_b_id].open_amount.minor, 3_000);
    assert_eq!(fx_b.repo.open_items[&adv_b_id].open_vat.minor, 541);
    assert_eq!(
        fx_b.repo.account_turnover_and_saldo(
            BookScope::Rsbu,
            &fx_b.accs.statutory_cash_code,
            ccy("USD")
        ),
        (3_000, 0, 3_000),
        "retro_reclass unallocation keeps 0 bank inflation"
    );
    assert_eq!(fx_b.saldo(&fx_b.accs.statutory_ar_code), 1_012);
    assert_eq!(fx_b.saldo(&fx_b.accs.statutory_ar_advance_code), -3_000);
    assert_eq!(fx_b.saldo(&fx_b.accs.statutory_ar_advance_vat_code), 541);

    // Subsequent earlier invoice triggers replay & re-reclass without hitting I3_STORNO_OVERFLOW.
    let inv_b2 = fx_b.inv_cmd(SettlementSide::Ar, "2026-03-02", "2026-03-02", 1_988);
    run(SettlementAllocationEngine::new(&mut fx_b.repo, &vat, cfg()).post_invoice(inv_b2, 4000))
        .expect("re-reclass after unalloc");
    assert_eq!(fx_b.repo.open_items[&adv_b_id].open_amount.minor, 0);
    assert_eq!(fx_b.repo.open_items[&adv_b_id].open_vat.minor, 0);
    assert_eq!(fx_b.saldo(&fx_b.accs.statutory_ar_advance_vat_code), 0);
}

#[test]
fn retro_reclass_closed_period_uses_open_remainder_only() {
    let vat = PinnedAdvanceVatCoordinator;
    let mut fx = Fixture::new("RC");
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
