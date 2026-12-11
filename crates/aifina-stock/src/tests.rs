use super::*;
use aifina_core::WireMoney;

fn id(prefix: &str, n: u64) -> PrefixedUlid {
    PrefixedUlid::from_parts(prefix, 1, 0, n).expect("fixture prefix")
}

fn posting(n: u64) -> Posting {
    Posting {
        id: id("mov", n),
        basis: id("doc", n),
    }
}

fn warehouse() -> (LockedItem, Pool) {
    let position = Position {
        org: OrgId::from_parts(1, 0, 1),
        item: id("rec", 1),
        variant: id("rec", 2),
        warehouse: id("rec", 3),
        custody: Custody::Own,
    };
    (
        LockedItem {
            org: position.org.clone(),
            item: position.item.clone(),
            last_lot_seq: 0,
            lots: vec![],
        },
        Pool {
            position,
            account: AccountId::from_parts(1, 0, 1),
            currency: CurrencyCode::EUR,
        },
    )
}

fn balance(units: i64, minor: i64, reserve: i64) -> Balance {
    let amount =
        |value| Money::try_from(WireMoney::new(value, CurrencyCode::EUR)).expect("fixture amount");
    Balance {
        qty: QtyMicro(units * QtyMicro::SCALE),
        cost: amount(minor),
        reserve: amount(reserve),
    }
}

fn receive(
    item: &mut LockedItem,
    pool: &Pool,
    method: Method,
    n: u64,
    balance: Balance,
) -> Result<(), StockError> {
    let receipt = Receipt {
        lot: StockId::from_parts(1, 0, n),
        posting: posting(n),
        date: BusinessDate::new(2026, 1, 1)?,
        trace: Some("source-serial".into()),
        opening_lot: None,
        balance,
    };
    let plan = item.receive(pool, method, receipt)?;
    assert_eq!(plan.movements[0].qty, balance.qty);
    assert_eq!(plan.created[0].origin.root, plan.created[0].id);
    item.last_lot_seq = plan.created[0].seq;
    item.lots.extend(plan.created);
    Ok(())
}

#[test]
fn fifo_terminal_and_transfer() -> Result<(), StockError> {
    let (mut item, pool) = warehouse();
    receive(&mut item, &pool, Method::Fifo, 1, balance(3, 10000, 10))?;
    let mut dest = pool.clone();
    dest.position.warehouse = id("rec", 4);
    let qty = QtyMicro(QtyMicro::SCALE);
    let plan = item.transfer(
        (&pool, &dest),
        Method::Fifo,
        qty,
        &posting(2),
        id("mov", 3),
        || StockId::from_parts(1, 0, 2),
    )?;
    let parent = &item.lots[0];
    let child = &plan.created[0];
    assert_eq!(
        plan.movements.iter().map(|m| m.qty.0).collect::<Vec<_>>(),
        [-qty.0, qty.0]
    );
    assert_eq!(child.balance, balance(1, 3333, 3));
    assert_eq!(child.origin.initial, child.balance);
    assert_eq!(child.pool, dest);
    assert_eq!(child.origin.root, parent.id);
    assert_eq!(child.origin.date, parent.origin.date);
    assert_eq!(child.origin.trace, parent.origin.trace);
    assert!(child.seq > parent.seq);
    assert_eq!(
        plan.lineage,
        [Lineage {
            parent: (parent.id.clone(), parent.seq),
            child: (child.id.clone(), child.seq),
            qty
        }]
    );
    item.last_lot_seq = child.seq;
    item.lots = plan.updated;
    item.lots.extend(plan.created);
    for (n, cost, reserve) in [(4, 3334, 4), (5, 3333, 3)] {
        let issued = item.issue(&pool, Method::Fifo, qty, &posting(n))?;
        assert_eq!(issued.consumptions[0].released, balance(1, cost, reserve));
        item.lots[0] = issued.updated.into_iter().next().expect("changed parent");
    }
    assert_eq!(item.lots[0].balance, balance(0, 0, 0));
    let err = item
        .issue(&pool, Method::Avco, qty, &posting(6))
        .expect_err("child still has stock in another pool");
    assert_eq!(err.status(), 409);
    assert_eq!(
        err.to_string(),
        "aifina.inventory.valuation_locked_by_stock"
    );
    Ok(())
}

#[test]
fn avco_conserves_pool() -> Result<(), StockError> {
    let (mut item, pool) = warehouse();
    for (n, units, minor) in [(1, 1, 100), (2, 2, 500), (3, 1, 201)] {
        receive(&mut item, &pool, Method::Avco, n, balance(units, minor, 0))?;
    }
    item.lots.reverse();
    let issue = item.issue(&pool, Method::Avco, QtyMicro(QtyMicro::SCALE), &posting(4))?;
    assert_eq!(issue.consumptions.len(), 1);
    let first = issue.consumptions[0].released;
    assert_eq!(first, balance(1, 200, 0));
    assert_eq!(issue.consumptions[0].lot, StockId::from_parts(1, 0, 1));
    assert_eq!(
        issue
            .updated
            .iter()
            .map(|l| l.balance.cost.minor)
            .collect::<Vec<_>>(),
        [0, 401, 200]
    );
    assert_eq!(
        issue
            .adjustments
            .iter()
            .map(|a| a.delta.minor)
            .collect::<Vec<_>>(),
        [100, -99, -1]
    );
    item.lots = issue.updated;
    let last = item.issue(
        &pool,
        Method::Avco,
        QtyMicro(3 * QtyMicro::SCALE),
        &posting(5),
    )?;
    let expense: i64 = last
        .consumptions
        .iter()
        .map(|c| c.released.cost.minor)
        .sum();
    assert_eq!(expense, 601);
    assert_eq!(first.cost.minor + expense, 801);
    assert_eq!(last.updated.len(), 2);
    assert!(last.updated.iter().all(|l| l.balance == balance(0, 0, 0)));
    Ok(())
}

#[test]
fn partial_short_cover() -> Result<(), StockError> {
    let (mut item, pool) = warehouse();
    let method = Method::Fifo;
    receive(&mut item, &pool, method, 1, balance(2, 200, 17))?;
    let date = item.lots[0].origin.date;
    let take = balance(12, 0, 0).qty;
    assert_eq!(
        item.issue(&pool, method, take, &posting(2))
            .expect_err("ordinary shortage"),
        StockError::Insufficient
    );
    assert!(
        item.issue_with_shortage(&pool, method, take, &posting(2), date, |_| None)
            .is_err()
    );
    let (issue, short) =
        item.issue_with_shortage(&pool, method, take, &posting(2), date, |qty| {
            assert_eq!(qty, balance(10, 0, 0).qty);
            Some(balance(10, 1001, 0).cost)
        })?;
    assert_eq!(issue.movements.len(), 1);
    assert_eq!(issue.movements[0].qty.0, -take.0);
    assert_eq!(issue.updated[0].balance, balance(0, 0, 0));
    item.lots = issue.updated;
    let mut short = short.expect("uncovered sale");
    assert_eq!(
        (short.qty, short.provisional.minor),
        (balance(10, 0, 0).qty, 1001)
    );
    let other = Pool {
        account: AccountId::from_parts(1, 0, 2),
        ..pool.clone()
    };
    for (n, target, units, minor, released, delta) in [
        (3, &other, 1, 105, 0, 0),
        (4, &pool, 3, 330, 300, 30),
        (5, &pool, 7, 770, 701, 69),
    ] {
        let balance_in = balance(units, minor, 2);
        let lot = StockId::from_parts(1, 0, n);
        let receipt = Receipt {
            lot: lot.clone(),
            posting: posting(n),
            date,
            trace: None,
            opening_lot: None,
            balance: balance_in,
        };
        let (plan, covers) =
            item.receive_covering(target, method, receipt, std::slice::from_ref(&short))?;
        assert_eq!(plan.movements.len(), 1);
        assert_eq!(plan.movements[0].qty, balance_in.qty);
        if target == &other {
            assert!(covers.is_empty());
            assert_eq!(plan.created[0].balance, balance_in);
        } else {
            assert_eq!(covers.len(), 1);
            let cover = covers.into_iter().next().expect("cover");
            assert_eq!(cover.root, lot);
            assert_eq!(cover.actual, balance_in);
            assert_eq!((cover.released.minor, cover.delta.minor), (released, delta));
            assert_eq!(plan.updated[0].balance, balance(0, 0, 0));
            short = cover.remaining;
        }
        item.last_lot_seq = plan.created[0].seq;
        item.lots.extend(if target != &other {
            plan.updated
        } else {
            plan.created
        });
    }
    assert_eq!((short.qty.0, short.provisional.minor), (0, 0));
    Ok(())
}

#[test]
fn stocktake_sequence_bounds() -> Result<(), StockError> {
    let (_, pool) = warehouse();
    let mut other = pool.clone();
    other.position.warehouse = id("rec", 4);
    let moves = [
        (1, &pool, 20),
        (2, &pool, -3),
        (3, &other, -9),
        (4, &pool, 2),
        (5, &pool, -2),
    ]
    .map(|(seq, p, q)| (seq, posting(1).movement(p, QtyMicro(q))));
    let count = stocktake::reconcile(
        &pool.position,
        1,
        4,
        QtyMicro(18),
        QtyMicro(20),
        moves.iter().map(|(seq, m)| (*seq, m)),
    )?;
    assert_eq!((count.adjusted.0, count.variance.0), (19, -1));
    Ok(())
}

#[test]
fn decoupled_cost_pool_operates_with_none_and_custom_key() -> Result<(), StockError> {
    let (legacy_item, legacy_pool) = warehouse();
    let unassigned: CostPool =
        CostPool::unassigned(legacy_pool.position.clone(), legacy_pool.currency);
    assert!(unassigned.account.is_none());

    let keyed_pos = Position {
        warehouse: id("rec", 9),
        ..legacy_pool.position.clone()
    };
    let keyed: CostPool = CostPool::with_cost_pool(
        keyed_pos,
        Some(CostPoolKey::parse("pool_main_goods")?),
        legacy_pool.currency,
    );
    assert_eq!(
        keyed.account.as_ref().map(CostPoolKey::as_str),
        Some("pool_main_goods")
    );
    assert!(CostPoolKey::parse("   ").is_err());

    let converted = legacy_pool.into_cost_pool();
    assert!(converted.account.is_some());

    let mut item: LockedItem<Option<CostPoolKey>> = LockedItem {
        org: legacy_item.org,
        item: legacy_item.item,
        last_lot_seq: 0,
        lots: Vec::new(),
    };
    let date = BusinessDate::new(2026, 6, 1).expect("date");
    let rec = item.receive(
        &unassigned,
        Method::Fifo,
        Receipt {
            lot: StockId::from_parts(1, 0, 10),
            posting: posting(10),
            date,
            trace: None,
            opening_lot: None,
            balance: balance(5, 5_000, 0),
        },
    )?;
    item.last_lot_seq = rec.created[0].seq;
    item.lots.extend(rec.created);

    let xfer = item.transfer(
        (&unassigned, &keyed),
        Method::Fifo,
        balance(2, 0, 0).qty,
        &posting(11),
        id("mov", 12),
        || StockId::from_parts(1, 0, 11),
    )?;
    assert_eq!(xfer.created.len(), 1);
    assert_eq!(xfer.created[0].pool, keyed);
    assert_eq!(xfer.created[0].balance.cost.minor, 2_000);
    Ok(())
}
