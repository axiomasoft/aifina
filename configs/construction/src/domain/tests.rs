use super::AcceptanceKind::{Bilateral, PartialWithProtocol};
use super::acceptance::{
    AcceptanceInput, ERR_NETTING_GEN_FEE_PROHIBITED, PriorUnbilled, compute_retainage,
    plan_acceptance,
};
use super::progress::{
    CostKind, EstimateRevision, ProgressBalances, allocate_machinery_pool, eligible_incurred_cost,
    plan_progress, select_estimate_revision,
};
use super::retainage::{
    ERR_UKD_REQUIRED, RetentionOutcome, RetentionSide, RetentionState, RetentionStatus,
    apply_retention_outcome,
};
use super::tolling::{
    ERR_TOLLING_BALANCE_OPEN, ERR_TOLLING_QTY_EXCEEDED, TollingQuantityPosition,
    issue_customer_materials_to_site, plan_tolling_buyout, plan_tolling_overrun_compensation,
    receive_customer_materials, transfer_own_materials_to_contractor,
    write_off_transferred_materials,
};
use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, DocumentId, Money, OrgId, PrefixedUlid, QtyMicro,
    RationalRate, RoundingMode, StockId,
};
use aifina_sdk::aifina_sdk_accounting::domain::coa::LegSide;
use aifina_stock::{Balance, Custody, LockedItem, Method, Pool, Position, Posting, Receipt};

type Res = Result<(), Box<dyn std::error::Error>>;
fn u(minor: i64) -> Money {
    Money {
        minor,
        currency: CurrencyCode::USD,
    }
}
fn id(p: &str, n: u64) -> Result<PrefixedUlid, Box<dyn std::error::Error>> {
    Ok(PrefixedUlid::from_parts(p, 0, 0, n)?)
}
fn q(n: i64) -> QtyMicro {
    QtyMicro(n * QtyMicro::SCALE)
}
fn rev(p: &str, r: i64, b: i64) -> EstimateRevision {
    EstimateRevision {
        effective_period: p.into(),
        contract_price_net: u(r),
        expected_total_cost: u(b),
    }
}
fn apply(lk: &mut LockedItem, plan: &aifina_stock::PostingPlan) {
    for x in &plan.updated {
        if let Some(s) = lk.lots.iter_mut().find(|l| l.id == x.id) {
            *s = x.clone();
        }
    }
    for c in &plan.created {
        lk.last_lot_seq = lk.last_lot_seq.max(c.seq);
        lk.lots.push(c.clone());
    }
}

#[test]
fn progress_loss_provision_and_esm7_allocation() -> Res {
    let vat = (RationalRate::new(10, 100)?, RoundingMode::HalfUp);
    let revs = vec![
        rev("2026-01", 10_000_000, 8_000_000),
        rev("2026-03", 10_000_000, 12_000_000),
    ];
    assert_eq!(
        rev("2026-01", 10_000_000, 0)
            .validate()
            .err()
            .map(|e| e.status),
        Some(422)
    );
    let lines = [
        (CostKind::DirectContractCost, u(4_800_000)),
        (CostKind::UnlaidSiteInventory, u(1_500_000)),
        (CostKind::SubcontractorAdvance, u(900_000)),
        (CostKind::CustomerSuppliedOffBalance, u(2_000_000)),
    ];
    let inc = eligible_incurred_cost(&lines, CurrencyCode::USD)?;
    assert_eq!(inc.minor, 4_800_000);
    let z = ProgressBalances::zero(CurrencyCode::USD);
    let r1 = select_estimate_revision(&revs, "2026-02")?;
    let q1 = plan_progress("c1", r1, inc, u(0), z, vat)?;
    assert_eq!(
        (q1.completion_bps, q1.cumulative_revenue_net.minor),
        (6000, 6_000_000)
    );
    assert_eq!(
        (
            q1.targets.deferred_vat.minor,
            q1.targets.unbilled_asset.minor
        ),
        (600_000, 6_600_000)
    );
    assert_eq!(q1.targets.loss_provision.minor, 0);

    let lr = select_estimate_revision(&revs, "2026-03")?;
    let mid = plan_progress("cl", lr, u(6_000_000), u(0), z, vat)?;
    assert_eq!(
        (
            mid.cumulative_revenue_net.minor,
            mid.targets.loss_provision.minor
        ),
        (5_000_000, 1_000_000)
    );
    let full = plan_progress("cl", lr, u(12_000_000), u(10_000_000), mid.targets, vat)?;
    assert_eq!(
        (full.completion_bps, full.targets.loss_provision.minor),
        (10_000, 0)
    );
    let ldelta = full.deltas[3]
        .as_ref()
        .map(|d| (d.delta.minor, d.is_red_storno));
    assert_eq!(ldelta, Some((-1_000_000, true)));

    let op = ProgressBalances {
        unbilled_asset: u(1_100_000),
        deferred_vat: u(100_000),
        ..z
    };
    let over = plan_progress("cr", lr, u(6_000_000), u(6_500_000), op, vat)?;
    assert_eq!(
        (
            over.targets.unbilled_asset.minor,
            over.targets.overbilled_liability.minor
        ),
        (0, 1_500_000)
    );
    assert_eq!(over.deltas[0].as_ref().map(|d| d.is_red_storno), Some(true));

    let al = allocate_machinery_pool(u(100_001), &[("a", 1_500), ("b", 1_500), ("c", 3_000)])?;
    assert_eq!(al.values().map(|m| m.minor).sum::<i64>(), 100_001);
    assert_eq!(
        (al["c"].minor, al["a"].minor, al["b"].minor),
        (50_001, 25_000, 25_000)
    );
    Ok(())
}

#[test]
fn acceptance_retainage_and_tolling_stock_lineage() -> Res {
    let vat = (RationalRate::new(10, 100)?, RoundingMode::HalfUp);
    let ret = compute_retainage(
        u(8_800_000),
        RationalRate::new(5, 100)?,
        RoundingMode::HalfUp,
    )?;
    let pr = PriorUnbilled {
        asset: u(6_600_000),
        net: u(6_000_000),
        deferred_vat: u(600_000),
    };
    let pt = plan_acceptance(&AcceptanceInput {
        kind: PartialWithProtocol,
        claimed_and_accepted: (u(10_000_000), u(8_000_000)),
        vat,
        retainage_and_gen_fee: (ret, u(0)),
        prior: pr,
        tax_wip: (u(5_000_001), u(10_000_000)),
    })?;
    assert_eq!(
        (pt.disputed_net.minor, pt.vat_full.minor),
        (2_000_000, 800_000)
    );
    assert_eq!(pt.retainage_and_payable.1.minor, 8_360_000);
    assert_eq!(
        (pt.tax_wip_split.0.minor, pt.tax_wip_split.1.minor),
        (4_000_001, 1_000_000)
    );

    let ne = plan_acceptance(&AcceptanceInput {
        kind: Bilateral,
        claimed_and_accepted: (u(1_000_000), u(1_000_000)),
        vat,
        retainage_and_gen_fee: (u(0), u(50_000)),
        prior: PriorUnbilled::zero(CurrencyCode::USD),
        tax_wip: (u(0), u(1_000_000)),
    })
    .err()
    .ok_or("422")?;
    assert_eq!(
        (ne.status, ne.code.as_str()),
        (422, ERR_NETTING_GEN_FEE_PROHIBITED)
    );
    assert!(ne.hint.as_deref().is_some_and(|h| !h.is_empty()));

    let st = RetentionState {
        side: RetentionSide::ContractorAsset,
        retained_total: u(440_000),
        open_amount: u(440_000),
        release_date: BusinessDate::parse("2028-06-25")?,
    };
    let uk = |d| RetentionOutcome::PriceReductionUkd { ukd_doc_id: d, vat };
    let miss = apply_retention_outcome(&st, &uk(None), u(110_000))
        .err()
        .map(|e| e.code);
    assert_eq!(miss, Some(ERR_UKD_REQUIRED.into()));
    let ukd =
        apply_retention_outcome(&st, &uk(Some(DocumentId::from_parts(0, 0, 77))), u(110_000))?;
    assert_eq!(
        (ukd.resulting_status, ukd.mutates_vat),
        (RetentionStatus::PriceReductionUkd, true)
    );
    assert_eq!(ukd.reduction_and_vat.1.minor, 10_000);
    let dmg = apply_retention_outcome(&st, &RetentionOutcome::DamageClaim, u(110_000))?;
    assert_eq!(
        (dmg.resulting_status, dmg.mutates_vat),
        (RetentionStatus::DamageClaim7602, false)
    );
    assert_eq!(dmg.reduction_and_vat.1.minor, 0);

    let org = OrgId::from_parts(0, 0, 1);
    let (item, var, day) = (
        id("itm", 1)?,
        id("var", 1)?,
        BusinessDate::parse("2026-05-04")?,
    );
    let mk = |w, a, custody| -> Result<Pool, Box<dyn std::error::Error>> {
        let position = Position {
            org: org.clone(),
            item: item.clone(),
            variant: var.clone(),
            warehouse: id("whs", w)?,
            custody,
        };
        Ok(Pool {
            position,
            account: AccountId::from_parts(0, 0, a),
            currency: CurrencyCode::USD,
        })
    };
    let pst = |m, d| -> Result<Posting, Box<dyn std::error::Error>> {
        Ok(Posting {
            id: id("mov", m)?,
            basis: id("doc", d)?,
        })
    };
    let rcp = |l, m, d, qty, c| -> Result<Receipt, Box<dyn std::error::Error>> {
        let balance = Balance {
            qty: q(qty),
            cost: u(c),
            reserve: u(0),
        };
        Ok(Receipt {
            lot: StockId::from_parts(0, 0, l),
            posting: pst(m, d)?,
            date: day,
            trace: None,
            opening_lot: None,
            balance,
        })
    };
    let ob_st = mk(1, 10, Custody::CustomerMaterialsOffBalance)?;
    let ob_si = mk(2, 11, Custody::CustomerMaterialsOffBalance)?;
    let own = mk(3, 12, Custody::Own)?;
    let ag = mk(4, 13, Custody::InTransitAgent)?;
    let (a_st, a_si, a_br) = (id("acv", 10)?, id("acv", 11)?, id("acv", 99)?);
    let mut lk = LockedItem {
        org,
        item,
        last_lot_seq: 0,
        lots: vec![],
    };

    let rec = receive_customer_materials(
        &lk,
        &ob_st,
        Method::Fifo,
        rcp(1, 1, 1, 10, 1_000_000)?,
        (a_st.clone(), a_br.clone()),
    )?;
    assert_eq!(
        (
            rec.off_balance_legs[0].side,
            &rec.off_balance_legs[1].account_version_id
        ),
        (LegSide::Debit, &a_br)
    );
    apply(&mut lk, &rec.stock);
    let mv1 = (Method::Fifo, q(10), &pst(2, 2)?, id("mov", 3)?);
    let site = issue_customer_materials_to_site(
        &lk,
        (&ob_st, &ob_si),
        mv1,
        || StockId::from_parts(0, 0, 2),
        (a_si.clone(), a_st),
    )?;
    assert_eq!(site.stock.lineage.len(), 1);
    apply(&mut lk, &site.stock);
    let docs = (&pst(4, 3)?, rcp(3, 5, 3, 4, 400_000)?);
    let buy = plan_tolling_buyout(
        &lk,
        (&ob_si, &own),
        Method::Fifo,
        docs,
        (a_si.clone(), a_br.clone()),
        vat,
    )?;
    assert_eq!(
        (buy.vat_and_gross.0.minor, buy.vat_and_gross.1.minor),
        (40_000, 440_000)
    );
    assert_eq!(
        buy.own_receipt.created[0].pool.position.custody,
        Custody::Own
    );
    apply(&mut lk, &buy.off_balance_disposal.stock);
    apply(&mut lk, &buy.own_receipt);
    let (_, comp, mv_vat) = plan_tolling_overrun_compensation(
        &lk,
        &ob_si,
        (Method::Fifo, q(2), &pst(6, 4)?),
        (a_si, a_br),
        u(250_000),
    )?;
    assert_eq!((mv_vat, comp.minor), (false, 250_000));
    let mv2 = (Method::Fifo, q(4), &pst(7, 5)?, id("mov", 8)?);
    let tr = transfer_own_materials_to_contractor(&lk, (&own, &ag), mv2, || {
        StockId::from_parts(0, 0, 4)
    })?;
    assert_eq!(
        (&tr.lineage[0].parent.0, &tr.lineage[0].child.0),
        (&StockId::from_parts(0, 0, 3), &StockId::from_parts(0, 0, 4))
    );
    apply(&mut lk, &tr);
    let wo = write_off_transferred_materials(&lk, &ag, (Method::Fifo, q(4), &pst(9, 6)?))?;
    assert_eq!(wo.consumptions[0].released.cost.minor, 400_000);

    let pos = TollingQuantityPosition {
        transferred_qty: q(10),
        consumed_qty: q(4),
        returned_qty: q(0),
        bought_out_qty: q(4),
    };
    assert_eq!(
        pos.ensure_contract_closable()
            .err()
            .map(|e| (e.status, e.code)),
        Some((409, ERR_TOLLING_BALANCE_OPEN.into()))
    );
    let ex = TollingQuantityPosition {
        consumed_qty: q(11),
        ..pos
    }
    .validate()
    .err()
    .map(|e| e.code);
    assert_eq!(ex, Some(ERR_TOLLING_QTY_EXCEEDED.into()));
    TollingQuantityPosition {
        returned_qty: q(2),
        ..pos
    }
    .ensure_contract_closable()?;
    Ok(())
}
