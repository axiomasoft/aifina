//! Account views at one committed horizon, ordered by economic date and source identity.
use super::{
    ReportLine, Snapshot, Unit,
    trial_balance_osv::{OsvRow, scoped_osv},
};
use crate::planner::{
    expand_bifurcate_rollup::SettlementGrain,
    semantic_query_v2::{AccountingLayer, KeysetCursor, Metric, PeriodAccess, SemanticQueryPlan},
};
use aifina_core::{AccountId, BusinessDate};
use aifina_ledger::domain::coa::AccountKind;
use aifina_ports::QueryRequest;
use std::collections::BTreeMap;

/// Account balances from the same complete period input as the general OSV.
pub fn account_osv(
    snapshot: &Snapshot,
    request: &QueryRequest,
    access: PeriodAccess,
    account: &AccountId,
    layer: AccountingLayer,
    grain: SettlementGrain,
    lines: &[ReportLine],
) -> Result<BTreeMap<Unit, OsvRow>, &'static str> {
    let plan = SemanticQueryPlan::compile(request, Metric::PeriodBalance, layer, access)?;
    let report = scoped_osv(snapshot, plan.period, layer, grain, lines, Some(account))?;
    Ok(report
        .accounts
        .into_iter()
        .chain(report.off_balance)
        .map(|((_, unit), row)| (unit, row))
        .collect())
}

/// One bounded page of detail in journal keyset order.
#[derive(Debug)]
pub struct CardPage<'a> {
    /// Lines contributing to the selected account.
    pub lines: Vec<&'a ReportLine>,
    /// Last emitted key if the same snapshot contains further rows.
    pub next_cursor: Option<String>,
}

/// Canonical account-card ordering key shared by both stores and grid consumers.
pub fn key(line: &ReportLine, watermark: u64) -> KeysetCursor {
    KeysetCursor {
        sort_key: format!("{watermark}/{}/{:020}", line.occurred_on, line.entry_seq),
        ulid: line.line_id.clone(),
    }
}

/// Parse the same canonical tuple for an in-memory page or a bound SQL seek.
pub(crate) fn position(
    after: &KeysetCursor,
    pin: u64,
) -> Result<(BusinessDate, u64), &'static str> {
    const INVALID: &str = "ERR_QUERY_CURSOR";
    let mut parts = after.sort_key.split('/');
    let day = parts
        .nth(1)
        .and_then(|s| BusinessDate::parse(s).ok())
        .ok_or(INVALID)?;
    let seq = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or(INVALID)?;
    if after.sort_key != format!("{pin}/{day}/{seq:020}") {
        return Err(INVALID);
    }
    Ok((day, seq))
}

/// Compile the server's period grant before selecting rows. Continuations must
/// carry the original horizon; newer commits are invisible on every page.
pub fn account_card<'a>(
    snapshot: &Snapshot,
    request: &QueryRequest,
    access: PeriodAccess,
    account: &AccountId,
    lines: &'a [ReportLine],
) -> Result<CardPage<'a>, &'static str> {
    let plan = SemanticQueryPlan::compile(request, Metric::Simple, AccountingLayer::Bu, access)?;
    if let Some(after) = &plan.after {
        position(after, snapshot.pinned_watermark)?;
    }
    let mut matched = Vec::new();
    for line in lines {
        if snapshot.contains(&line.org, line.book, line.committed_seq)?
            && line.kind != AccountKind::OffBalanceBridge
            && &line.account == account
            && plan.classify_date(line.occurred_on).is_some()
        {
            let cursor = key(line, snapshot.pinned_watermark);
            if plan.admits(&cursor) {
                matched.push((cursor, line));
            }
        }
    }
    matched.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let more = matched.len() > plan.limit as usize;
    matched.truncate(plan.limit as usize);
    Ok(CardPage {
        next_cursor: matched.last().filter(|_| more).map(|(k, _)| k.token()),
        lines: matched.into_iter().map(|(_, line)| line).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reports::tests::line;
    use aifina_core::{CurrencyCode, Money, PrefixedUlid};
    use aifina_ledger::domain::coa::LegSide;

    #[test]
    fn report_smoke_card_orders_peers_and_pins_pages() -> Result<(), Box<dyn std::error::Error>> {
        let amount = Money::new(1, CurrencyCode::EUR)?;
        let first = line(1, 1, LegSide::Credit, amount)?;
        let peer = ReportLine {
            line_id: PrefixedUlid::from_parts("jln", 1, 0, 2)?,
            ..first.clone()
        };
        let id = first.account.clone();
        let scope = Snapshot {
            org: first.org.clone(),
            book: first.book,
            pinned_watermark: 1,
        };
        let lines = [peer, line(2, 1, LegSide::Debit, amount)?, first];
        let mut req = QueryRequest {
            view_key: "account.card".into(),
            filters: serde_json::json!({}),
            limit: 1,
            cursor: None,
        };
        let run = |req: &QueryRequest, scope: &Snapshot, access| {
            account_card(scope, req, access, &id, &lines)
        };
        assert!(run(&req, &scope, PeriodAccess::Scoped).is_err());
        assert_eq!(
            run(&req, &scope, PeriodAccess::UnscopedCrossPeriod)?
                .lines
                .len(),
            1
        );
        req.filters = serde_json::json!({"period":{"start":"2026-01-01","end":"2026-01-31"}});
        let page = run(&req, &scope, PeriodAccess::Scoped)?;
        assert_eq!(page.lines[0].line_id, lines[2].line_id);
        let osv = account_osv(
            &scope,
            &req,
            PeriodAccess::Scoped,
            &id,
            AccountingLayer::Bu,
            SettlementGrain::Party,
            &lines,
        )?;
        let closing = osv[&Unit::Currency(amount.currency)].closing;
        assert_eq!(
            (closing.dr, closing.warning),
            (-2, Some("SYS_ACTIVE_RED_SALDO"))
        );
        req.cursor = page.next_cursor;
        let next = run(&req, &scope, PeriodAccess::Scoped)?;
        assert_eq!(next.lines[0].line_id, lines[0].line_id);
        assert!(next.next_cursor.is_none());
        assert!(
            run(
                &req,
                &Snapshot {
                    pinned_watermark: 2,
                    ..scope
                },
                PeriodAccess::Scoped
            )
            .is_err()
        );
        Ok(())
    }
}
