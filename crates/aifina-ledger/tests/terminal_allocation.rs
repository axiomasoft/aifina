//! A kit has two parents, then splits into a return and three final uses.
#![forbid(unsafe_code)]
use aifina_core::{CurrencyCode, Money, PrefixedUlid, QtyMicro};
use aifina_ledger::{
    application::periods::cost_adjustment::terminal_key,
    domain::periods::delta_costing_allocator::{DeltaCostingAllocator, LotTransfer},
};

#[test]
fn shared_kit_return_and_signed_residual() -> Result<(), Box<dyn std::error::Error>> {
    let fact = PrefixedUlid::from_parts("lot", 1, 0, 1)?;
    let [a, b, c, d] = ["STOCK", "SOLD_AT_PERIOD", "WRITE_OFF", "SHORT_COVER"]
        .into_iter()
        .enumerate()
        .map(|(i, k)| terminal_key(i as i64 + 1, k, &fact))
        .collect::<Result<Vec<_>, _>>()?
        .try_into()
        .map_err(|_| "terminal count")?;
    let edge = |from, to, n| LotTransfer {
        from,
        to,
        quantity: QtyMicro(n),
    };
    let mut edges = [
        edge("root", "left", 4),
        edge("root", "right", 6),
        edge("left", "kit", 4),
        edge("right", "kit", 6),
        edge("kit", "assembly", 10),
        edge("assembly", "return", 2),
        edge("return", &a, 2),
        edge("assembly", &b, 3),
        edge("assembly", &c, 2),
        edge("assembly", &d, 3),
    ];
    let sinks = [
        (a.as_str(), QtyMicro(2)),
        (&b, QtyMicro(3)),
        (&c, QtyMicro(2)),
        (&d, QtyMicro(3)),
    ];
    for i in 0..1000 {
        edges.rotate_left(1);
        let sign = if i % 2 == 0 { 1 } else { -1 };
        let delta = Money::new(sign * (10 * i + 1), CurrencyCode::EUR)?;
        let shares = DeltaCostingAllocator::allocate("root", QtyMicro(10), delta, &edges, &sinks)?;
        for ((key, _), n) in sinks.iter().zip([2 * i, 3 * i + 1, 2 * i, 3 * i]) {
            assert_eq!(
                shares[*key],
                Money::new(sign * n, CurrencyCode::EUR)?,
                "trace {i}: {key}"
            );
        }
    }
    edges[0].quantity = QtyMicro(i64::MAX);
    let error = DeltaCostingAllocator::allocate(
        "root",
        QtyMicro(10),
        Money::new(1, CurrencyCode::EUR)?,
        &edges,
        &sinks,
    )
    .err()
    .ok_or("overflow accepted")?;
    assert_eq!(error.code, "aifina.ledger.invalid_period_route");
    Ok(())
}
