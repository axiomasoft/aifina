//! Fast smoke §6a.4 covering HLD-VGO-014, art. 170 p. 4 partial VAT, and RU+AE consolidation.

use aifina_config_holding::domain::{
    EliminationTarget, IcmrMatchStatus, TaxCreditMode, TransferDirection,
    mirror_and_icmr::{
        IcmrPairInput, IcmrReconciliationMatcher, TaxFilingUnitNode, resolve_filing_unit_tree,
    },
    urp_shadow::{IcChainHop, ShadowLotState},
};
use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, DocumentId, Money, OrgId, PrefixedUlid, QtyMicro,
    RationalRate, StockId, TaxId,
};
use aifina_docs::model::Amounts;
use aifina_ledger::domain::{
    coa::{BookScope, LegSide},
    journal::ReconBridgeCode,
};
use aifina_org::tenancy_hierarchy::OrgKind;
use aifina_stock::{Balance, Consumption, Custody, Lineage, Lot, Method, Origin, Pool, Position};

use crate::{
    holding::{RuHoldingPolicy, posting::RuHoldingCoordinator},
    release_candidate::prepare_release,
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn rub(m: i64) -> Res<Money> {
    Ok(Money::new(m, CurrencyCode::RUB)?)
}
fn org(n: u64) -> OrgId {
    OrgId::from_parts(20, 0, n)
}
fn id(p: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(p, 20, 0, n)?)
}

fn lot(o: OrgId, seq: u64, custody: Custody, units: i64, cost: i64) -> Res<Lot> {
    let lid = StockId::from_parts(200, 0, seq);
    let bal = Balance {
        qty: QtyMicro(units * 1_000_000),
        cost: rub(cost)?,
        reserve: rub(0)?,
    };
    let pos = Position {
        org: o,
        item: id("stk", 1)?,
        variant: id("stk", 2)?,
        warehouse: id("stk", 3)?,
        custody,
    };
    let pool = Pool {
        position: pos,
        account: AccountId::from_parts(1, 0, 41),
        currency: CurrencyCode::RUB,
    };
    let origin = Origin {
        root: lid.clone(),
        date: BusinessDate::new(2026, 3, 1)?,
        trace: None,
        opening_lot: None,
        movement: id("stk", 9)?,
        initial: bal,
    };
    Ok(Lot {
        id: lid,
        seq: i64::try_from(seq)?,
        pool,
        method: Method::Fifo,
        origin,
        balance: bal,
    })
}

#[test]
fn hld_vgo_014_and_multi_jurisdiction_ru_ae() -> Res {
    let policy = RuHoldingPolicy::from_archive(&prepare_release("2026.10.0", vec![])?)?;
    assert_eq!(
        policy.accounts.code("non_recoverable_tax_expense")?,
        "91.02.VGO_VAT"
    );
    assert_eq!(
        policy.accounts.code("inventory_urp_in_transit")?,
        "45.VGO_URP"
    );
    assert_eq!(policy.accounts.code("cta_reserve")?, "83.CTA");
    assert_eq!(policy.osno_vat_rate, RationalRate::new(22, 100)?);
    assert_eq!(policy.usn_vat_5_rate, RationalRate::new(5, 100)?);

    let coord = RuHoldingCoordinator::new(&policy);
    let (virt, osno, usn, ae) = (org(1), org(2), org(3), org(4));
    let rsbu =
        b"RSBU:osno:rev=10000000:vat=2200000:cogs=6000000|RSBU:usn:inv4501=6100000:cogs=6100000";
    let rsbu_before = blake3::hash(rsbu);

    // (a) HLD-VGO-014: OSNO 22%, C_ext=60k, sale 122k (100k + 22k VAT) to USN 5%, 50% FBO 45.01 / 50% external
    let net = rub(10_000_000)?;
    let vat = coord.osno_output_vat(net)?;
    let seller = Amounts {
        net,
        vat,
        gross: rub(12_200_000)?,
    };
    assert_eq!(vat, rub(2_200_000)?);
    let (l1, l2) = (
        lot(osno.clone(), 1, Custody::Own, 100, 6_000_000)?,
        lot(usn.clone(), 2, Custody::InTransitAgent, 100, 12_200_000)?,
    );
    let hop = IcChainHop {
        from_org_id: osno.clone(),
        to_org_id: usn.clone(),
        doc_id: DocumentId::from_parts(20, 0, 50),
        direction: TransferDirection::Downstream,
        seller_ownership_bps: 10_000,
        internal_margin_minor: 4_000_000,
    };
    let lin = Lineage {
        parent: (l1.id.clone(), 1),
        child: (l2.id.clone(), 2),
        qty: QtyMicro(100_000_000),
    };
    let (_, mut s_usn) = ShadowLotState::from_external_lot(&l1)?.transfer_intercompany(
        &lin,
        &l2,
        Some(hop),
        4_000_000,
        2_200_000,
    )?;
    let (_, rel_vat, _) = s_usn.consume_external(&Consumption {
        lot: l2.id,
        released: Balance {
            qty: QtyMicro(50_000_000),
            cost: rub(6_100_000)?,
            reserve: rub(0)?,
        },
    })?;
    assert_eq!(
        (
            s_usn.c_ext_rem_minor,
            s_usn.vat_cap_rem_minor,
            s_usn.urp_rem_minor
        ),
        (3_000_000, 1_100_000, 2_000_000)
    );

    let target = EliminationTarget::new(
        virt,
        OrgKind::VirtualElimination,
        BookScope::MgmtElim,
        ReconBridgeCode::IntercompanyElimination,
    )?;
    let close = BusinessDate::new(2026, 3, 31)?;
    let res = coord.eliminate_inventory_vgo(
        &target,
        id("jrn", 1)?,
        close,
        (osno.clone(), usn.clone()),
        seller,
        (rub(0)?, vat, TaxCreditMode::NonRecoverableCapitalized),
        s_usn,
        rel_vat,
        None,
    )?;
    let sum = |code: &str, side: LegSide| -> i64 {
        res.snapshot
            .lines
            .iter()
            .filter(|l| l.account_code == code && l.side == side)
            .map(|l| l.amount.minor)
            .sum()
    };
    assert!(res.snapshot.is_balanced() && res.snapshot.book_scope == BookScope::MgmtElim);
    assert_eq!(
        res.icmr.status,
        IcmrMatchStatus::MatchedAsymmetricNonRecoverableTax
    );
    assert_eq!(sum("90.01.VGO", LegSide::Debit), 10_000_000);
    assert_eq!(sum("91.02.VGO_VAT", LegSide::Debit), 2_200_000);
    assert_eq!(sum("45.VGO_URP", LegSide::Credit), 3_100_000);
    assert_eq!(res.remaining_shadow.urp_rem_minor, 2_000_000);
    assert_eq!(
        res.remaining_shadow.remaining_cost_minor - sum("45.VGO_URP", LegSide::Credit),
        3_000_000
    );
    assert_eq!(rsbu_before, blake3::hash(rsbu));

    // (b) Art. 170 p. 4 partial VAT deduction (60% = 13,200.00 deducted; 40% = 8,800.00 non-recoverable)
    let partial = IcmrReconciliationMatcher::match_pair(&IcmrPairInput {
        seller_org_id: osno.clone(),
        buyer_org_id: usn.clone(),
        closing_date: close,
        seller,
        buyer: (net, rub(1_320_000)?, rub(880_000)?),
        buyer_tax_mode: coord.art170_partial_mode(None),
        transit: None,
        fx_cutoff_diff: None,
    })?;
    assert_eq!(
        (
            partial.status,
            partial.deducted_tax,
            partial.non_recoverable_tax
        ),
        (
            IcmrMatchStatus::MatchedPartialTaxCredit,
            rub(1_320_000)?,
            rub(880_000)?
        )
    );

    // (c) Multi-jurisdiction RU (RUB) + AE (AED) consolidation over tax_filing_unit tree with 83.CTA
    let tn = |n, o, p: Option<u64>, j: &str, c| TaxFilingUnitNode {
        id: TaxId::from_parts(20, 0, n),
        org_id: o,
        parent_filing_unit_id: p.map(|x| TaxId::from_parts(20, 0, x)),
        jurisdiction_code: j.into(),
        reporting_currency: c,
        reporting_exponent: 2,
    };
    let tree = resolve_filing_unit_tree(
        &[
            tn(10, osno.clone(), None, "RU", CurrencyCode::RUB),
            tn(11, usn, Some(10), "RU", CurrencyCode::RUB),
            tn(12, ae.clone(), Some(10), "AE", CurrencyCode::AED),
        ],
        &TaxId::from_parts(20, 0, 10),
    )?;
    assert_eq!(
        (tree.len(), tree[2].0.reporting_currency),
        (3, CurrencyCode::AED)
    );
    let s_ae =
        ShadowLotState::from_external_lot(&lot(ae.clone(), 3, Custody::Own, 10, 5_000_000)?)?;
    let ru_ae = coord.eliminate_inventory_vgo(
        &target,
        id("jrn", 2)?,
        close,
        (osno, ae),
        Amounts {
            net: rub(5_000_000)?,
            vat: rub(0)?,
            gross: rub(5_000_000)?,
        },
        (rub(0)?, rub(0)?, TaxCreditMode::FullCredit),
        s_ae,
        0,
        Some((
            1_000_000,
            RationalRate::new(2400, 100)?,
            RationalRate::new(2550, 100)?,
        )),
    )?;
    assert!(ru_ae.snapshot.is_balanced());
    assert!(
        ru_ae
            .snapshot
            .lines
            .iter()
            .any(|l| l.account_code == "83.CTA"
                && l.side == LegSide::Credit
                && l.amount.minor == 1_500_000)
    );
    Ok(())
}
