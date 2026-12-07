//! Guards, rounding, advisory locks, scope boundaries, unallocation, and tripartite netting tests.

use aifina_core::{DocumentId, MoneyAllocation, PartyId, PrefixedUlid, RoundingMode};
use aifina_ledger::application::settlement_allocation_engine::SettlementAllocationEngine;
use aifina_ledger::application::settlement_commands::{
    NettingLegInput, TripartiteNettingCommand, UnallocateBatchCommand, WriteOffOpenItemCommand,
};
use aifina_ledger::domain::settlement::{
    ContractAdvisoryLock, ContractLockKey, PinnedAdvanceVatCoordinator, SettlementSide,
    TelescopicVatAllocator,
};

use super::mem_repo::block_ready as run;
use super::{Fixture, ccy, cfg, d, m};

#[test]
fn guards_rounding_tiebreak_advisory_locks_and_write_off_reason() {
    let half_up = TelescopicVatAllocator::allocate_vat_slice(
        m(1, "USD"),
        m(2, "USD"),
        m(5, "USD"),
        RoundingMode::HalfUp,
    )
    .expect("hu");
    let half_even = TelescopicVatAllocator::allocate_vat_slice(
        m(1, "USD"),
        m(2, "USD"),
        m(5, "USD"),
        RoundingMode::HalfEven,
    )
    .expect("he");
    assert_eq!((half_up.minor, half_even.minor), (3, 2));

    let alloc =
        MoneyAllocation::allocate_keyed(m(1, "USD"), &[("b_key", 1), ("a_key", 1)]).expect("alloc");
    assert_eq!((alloc["a_key"].minor, alloc["b_key"].minor), (1, 0));

    let org = aifina_core::OrgId::generate();
    let p = PartyId::generate();
    let c1 = PrefixedUlid::parse("cnt_01J00000000000000000000001").expect("c1");
    let c2 = PrefixedUlid::parse("cnt_01J00000000000000000000002").expect("c2");
    let k1 = ContractLockKey {
        org_id: org.clone(),
        party_id: p.clone(),
        contract_id: c2,
    };
    let k2 = ContractLockKey {
        org_id: org,
        party_id: p,
        contract_id: c1,
    };
    let ordered = ContractAdvisoryLock::ordered_keys(&[k1.clone(), k2.clone(), k1]);
    assert_eq!(ordered.len(), 2);
    assert!(ordered[0].as_bytes() < ordered[1].as_bytes());

    let vat = PinnedAdvanceVatCoordinator;
    let mut fx = Fixture::new("G");
    let bad_pay = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-01",
        "2026-03-01",
        100_000,
        None,
    );
    assert!(
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_payment(bad_pay, 1000))
            .is_err()
    );

    let ok_pay = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-01",
        "2026-03-01",
        100_000,
        Some(fx.vat_basis(SettlementSide::Ar, 0, 1, true)),
    );
    let exempt =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_payment(ok_pay, 2000))
            .expect("tax_exempt");

    let bad_wo = run(
        SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).write_off_item(
            WriteOffOpenItemCommand {
                open_item_id: exempt.advance_open_item_id.expect("adv"),
                occurred_on: d("2026-03-10"),
                reason: "   ".to_owned(),
                direction_id: fx.dir.clone(),
                article_id: fx.art.clone(),
                functional_currency: ccy("USD"),
                accounts: fx.accs.clone(),
            },
            3000,
        ),
    );
    assert!(bad_wo.is_err());
}

#[test]
fn scope_boundaries_targeting_unallocation_and_tripartite_netting() {
    let vat = PinnedAdvanceVatCoordinator;
    let mut fx = Fixture::new("BND");

    let c1 = fx.inv_cmd(SettlementSide::Ar, "2026-03-01", "2026-03-01", 100_000);
    let inv1 =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(c1, 1000))
            .expect("inv1");
    let c2 = fx.inv_cmd(SettlementSide::Ar, "2026-03-01", "2026-03-01", 100_000);
    let inv2 =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(c2, 1010))
            .expect("inv2");
    let inv1_id = inv1.open_item_id.expect("id1");
    let inv2_id = inv2.open_item_id.expect("id2");

    let mut eur_pay = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-02",
        "2026-03-02",
        100_000,
        Some(fx.vat_basis(SettlementSide::Ar, 0, 1, true)),
    );
    eur_pay.amount = m(100_000, "EUR");
    eur_pay.target_invoice_id = Some(inv1_id.clone());
    assert!(
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_payment(eur_pay, 1020))
            .is_err()
    );

    let mut target_pay = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-02",
        "2026-03-02",
        100_000,
        None,
    );
    target_pay.target_invoice_id = Some(inv2_id.clone());
    let p_rec =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg())
            .post_payment(target_pay, 1030))
        .expect("targeted pay");
    assert_eq!(fx.repo.open_items[&inv1_id].open_amount.minor, 100_000);
    assert_eq!(fx.repo.open_items[&inv2_id].open_amount.minor, 0);

    let bid = p_rec.batch_ids[0].clone();
    run(
        SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).unallocate_batch(
            UnallocateBatchCommand {
                batch_id: bid.clone(),
                occurred_on: d("2026-03-03"),
                reason: "re-match".to_owned(),
            },
            1040,
        ),
    )
    .expect("unallocate");
    assert_eq!(fx.repo.open_items[&inv2_id].open_amount.minor, 100_000);
    assert!(
        run(
            SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).unallocate_batch(
                UnallocateBatchCommand {
                    batch_id: bid,
                    occurred_on: d("2026-03-03"),
                    reason: "dup".to_owned()
                },
                1050,
            )
        )
        .is_err()
    );

    let principal = PartyId::generate();
    fx.repo.owned_parties.insert(principal.clone());
    let mut ag_inv = fx.inv_cmd(SettlementSide::Ar, "2026-03-04", "2026-03-04", 50_000);
    ag_inv.agency_principal_party_id = Some(principal);
    let ag_rec =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(ag_inv, 1060))
            .expect("agency inv");
    let ag_id = ag_rec.open_item_id.expect("ag");

    let party_b = PartyId::generate();
    let contract_b = PrefixedUlid::generate("cnt").expect("cnt");
    fx.repo.register_scope(&party_b, &contract_b);
    let mut ap_bill = fx.inv_cmd(SettlementSide::Ap, "2026-03-04", "2026-03-04", 100_000);
    ap_bill.party_id = party_b;
    ap_bill.contract_id = contract_b;
    let ap_rec =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(ap_bill, 1070))
            .expect("ap bill");
    let ap_id = ap_rec.open_item_id.expect("ap");

    assert!(
        run(
            SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).tripartite_netting(
                TripartiteNettingCommand {
                    document_id: DocumentId::generate(),
                    occurred_on: d("2026-03-05"),
                    direction_id: fx.dir.clone(),
                    article_id: fx.art.clone(),
                    functional_currency: ccy("USD"),
                    debit_legs: vec![NettingLegInput {
                        open_item_id: ag_id,
                        amount: m(50_000, "USD")
                    }],
                    credit_legs: vec![NettingLegInput {
                        open_item_id: ap_id.clone(),
                        amount: m(50_000, "USD")
                    }],
                    rounding: RoundingMode::HalfUp,
                    accounts: fx.accs.clone(),
                },
                1080,
            )
        )
        .is_err()
    );

    run(
        SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).tripartite_netting(
            TripartiteNettingCommand {
                document_id: DocumentId::generate(),
                occurred_on: d("2026-03-05"),
                direction_id: fx.dir.clone(),
                article_id: fx.art.clone(),
                functional_currency: ccy("USD"),
                debit_legs: vec![NettingLegInput {
                    open_item_id: inv1_id.clone(),
                    amount: m(100_000, "USD"),
                }],
                credit_legs: vec![NettingLegInput {
                    open_item_id: ap_id.clone(),
                    amount: m(100_000, "USD"),
                }],
                rounding: RoundingMode::HalfUp,
                accounts: fx.accs.clone(),
            },
            1090,
        ),
    )
    .expect("tripartite netting");
    assert_eq!(fx.repo.open_items[&inv1_id].open_amount.minor, 0);
    assert_eq!(fx.repo.open_items[&ap_id].open_amount.minor, 0);
    assert_eq!(fx.repo.last_locked_keys.len(), 2);
    assert!(fx.repo.last_locked_keys[0].as_bytes() < fx.repo.last_locked_keys[1].as_bytes());
}
