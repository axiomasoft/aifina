//! Map core statements into canonical report rows after authorization.
use super::*;
use aifina_analytics::{
    planner::{expand_bifurcate_rollup::SettlementGrain, pivot_2d_compiler::PivotPlan},
    reports::{
        Unit,
        account_analysis_and_chess::{ChessOptions, account_analysis, chess},
        account_osv_and_card::account_card,
        general_ledger_official::general_ledger_official,
        trial_balance_osv::{Accounts, trial_balance_osv},
    },
    turnover::COST,
};
use serde_json::json;
use std::collections::BTreeSet;

pub(super) fn page(
    ctx: &TenantCtx,
    p: &Report,
    s: &Snapshot,
    lines: &[ReportLine],
    origins: &BTreeMap<PrefixedUlid, Origin>,
    pairs: &[Correspondence],
) -> Result<QueryPage, ProblemDetails> {
    let period = p.f.period;
    let key = p.request.view_key.as_str();
    let account = || {
        p.f.account_id
            .as_ref()
            .ok_or_else(|| invalid("accountId required"))
    };
    let mut rows = Vec::new();
    let mut next_cursor = None;
    let detail = |line: &ReportLine| {
        let src = &origins[&line.line_id];
        json!({"lineId":line.line_id,"entryId":src.entry,"documentId":src.doc,"accountId":line.account,"occurredOn":line.occurred_on,"side":line.side,"amount":line.bu})
    };
    match key {
        "reports.reconciliation" => {
            let party =
                p.f.party_id
                    .as_ref()
                    .ok_or_else(|| invalid("partyId required"))?;
            let contract =
                p.f.contract_id
                    .as_ref()
                    .ok_or_else(|| invalid("contractId required"))?;
            if s.book != BookScope::Rsbu || p.f.roles.is_empty() {
                return Err(invalid("statutory settlement accounts required"));
            }
            rows.extend(
                lines
                    .iter()
                    .filter(|l| {
                        l.party.as_ref() == Some(party)
                            && l.contract.as_ref() == Some(contract)
                            && p.f.roles.contains_key(&l.account)
                    })
                    .map(detail),
            );
        }
        "reports.card" => {
            let page = account_card(s, &p.request, PeriodAccess::Scoped, account()?, lines)
                .map_err(invalid)?;
            rows.extend(page.lines.into_iter().map(|line| {
                let mut row = detail(line);
                row["sortKey"] =
                    aifina_analytics::reports::account_osv_and_card::key(line, s.pinned_watermark)
                        .sort_key
                        .into();
                row
            }));
            next_cursor = page.next_cursor;
        }
        "reports.drilldown" => {
            let token = p.token.as_ref().ok_or_else(denied)?;
            rows.extend(token.contributing_rows(lines).into_iter().map(detail));
        }
        "reports.chess" | "reports.analysis" => {
            let count = |ids: BTreeSet<&AccountId>| ids.len() as u64;
            let pivot = PivotPlan::compile(
                &COST,
                count(pairs.iter().map(|x| &x.debit).collect()),
                count(pairs.iter().map(|x| &x.credit).collect()),
                [0, pairs.len() as u64],
            )
            .map_err(invalid)?;
            let mut cells = chess(
                s,
                period,
                ChessOptions {
                    include_internal_reclass: p.f.include_internal_reclass,
                },
                &pivot,
                0,
                &[],
                pairs,
            )
            .map_err(invalid)?;
            if key == "reports.analysis" {
                cells = account_analysis(account()?, &cells)
            }
            rows.extend(
                cells.into_iter().map(
                    |(k, m)| json!({"debitAccount":k.row,"creditAccount":k.column,"amount":m}),
                ),
            );
        }
        copilot::PROJECTION | copilot::TAX => {
            let osv = trial_balance_osv(
                s,
                period,
                AccountingLayer::Bu,
                SettlementGrain::Party,
                lines,
            )
            .map_err(invalid)?;
            rows = copilot::project(ctx, p, s, osv.accounts, lines)?;
        }
        copilot::CLOSE | "reports.osv" | "reports.account_osv" | "reports.ledger" => {
            let layer = match p.f.layer.as_deref().unwrap_or("BU") {
                "BU" => AccountingLayer::Bu,
                "NU" => AccountingLayer::Nu,
                "PR" => AccountingLayer::Pr,
                "VR" => AccountingLayer::Vr,
                "CUR" => AccountingLayer::Cur,
                "CHECK" => AccountingLayer::Check,
                _ => return Err(invalid("unsupported ledger measure")),
            };
            let grain = SettlementGrain::Party;
            let secret = session_key(ctx)?;
            let mut activity = BTreeMap::new();
            if key == copilot::CLOSE && !p.f.postings.is_empty() {
                let requested = p.projection_accounts();
                for line in lines.iter().filter(|l| requested.contains(&l.account)) {
                    activity
                        .entry(&line.account)
                        .or_insert_with(Vec::new)
                        .push(line);
                }
            }
            let mut booked = BTreeMap::new();
            if key == copilot::CLOSE && p.f.postings.is_empty() {
                for line in lines.iter().filter(|l| {
                    origins[&l.line_id].close
                        && (period.start()..=period.end()).contains(&l.occurred_on)
                }) {
                    let minor = i128::from(line.bu.minor);
                    *booked.entry(&line.account).or_insert(0) += if line.side == LegSide::Debit {
                        minor
                    } else {
                        -minor
                    };
                }
            }
            let mut emit = |mut accounts: Accounts,
                            window: DateRange,
                            off: bool|
             -> Result<(), ProblemDetails> {
                let base = if key == copilot::CLOSE && !off {
                    for account in p.projection_accounts() {
                        accounts
                            .entry((account.clone(), Unit::Currency(p.f.currency)))
                            .or_default();
                    }
                    Some(copilot::trial_balance(p, &accounts)?)
                } else {
                    None
                };
                let preview = base.as_ref().map(|b| copilot::preview(p, b)).transpose()?;
                for ((id, unit), mut row) in accounts {
                    if key == "reports.account_osv" && &id != account()? {
                        continue;
                    }
                    let Unit::Currency(c) = unit else {
                        return Err(invalid("expected currency"));
                    };
                    let money = |n| Money::new(n, c).map_err(invalid);
                    let balances = if let (Some(base), Some(preview)) = (&base, &preview) {
                        let projected = preview.balance(id.as_str());
                        let balances = copilot::close_balances(p, base, &booked, &id, projected)?;
                        row.debit = projected.debit_turnover_minor;
                        row.credit = projected.credit_turnover_minor;
                        if !p.f.postings.is_empty() && balances.0 != balances.1 {
                            let posted = activity.get(&id).map_or(&[][..], Vec::as_slice);
                            copilot::project_closing(&mut row, posted, balances)?;
                        }
                        Some(balances)
                    } else if key == copilot::CLOSE {
                        let net = row
                            .closing
                            .dr
                            .checked_sub(row.closing.cr)
                            .ok_or_else(|| invalid("closing balance overflow"))?;
                        let m = aifina_core::WireMoney::new(net, c);
                        Some((m, m))
                    } else {
                        None
                    };
                    let mut value = json!({"accountId":id,"period":window,"offBalance":off,"openingDr":money(row.opening.dr)?,"openingCr":money(row.opening.cr)?,"turnoverDr":money(row.debit)?,"turnoverCr":money(row.credit)?,"closingDr":money(row.closing.dr)?,"closingCr":money(row.closing.cr)?,"warning":row.closing.warning});
                    if let Some((before, after)) = balances {
                        value["account"] = json!(id);
                        value["before"] = json!(before);
                        value["after"] = json!(after);
                    }
                    if layer == AccountingLayer::Bu {
                        for (field, side) in [
                            ("debitToken", LegSide::Debit),
                            ("creditToken", LegSide::Credit),
                        ] {
                            let members = lines
                                .iter()
                                .filter(|l| {
                                    l.account == id
                                        && l.side == side
                                        && (window.start()..=window.end()).contains(&l.occurred_on)
                                })
                                .map(|l| (l, true))
                                .collect::<Vec<_>>();
                            value[field] = DrilldownToken::issue(
                                scope(ctx, &p.f, &id, window),
                                s.pinned_watermark,
                                &members,
                                &secret,
                            )
                            .map_err(invalid)?
                            .into();
                        }
                    }
                    rows.push(value);
                }
                Ok(())
            };
            if key == "reports.ledger" {
                for (start, accounts) in
                    general_ledger_official(s, period, grain, lines).map_err(invalid)?
                {
                    let last = start.inner().last_of_month();
                    let end = BusinessDate::new(last.year(), last.month(), last.day())
                        .map_err(invalid)?
                        .min(period.end());
                    emit(
                        accounts,
                        DateRange::new(start, end).map_err(invalid)?,
                        false,
                    )?;
                }
            } else {
                let osv = trial_balance_osv(s, period, layer, grain, lines).map_err(invalid)?;
                emit(osv.accounts, period, false)?;
                emit(osv.off_balance, period, true)?;
            }
        }
        _ => rows = management::statement(p, lines, origins, pairs)?,
    }
    if key != "reports.card" {
        if p.request.cursor.is_some() {
            return Err(invalid("cursor supported for account cards"));
        }
        if rows.len() > p.request.limit as usize {
            return Err(invalid("report exceeds requested limit"));
        }
    }
    Ok(QueryPage {
        data: json!({"pinnedWatermark":s.pinned_watermark.to_string(),"rows":rows}),
        next_cursor,
    })
}
