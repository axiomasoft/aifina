//! Fast unit smokes covering §6a.1 and §6a.2.

use std::collections::BTreeMap;

use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, DocumentId, Money, OrgId, PrefixedUlid, QtyMicro,
    QtyScaled11, RationalRate, RoundingMode, StockId, TaxId, canonicalize_jcs_string,
    domain::temporal::ValidInterval,
};
use aifina_org::tenancy_hierarchy::OrgKind;
use aifina_sdk::aifina_sdk_accounting::domain::{coa::BookScope, journal::ReconBridgeCode};
use aifina_sdk::aifina_sdk_accounting::{
    assets::model::{
        AssetClass, AssetId, AssetKey, AssetRevision, BookEstimate, DepreciationMethod, TaxSchedule,
    },
    lease::{Installment, LeaseBalances, LeaseKey, LeasePeriod},
};
use aifina_sdk::aifina_sdk_documents::model::{
    AdvanceInvoiceLink, Amounts, DocPrimaryHeader, DocPrimaryLine, PrimaryDocument, PrimaryKind,
};
use aifina_stock::{Balance, Consumption, Custody, Lineage, Lot, Method, Origin, Pool, Position};

use super::{
    ERR_RSBU_WRITE_FORBIDDEN, ERR_UNRESOLVED_ICMR_DIFF, EliminationTarget, HoldingAccountMap,
    IcmrMatchStatus, REQUIRED_ACCOUNT_ROLES, TaxCreditMode, TransferDirection, VgoClass,
    elimination_engine::{EliminationItem, HoldingEliminationEngine, compute_nci_urp_share},
    mirror_and_icmr::{
        IcmrPairInput, IcmrReconciliationMatcher, IcmrTransit, IntercompanyMirrorService,
        MirrorDraftStatus, SkuCrosswalkEntry, TaxFilingUnitNode, resolve_filing_unit_tree,
    },
    urp_shadow::{FixedAssetIcTransfer, IcChainHop, ShadowLotState},
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn usd(m: i64) -> Res<Money> {
    Ok(Money::new(m, CurrencyCode::USD)?)
}
fn org(n: u64) -> OrgId {
    OrgId::from_parts(1, 0, n)
}
fn tax(n: u64) -> TaxId {
    TaxId::from_parts(3, 0, n)
}
fn id(p: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(p, 1, 0, n)?)
}
fn dt(y: i16, m: i8, d: i8) -> Res<BusinessDate> {
    Ok(BusinessDate::new(y, m, d)?)
}

fn lot(o: OrgId, seq: u64, custody: Custody, units: i64, cost: i64) -> Res<Lot> {
    let lid = StockId::from_parts(100, 0, seq);
    let bal = Balance {
        qty: QtyMicro(units * 1_000_000),
        cost: usd(cost)?,
        reserve: usd(0)?,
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
        account: AccountId::from_parts(1, 0, 10),
        currency: CurrencyCode::USD,
    };
    let origin = Origin {
        root: lid.clone(),
        date: dt(2026, 3, 1)?,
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
fn mirror_icmr_filing_tree_and_rsbu_immutability() -> Res {
    let (virt, oa, ob, oc) = (org(1), org(2), org(3), org(4));
    let ic = ReconBridgeCode::IntercompanyElimination;
    assert_eq!(
        EliminationTarget::new(
            virt.clone(),
            OrgKind::VirtualElimination,
            BookScope::MgmtElim,
            ic
        )?
        .book_scope(),
        BookScope::MgmtElim
    );
    for (o, k, b) in [
        (oa.clone(), OrgKind::LegalEntity, BookScope::MgmtElim),
        (virt, OrgKind::VirtualElimination, BookScope::Rsbu),
    ] {
        let e = EliminationTarget::new(o, k, b, ic).err().ok_or("403")?;
        assert_eq!((e.status, e.code.as_str()), (403, ERR_RSBU_WRITE_FORBIDDEN));
    }

    let (lid, s_sku, b_sku) = (id("doc", 1)?, id("stk", 10)?, id("stk", 20)?);
    let adv = AdvanceInvoiceLink {
        id: id("doc", 5)?,
        advance_invoice_id: DocumentId::from_parts(2, 0, 6),
        invoice_number: "ADV-1".into(),
        invoice_date: dt(2026, 2, 10)?,
    };
    let tot = Amounts {
        net: usd(1_000_000)?,
        vat: usd(200_000)?,
        gross: usd(1_200_000)?,
    };
    let hdr = DocPrimaryHeader {
        id: DocumentId::from_parts(2, 0, 100),
        kind: PrimaryKind::Transfer,
        economic_date: dt(2026, 3, 15)?,
        doc_signed_on: dt(2026, 3, 15)?,
        edo_received_on: None,
        accepted_on: None,
        buyer_accept_code: None,
        minor_exponent: 2,
        totals: tot,
    };
    let line = DocPrimaryLine {
        id: lid.clone(),
        qty_scaled_11: QtyScaled11(100_000_000_000),
        price_scaled_11: QtyScaled11(1_000_000_000_000_000),
        accepted_qty_scaled_11: None,
        vat_rate: RationalRate::new(20, 100)?,
        rounding: RoundingMode::HalfUp,
        totals: tot,
        traces: vec![],
    };
    let doc = PrimaryDocument {
        header: hdr,
        lines: vec![line],
        advance_invoices: vec![adv.clone()],
    };
    let xw = [SkuCrosswalkEntry(
        oa.clone(),
        s_sku.clone(),
        ob.clone(),
        b_sku.clone(),
    )];
    let draft = IntercompanyMirrorService::build_mirror_draft(
        &oa,
        &ob,
        " ic-01 ",
        &doc,
        &BTreeMap::from([(lid, s_sku)]),
        &xw,
    )?;
    assert_eq!(draft.status, MirrorDraftStatus::MirrorPendingAccept);
    assert_eq!(draft.normalized_contract_ref, "IC-01");
    assert_eq!(draft.buyer_sku_ids, vec![b_sku]);
    assert_eq!(draft.advance_invoices, vec![adv]);

    let tn = |n, o, p: Option<u64>, j: &str, c| TaxFilingUnitNode {
        id: tax(n),
        org_id: o,
        parent_filing_unit_id: p.map(tax),
        jurisdiction_code: j.into(),
        reporting_currency: c,
        reporting_exponent: 2,
    };
    let tree = resolve_filing_unit_tree(
        &[
            tn(3, oc, Some(2), "KZ", CurrencyCode::KZT),
            tn(1, oa.clone(), None, "AE", CurrencyCode::AED),
            tn(2, ob.clone(), Some(1), "EU", CurrencyCode::EUR),
        ],
        &tax(1),
    )?;
    assert_eq!((tree.len(), tree[0].1, tree[2].1), (3, 0, 2));

    let (close, next) = (dt(2026, 3, 31)?, Some(dt(2026, 4, 1)?));
    let pair = |buyer, mode, transit, fx| IcmrPairInput {
        seller_org_id: oa.clone(),
        buyer_org_id: ob.clone(),
        closing_date: close,
        seller: tot,
        buyer,
        buyer_tax_mode: mode,
        transit,
        fx_cutoff_diff: fx,
    };
    let exact = IcmrReconciliationMatcher::match_pair(&pair(
        (usd(1_000_000)?, usd(200_000)?, usd(0)?),
        TaxCreditMode::FullCredit,
        None,
        None,
    ))?;
    let asym = IcmrReconciliationMatcher::match_pair(&pair(
        (usd(1_000_000)?, usd(0)?, usd(200_000)?),
        TaxCreditMode::NonRecoverableCapitalized,
        None,
        None,
    ))?;
    let part = IcmrReconciliationMatcher::match_pair(&pair(
        (usd(1_000_000)?, usd(120_000)?, usd(80_000)?),
        TaxCreditMode::PartialProportional(RationalRate::new(60, 100)?, RoundingMode::HalfUp),
        None,
        None,
    ))?;
    let cit = IcmrReconciliationMatcher::match_pair(&pair(
        (usd(700_000)?, usd(0)?, usd(0)?),
        TaxCreditMode::FullCredit,
        Some(IcmrTransit::Cash(usd(500_000)?)),
        None,
    ))?;
    let git = IcmrReconciliationMatcher::match_pair(&pair(
        (usd(0)?, usd(0)?, usd(0)?),
        TaxCreditMode::FullCredit,
        Some(IcmrTransit::Goods(
            usd(600_000)?,
            id("acc", 10)?,
            id("acc", 11)?,
        )),
        Some(usd(15_000)?),
    ))?;
    let unres = IcmrReconciliationMatcher::match_pair(&pair(
        (usd(950_000)?, usd(200_000)?, usd(0)?),
        TaxCreditMode::FullCredit,
        None,
        None,
    ))?;
    assert_eq!(exact.status, IcmrMatchStatus::MatchedExact);
    assert_eq!(
        asym.status,
        IcmrMatchStatus::MatchedAsymmetricNonRecoverableTax
    );
    assert_eq!(part.status, IcmrMatchStatus::MatchedPartialTaxCredit);
    assert_eq!(
        (cit.status, cit.auto_reverse_on),
        (IcmrMatchStatus::TimingCashTransit, next)
    );
    assert_eq!(
        (git.status, git.fx_cutoff_diff, git.auto_reverse_on),
        (IcmrMatchStatus::TimingGoodsTransit, usd(15_000)?, next)
    );
    assert!(git.off_balance_transit_legs.is_some());
    let e409 = IcmrReconciliationMatcher::enforce_hard_close(&[asym, unres])
        .err()
        .ok_or("409")?;
    assert_eq!(
        (e409.status, e409.code.as_str()),
        (409, ERR_UNRESOLVED_ICMR_DIFF)
    );
    Ok(())
}

#[test]
fn shadow_urp_zero_kopeck_nrv_5classes_and_upstream_nci() -> Res {
    let (o1, o2, o3, virt) = (org(11), org(12), org(13), org(99));
    let (l1, l2, l3) = (
        lot(o1.clone(), 1, Custody::Own, 7, 6_000)?,
        lot(o2.clone(), 2, Custody::Own, 7, 10_000)?,
        lot(o3.clone(), 3, Custody::InTransitAgent, 7, 12_200)?,
    );
    let hop = |from, to, d, dir, bps, m| {
        Some(IcChainHop {
            from_org_id: from,
            to_org_id: to,
            doc_id: DocumentId::from_parts(10, 0, d),
            direction: dir,
            seller_ownership_bps: bps,
            internal_margin_minor: m,
        })
    };
    let lin = |a: &StockId, s1, b: &StockId, s2| Lineage {
        parent: (a.clone(), s1),
        child: (b.clone(), s2),
        qty: QtyMicro(7_000_000),
    };
    let (_, s2) = ShadowLotState::from_external_lot(&l1)?.transfer_intercompany(
        &lin(&l1.id, 1, &l2.id, 2),
        &l2,
        hop(
            o1.clone(),
            o2.clone(),
            11,
            TransferDirection::Downstream,
            10_000,
            4_000,
        ),
        4_000,
        0,
    )?;
    let (_, mut s3) = s2.transfer_intercompany(
        &lin(&l2.id, 2, &l3.id, 3),
        &l3,
        hop(
            o2.clone(),
            o3,
            12,
            TransferDirection::Upstream,
            7_500,
            1_000,
        ),
        1_000,
        1_200,
    )?;
    assert_eq!(
        (s3.c_ext_rem_minor, s3.vat_cap_rem_minor, s3.urp_rem_minor),
        (6_000, 1_200, 5_000)
    );
    assert_eq!(
        (s3.reconcile_nrv(9_000)?, s3.reconcile_nrv(5_000)?),
        ((3_200, 6_000), (6_200, 5_000))
    );

    let mut sum = (0_i64, 0_i64, 0_i64);
    for take in [3_i64, 2, 2] {
        let r = s3.consume_external(&Consumption {
            lot: l3.id.clone(),
            released: Balance {
                qty: QtyMicro(take * 1_000_000),
                cost: usd(0)?,
                reserve: usd(0)?,
            },
        })?;
        sum = (sum.0 + r.0, sum.1 + r.1, sum.2 + r.2);
        s3.validate_invariant()?;
    }
    assert_eq!(sum, (6_000, 1_200, 5_000));
    assert_eq!(
        (
            s3.remaining_qty.raw(),
            s3.remaining_cost_minor,
            s3.c_ext_rem_minor,
            s3.vat_cap_rem_minor,
            s3.urp_rem_minor
        ),
        (0, 0, 0, 0, 0)
    );

    let rev = AssetRevision {
        key: AssetKey {
            org_id: o2.clone(),
            asset_id: AssetId::from_parts(10, 0, 50),
        },
        class: AssetClass::Fixed,
        valid: ValidInterval {
            valid_from: dt(2026, 1, 1)?,
            valid_to: None,
        },
        opening: usd(12_000)?,
        estimate: BookEstimate {
            salvage: usd(0)?,
            months: 12,
            method: DepreciationMethod::Linear,
        },
        tax: TaxSchedule {
            start: dt(2026, 1, 1)?,
            basis: usd(12_000)?,
            months: 12,
        },
    };
    let mut fa = FixedAssetIcTransfer::new(&o1, rev, 2_400)?;
    let ex_depr = fa.post_monthly_excess_depreciation(1, RoundingMode::HalfUp)?;
    assert_eq!(
        (ex_depr, fa.amortized_gain_minor + fa.remaining_gain_minor),
        (200, 2_400)
    );

    let down = canonicalize_jcs_string(&vec![IcChainHop {
        from_org_id: o1,
        to_org_id: o2.clone(),
        doc_id: DocumentId::from_parts(10, 0, 77),
        direction: TransferDirection::Downstream,
        seller_ownership_bps: 7_500,
        internal_margin_minor: 4_000,
    }])?;
    assert_eq!(
        compute_nci_urp_share(&down, usd(4_000)?, RoundingMode::HalfEven)?,
        usd(0)?
    );
    assert_eq!(
        compute_nci_urp_share(&s3.origin_ic_chain_jcs, usd(4_000)?, RoundingMode::HalfEven)?,
        usd(1_000)?
    );

    let target = EliminationTarget::new(
        virt,
        OrgKind::VirtualElimination,
        BookScope::MgmtElim,
        ReconBridgeCode::IntercompanyElimination,
    )?;
    let bc = LeaseBalances {
        rou: usd(9_000)?,
        liability: usd(9_200)?,
    };
    let lp = LeasePeriod {
        from: dt(2026, 3, 1)?,
        payment: Installment {
            until: dt(2026, 4, 1)?,
            net: usd(1_000)?,
            vat: usd(0)?,
        },
        opening: LeaseBalances {
            rou: usd(10_000)?,
            liability: usd(10_000)?,
        },
        interest: usd(200)?,
        principal: usd(800)?,
        depreciation: usd(1_000)?,
        closing: bc,
    };
    let items = [
        EliminationItem::Turnover(
            usd(10_000)?,
            usd(5_000)?,
            usd(1_000)?,
            usd(600)?,
            usd(600)?,
            Custody::InTransitAgent,
            Some(usd(500)?),
        ),
        EliminationItem::InventoryUrp(usd(2_000)?, Custody::InTransitAgent, usd(3_200)?),
        EliminationItem::FixedAssetUrp(usd(2_400)?, usd(ex_depr)?),
        EliminationItem::Loan(usd(50_000)?, usd(1_500)?),
        EliminationItem::Lease(
            LeaseKey {
                asset: AssetKey {
                    org_id: o2,
                    asset_id: AssetId::from_parts(10, 0, 60),
                },
                contract_id: id("doc", 61)?,
            },
            bc,
            lp,
        ),
        EliminationItem::Translation(
            100_000,
            RationalRate::new(25, 100)?,
            RationalRate::new(27, 100)?,
            RoundingMode::HalfEven,
        ),
        EliminationItem::Dividend(usd(3_000)?),
        EliminationItem::Nci(s3.origin_ic_chain_jcs, usd(4_000)?, RoundingMode::HalfEven),
    ];
    let raw = REQUIRED_ACCOUNT_ROLES
        .split_whitespace()
        .map(|k| (k.to_owned(), k.to_ascii_uppercase()))
        .collect();
    let accs = HoldingAccountMap::from_str_map(&raw)?;
    let prev = Some(id("jrn", 0)?);
    let s1 = HoldingEliminationEngine::build_snapshot(
        &target,
        &accs,
        id("jrn", 1)?,
        prev.clone(),
        dt(2026, 3, 31)?,
        CurrencyCode::USD,
        &items,
    )?;
    let s2_snap = HoldingEliminationEngine::build_snapshot(
        &target,
        &accs,
        id("jrn", 1)?,
        prev.clone(),
        dt(2026, 3, 31)?,
        CurrencyCode::USD,
        &items,
    )?;
    let (cta_e, nci_e) = (usd(2_000)?, usd(1_000)?);
    assert!(s1.is_balanced() && s1.payload_sha256_hex == s2_snap.payload_sha256_hex);
    assert_eq!(
        (s1.prior_snapshot_reversal_id, s1.auto_reverse_on),
        (prev, Some(dt(2026, 4, 1)?))
    );
    assert!(
        s1.lines
            .iter()
            .any(|l| l.vgo_class == VgoClass::LoansAndInterest && l.exclude_from_cash_flow)
    );
    assert!(
        s1.lines
            .iter()
            .any(|l| l.account_code == "CTA_RESERVE" && l.amount == cta_e)
    );
    assert!(
        s1.lines
            .iter()
            .any(|l| l.account_code == "NCI_PNL" && l.amount == nci_e)
    );
    Ok(())
}
