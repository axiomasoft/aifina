//! Guards, rounding, Hamilton tie-break, advisory locks, scope boundaries, write-off unalloc,
//! authoritative account roles, and contract-accurate tripartite netting tests.

use aifina_core::{DocumentId, MoneyAllocation, PartyId, PrefixedUlid, RoundingMode};
use aifina_ledger::adapters::settlement as settlement_dispatch;
use aifina_ledger::application::settlement_allocation_engine::SettlementAllocationEngine;
use aifina_ledger::application::settlement_commands::{
    ConfigureSettlementAccountsCommand, NettingLegInput, TripartiteNettingCommand,
    UnallocateBatchCommand, WriteOffOpenItemCommand,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope, ReportingRole};
use aifina_ledger::domain::settlement::{
    ContractAdvisoryLock, ContractLockKey, OpenItemStatus, PinnedAdvanceVatCoordinator,
    SettlementSide, TelescopicVatAllocator,
};

use super::mem_repo::block_ready as run;
use super::{Fixture, ccy, cfg, d, m};

#[test]
fn guards_rounding_tiebreak_advisory_locks_and_write_off_unallocation() {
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
    let adv_id = exempt.advance_open_item_id.expect("adv");

    let bad_wo = run(
        SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).write_off_item(
            WriteOffOpenItemCommand {
                open_item_id: adv_id.clone(),
                occurred_on: d("2026-03-10"),
                reason: "   ".to_owned(),
                direction_id: fx.dir.clone(),
                article_id: fx.art.clone(),
                functional_currency: ccy("USD"),
            },
            3000,
        ),
    );
    assert!(bad_wo.is_err());

    // Valid 1-leg WRITE_OFF followed by 1-leg UNALLOCATION must succeed and reopen item!
    let wo = run(
        SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).write_off_item(
            WriteOffOpenItemCommand {
                open_item_id: adv_id.clone(),
                occurred_on: d("2026-03-10"),
                reason: "expired_advance".to_owned(),
                direction_id: fx.dir.clone(),
                article_id: fx.art.clone(),
                functional_currency: ccy("USD"),
            },
            3100,
        ),
    )
    .expect("write_off");
    assert_eq!(
        fx.repo.open_items[&adv_id].status,
        OpenItemStatus::WrittenOff
    );
    assert_eq!(fx.repo.open_items[&adv_id].open_amount.minor, 0);

    let unalloc = run(
        SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).unallocate_batch(
            UnallocateBatchCommand {
                batch_id: wo.batch_ids[0].clone(),
                occurred_on: d("2026-03-11"),
                reason: "reverse_write_off".to_owned(),
            },
            3200,
        ),
    )
    .expect("unallocate 1-leg write_off");
    assert_eq!(fx.repo.batches[&unalloc.batch_ids[0]].legs.len(), 1);
    assert_eq!(fx.repo.open_items[&adv_id].status, OpenItemStatus::Open);
    assert_eq!(fx.repo.open_items[&adv_id].open_amount.minor, 100_000);
    assert_eq!(fx.saldo(&fx.accs.statutory_revenue_code), 0);
}

#[test]
fn multi_recipient_payment_clearing_uses_hamilton_lowest_id_tiebreak() {
    let vat = PinnedAdvanceVatCoordinator;
    let mut fx = Fixture::new("HAM");

    // Three equal claims on later dates; first inserted has lowest ULID even if dated latest!
    let c1 = fx.inv_cmd(SettlementSide::Ar, "2026-03-12", "2026-03-12", 100);
    let r1 = run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(c1, 1000))
        .expect("i1");
    let c2 = fx.inv_cmd(SettlementSide::Ar, "2026-03-10", "2026-03-10", 100);
    let r2 = run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(c2, 1010))
        .expect("i2");
    let c3 = fx.inv_cmd(SettlementSide::Ar, "2026-03-11", "2026-03-11", 100);
    let r3 = run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(c3, 1020))
        .expect("i3");
    let mut ids = [
        r1.open_item_id.expect("id1"),
        r2.open_item_id.expect("id2"),
        r3.open_item_id.expect("id3"),
    ];
    ids.sort_by(|a, b| a.as_str().as_bytes().cmp(b.as_str().as_bytes()));
    let lowest_id = ids[0].clone();

    // Payment of 300 with rate 1/300 -> exact 1 VAT minor shared across 3 equal 100-minor claims!
    let pay = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-01",
        "2026-03-01",
        300,
        Some(fx.vat_basis(SettlementSide::Ar, 1, 300, false)),
    );
    let p_rec =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_payment(pay, 2000))
            .expect("pay");
    assert_eq!(p_rec.batch_ids.len(), 3);
    let mut vat_by_inv = std::collections::BTreeMap::new();
    for bid in &p_rec.batch_ids {
        let b = &fx.repo.batches[bid];
        vat_by_inv.insert(b.legs[0].open_item_id.clone(), -b.legs[1].delta_vat.minor);
    }
    assert_eq!(
        vat_by_inv[&lowest_id], 1,
        "lowest byte-ordered ID must win the 1 VAT minor"
    );
    for id in ids.iter().filter(|id| **id != lowest_id) {
        assert_eq!(vat_by_inv[id], 0);
    }
}

#[test]
fn scope_boundaries_targeting_and_contract_accurate_tripartite_netting() {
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
    assert!(
        run(
            SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).unallocate_batch(
                UnallocateBatchCommand {
                    batch_id: bid,
                    occurred_on: d("2026-03-03"),
                    reason: "dup".to_owned(),
                },
                1050,
            )
        )
        .is_err()
    );

    let party_b = PartyId::generate();
    let contract_b = PrefixedUlid::generate("cnt").expect("cnt");
    fx.repo.register_scope(&party_b, &contract_b);
    let mut ap_bill = fx.inv_cmd(SettlementSide::Ap, "2026-03-04", "2026-03-04", 100_000);
    ap_bill.party_id = party_b.clone();
    ap_bill.contract_id = contract_b.clone();
    let ap_rec =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(ap_bill, 1070))
            .expect("ap bill");
    let ap_id = ap_rec.open_item_id.expect("ap");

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
            },
            1090,
        ),
    )
    .expect("tripartite netting");

    assert_eq!(fx.repo.open_items[&inv1_id].open_amount.minor, 0);
    assert_eq!(fx.repo.open_items[&ap_id].open_amount.minor, 0);
    assert_eq!(
        fx.repo.account_turnover_for_contract(
            BookScope::Rsbu,
            &fx.accs.statutory_ar_code,
            ccy("USD"),
            &fx.party,
            &fx.contract,
        ),
        (200_000, 200_000, 0)
    );
    assert_eq!(
        fx.repo
            .account_turnover_for_contract(
                BookScope::Rsbu,
                &fx.accs.statutory_ap_code,
                ccy("USD"),
                &fx.party,
                &fx.contract,
            )
            .2,
        0
    );
    assert_eq!(
        fx.repo
            .account_turnover_for_contract(
                BookScope::Rsbu,
                &fx.accs.statutory_ap_code,
                ccy("USD"),
                &party_b,
                &contract_b,
            )
            .2,
        0
    );
}

#[test]
fn authoritative_account_roles_fail_closed_and_reject_caller_overrides() {
    let vat = PinnedAdvanceVatCoordinator;
    let mut fx = Fixture::new("ROLE");

    // 1. Fail closed if settlement account roles are not configured.
    fx.repo.configured_accounts = None;
    let inv = fx.inv_cmd(SettlementSide::Ar, "2026-03-01", "2026-03-01", 10_000);
    let err =
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_invoice(inv, 1000))
            .expect_err("unconfigured accounts must fail closed");
    assert_eq!(err.code, "aifina.ledger.settlement_accounts_not_configured");

    // 2. Reject invalid role binding (substituting wrong reporting_role for STATUTORY_AR).
    fx.repo.register_account_spec(
        BookScope::Rsbu,
        "ROLE.BOGUS",
        AccountKind::Active,
        ReportingRole::None,
        true,
    );
    let mut bad_accs = fx.accs.clone();
    bad_accs.statutory_ar_code = "ROLE.BOGUS".to_owned();
    assert!(
        run(
            SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).configure_accounts(
                ConfigureSettlementAccountsCommand {
                    effective_on: d("2026-03-01"),
                    accounts: bad_accs,
                },
                1100,
            )
        )
        .is_err()
    );

    // 3. Valid configure_accounts succeeds, and production dispatch rejects caller-injected `accounts`.
    let receipt = run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg())
        .configure_accounts(
            ConfigureSettlementAccountsCommand {
                effective_on: d("2026-03-01"),
                accounts: fx.accs.clone(),
            },
            1200,
        ))
    .expect("valid configure");
    assert_eq!(receipt.configured_roles, 19);

    let injected_json = format!(
        r#"{{"documentId":"{}","side":"AR","partyId":"{}","contractId":"{}","economicDate":"2026-03-01","occurredOn":"2026-03-01","functionalCurrency":"USD","amount":{{"minor":"1000","currency":"USD"}},"buBase":{{"minor":"1000","currency":"USD"}},"nuBase":{{"minor":"1000","currency":"USD"}},"fxSettlementMode":"NONE","rounding":"HALF_UP","directionId":"{}","articleId":"{}","accounts":{{}}}}"#,
        DocumentId::generate(),
        fx.party,
        fx.contract,
        fx.dir,
        fx.art
    );
    assert!(
        run(settlement_dispatch::dispatch(
            &mut fx.repo,
            "settlement.invoice.post",
            &injected_json,
            1300,
            cfg(),
        ))
        .is_err(),
        "caller-supplied accounts map must be rejected by serde deny_unknown_fields"
    );

    // 4. Reject caller-supplied mismatched vat_subaccount_code.
    let mut bad_basis = fx.vat_basis(SettlementSide::Ar, 22, 122, false);
    bad_basis.vat_subaccount_code = Some("ROLE.BOGUS".to_owned());
    let bad_pay = fx.pay_cmd(
        SettlementSide::Ar,
        "2026-03-01",
        "2026-03-01",
        10_000,
        Some(bad_basis),
    );
    assert!(
        run(SettlementAllocationEngine::new(&mut fx.repo, &vat, cfg()).post_payment(bad_pay, 1400))
            .is_err()
    );
}
