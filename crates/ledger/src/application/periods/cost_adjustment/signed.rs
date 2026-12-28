use super::*;

/// Canonical allocation key for a terminal stock fact.
pub fn terminal_key(seq: i64, kind: &str, fact: &PrefixedUlid) -> Result<String, ProblemDetails> {
    if seq <= 0
        || !matches!(
            kind,
            "STOCK" | "SOLD_AT_PERIOD" | "WRITE_OFF" | "SHORT_COVER"
        )
    {
        return Err(invalid("invalid lot sequence or terminal type"));
    }
    Ok(format!("{seq:019}/{kind}/{fact}"))
}

/// Post against the caller's locked lot graph and current carrying costs keyed by STOCK
/// terminal. A zero true-up produces no journal group or amendment.
pub async fn post_cost_adjustment_graph<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: PostCostAdjustmentCommand,
    graph: LotLineageGraph,
    live_costs: &BTreeMap<String, Money>,
    now_ms: i64,
) -> Result<Option<CostAdjustmentReceipt>, ProblemDetails> {
    if cmd.delta_cost.minor == 0 {
        return Ok(None);
    }
    post_graph(repo, cmd, graph, Some(live_costs), now_ms)
        .await
        .map(Some)
}

pub(super) fn validate_terminals(
    allocations: &BTreeMap<String, Money>,
    live: &BTreeMap<String, Money>,
) -> Result<(), ProblemDetails> {
    let mut stocks = std::collections::BTreeSet::new();
    let mut sequences = std::collections::BTreeSet::new();
    for (key, &share) in allocations {
        let mut parts = key.split('/');
        let seq = parts.next().unwrap_or_default().parse().map_err(invalid)?;
        let kind = parts.next().unwrap_or_default();
        let fact = PrefixedUlid::parse(parts.next().unwrap_or_default()).map_err(invalid)?;
        if terminal_key(seq, kind, &fact)? != *key {
            return Err(invalid("noncanonical terminal key"));
        }
        if kind == "STOCK" {
            if !stocks.insert(fact) || !sequences.insert(seq) {
                return Err(invalid("duplicate live layer"));
            }
            let current = live
                .get(key)
                .ok_or_else(|| invalid("missing live layer cost"))?;
            if current.minor < 0 || current.checked_add(share).map_err(invalid)?.minor < 0 {
                return Err(invalid("negative live layer cost"));
            }
        }
    }
    if live.len() != stocks.len() {
        return Err(invalid("unexpected live layer"));
    }
    Ok(())
}

pub(super) fn magnitude(money: Money) -> Result<Money, ProblemDetails> {
    if money.minor < 0 {
        Money::zero(money.currency)
            .checked_sub(money)
            .map_err(invalid)
    } else {
        Ok(money)
    }
}

pub(super) fn pair(
    share: Money,
    nu_amount: Money,
    sink: u16,
    payable: u16,
) -> Result<JournalPair, ProblemDetails> {
    let (debit_line_no, credit_line_no) = if share.minor < 0 {
        (payable, sink)
    } else {
        (sink, payable)
    };
    Ok(JournalPair {
        debit_line_no,
        credit_line_no,
        base_amount: magnitude(share)?,
        nu_amount,
    })
}

#[test]
fn signed_terminal_shares() -> Result<(), ProblemDetails> {
    let date = BusinessDate::new(2026, 1, 1).map_err(invalid)?;
    let delta = Money::new(-11, CurrencyCode::EUR).map_err(invalid)?;
    let mut retained = Vec::new();
    let mut transfers = Vec::new();
    let edge = |from: &str, to: &str, qty| OwnedLotTransfer {
        from: from.into(),
        to: to.into(),
        quantity: QtyMicro(qty),
    };
    transfers.push(edge("root", "child", 5));
    let mut live = BTreeMap::new();
    for (seq, parent) in [(2, "root"), (10, "child")] {
        let fact = PrefixedUlid::from_parts("lot", 1, 0, u64::try_from(seq).map_err(invalid)?)
            .map_err(invalid)?;
        for (kind, qty) in [("STOCK", 2), ("SOLD_AT_PERIOD", 3)] {
            let key = terminal_key(seq, kind, &fact)?;
            transfers.push(edge(parent, &key, qty));
            if kind == "STOCK" {
                live.insert(key.clone(), magnitude(delta)?);
            }
            retained.push(LotRetainedSink {
                node_key: key,
                quantity: QtyMicro(qty),
                account_code: "inventory".into(),
                mgmt_account_code: "inventory".into(),
                target_economic_date: date,
            });
        }
    }
    let shares = allocate("root", QtyMicro(10), delta, &transfers, &retained)?;
    validate_terminals(&shares, &live)?;
    assert_eq!(shares.len(), 4);
    let mut total = 0;
    for (i, (sink, expected)) in retained.iter().zip([-2, -4, -2, -3]).enumerate() {
        let share = shares[&sink.node_key];
        assert_eq!(share.minor, expected);
        let line = u16::try_from(i + 1).map_err(invalid)?;
        let p = pair(share, Money::zero(delta.currency), line, 5)?;
        assert_eq!(
            (p.debit_line_no, p.credit_line_no, p.base_amount.minor),
            (5, line, -expected)
        );
        total += share.minor;
    }
    assert_eq!(total, delta.minor);
    live.insert(retained[0].node_key.clone(), Money::zero(delta.currency));
    assert!(validate_terminals(&shares, &live).is_err());
    Ok(())
}
