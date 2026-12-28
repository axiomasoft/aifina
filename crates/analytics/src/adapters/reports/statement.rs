//! Map core statements into canonical report rows after authorization.
mod osv_paging;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_scope;

use super::*;
use crate::reports::{
    Unit, account_analysis_and_chess::account_analysis, account_osv_and_card::account_card,
    general_ledger_official::MonthlyLedger, trial_balance_osv::Accounts,
};
use osv_paging::{OsvCursorParams, OsvSums, finalize_osv_page, osv_cursor, osv_scope_tag};
pub(super) use osv_paging::{validate_osv_cursor_if_paged, validate_osv_v2_compile};
use serde_json::json;

impl Report {
    pub(super) fn measure(&self) -> Result<AccountingLayer, ProblemDetails> {
        Ok(match self.f.layer.as_deref().unwrap_or("BU") {
            "BU" => AccountingLayer::Bu,
            "NU" => AccountingLayer::Nu,
            "PR" => AccountingLayer::Pr,
            "VR" => AccountingLayer::Vr,
            "CUR" => AccountingLayer::Cur,
            "CHECK" => AccountingLayer::Check,
            _ => return Err(invalid("unsupported ledger measure")),
        })
    }
}

pub(super) fn validate_reconciliation(p: &Report, s: &Snapshot) -> Result<(), ProblemDetails> {
    p.f.party_id
        .as_ref()
        .ok_or_else(|| invalid("partyId required"))?;
    p.f.contract_id
        .as_ref()
        .ok_or_else(|| invalid("contractId required"))?;
    if s.book != BookScope::Rsbu || p.f.roles.is_empty() {
        return Err(invalid("statutory settlement accounts required"));
    }
    Ok(())
}

pub(super) fn page(
    ctx: &TenantCtx,
    p: &Report,
    projection: Projection,
) -> Result<QueryPage, ProblemDetails> {
    let s = &projection.snapshot;
    let balances::Balances {
        mut trial,
        monthly,
        booked,
        cells,
    } = projection.balances;
    let lines = projection.lines.as_slice();
    let origin = |line: &ReportLine| {
        projection
            .origins
            .get(&line.line_id)
            .ok_or_else(|| backend("missing report origin"))
    };
    let period = p.f.period;
    let key = p.request.view_key.as_str();
    let account = || {
        p.f.account_id
            .as_ref()
            .ok_or_else(|| invalid("accountId required"))
    };
    let mut rows = Vec::new();
    let mut next_cursor = None;
    let osv_paged = p.osv_paged();
    let mut keyed_osv: Vec<(KeysetCursor, serde_json::Value)> = Vec::new();
    let mut on_balance_sums = OsvSums::new(p.f.currency);
    let mut off_balance_sums = OsvSums::new(p.f.currency);
    let detail = |line: &ReportLine| {
        let src = origin(line)?;
        Ok::<_, ProblemDetails>(
            json!({"lineId":line.line_id,"entryId":src.entry,"documentId":src.doc,"accountId":line.account,"occurredOn":line.occurred_on,"side":line.side,"amount":line.bu}),
        )
    };
    match key {
        "reports.reconciliation" | "reports.drilldown" => {
            if key == "reports.reconciliation" {
                validate_reconciliation(p, s)?;
            }
            // Projection retained only members of the requested settlement or signed cell.
            for line in lines {
                rows.push(detail(line)?);
            }
        }
        "reports.card" => {
            let page = account_card(s, &p.request, PeriodAccess::Scoped, account()?, lines)
                .map_err(invalid)?;
            for line in page.lines {
                let mut row = detail(line)?;
                row["sortKey"] =
                    crate::reports::account_osv_and_card::key(line, s.pinned_watermark)
                        .sort_key
                        .into();
                rows.push(row);
            }
            next_cursor = page.next_cursor;
        }
        "reports.chess" | "reports.analysis" => {
            let mut cells = projection.pairs.finish().map_err(invalid)?;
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
            let osv = trial
                .ok_or_else(|| backend("missing balances"))?
                .finish()
                .map_err(invalid)?;
            rows = copilot::project(ctx, p, s, osv.accounts, &cells)?;
        }
        copilot::CLOSE | "reports.osv" | "reports.account_osv" | "reports.ledger" => {
            let layer = p.measure()?;
            let secret = session_key(ctx)?;
            let osv_tag = if osv_paged {
                Some(osv_scope_tag(ctx, s, period, p.f.currency, layer)?)
            } else {
                None
            };
            let osv = trial
                .as_ref()
                .map(TrialBalanceFold::finish)
                .transpose()
                .map_err(invalid)?;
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
                            let delta = i128::from(balances.1.minor) - i128::from(balances.0.minor);
                            row.closing = trial
                                .as_mut()
                                .ok_or_else(|| backend("missing balances"))?
                                .projected_closing(&id, unit, delta)
                                .map_err(invalid)?;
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
                            value[field] = cells
                                .sign(
                                    scope(ctx, &p.f, &id, window),
                                    side,
                                    s.pinned_watermark,
                                    &secret,
                                )?
                                .into();
                        }
                    }
                    if let Some(scope_tag) = osv_tag.as_deref() {
                        if off {
                            off_balance_sums.add(c, &row)?;
                        } else {
                            on_balance_sums.add(c, &row)?;
                        }
                        let cursor = osv_cursor(OsvCursorParams {
                            watermark: s.pinned_watermark,
                            window,
                            off_balance: off,
                            book: s.book,
                            currency: c,
                            layer,
                            scope_tag,
                            account: &id,
                        })?;
                        value["sortKey"] = json!(cursor.sort_key);
                        keyed_osv.push((cursor, value));
                    } else {
                        rows.push(value);
                    }
                }
                Ok(())
            };
            if let Some(ledger) = monthly {
                for (start, accounts) in ledger.finish(p.request.limit as usize).map_err(invalid)? {
                    emit(
                        accounts,
                        MonthlyLedger::window(period, start).map_err(invalid)?,
                        false,
                    )?;
                }
            } else {
                let osv = osv.ok_or_else(|| backend("missing balances"))?;
                emit(osv.accounts, period, false)?;
                emit(osv.off_balance, period, true)?;
            }
        }
        _ => {
            rows = projection
                .totals
                .ok_or_else(|| invalid("unknown statement"))?
                .statement(p)?
        }
    }
    let mut data = json!({"pinnedWatermark":s.pinned_watermark.to_string()});
    if osv_paged {
        return finalize_osv_page(
            ctx,
            p,
            s,
            keyed_osv,
            &on_balance_sums,
            &off_balance_sums,
            data,
        );
    }
    if key != "reports.card" {
        if p.request.cursor.is_some() {
            return Err(invalid(
                "cursor supported for account cards or reports.osv with pageVersion \"v2\"",
            ));
        }
        if rows.len() > p.request.limit as usize {
            if key == "reports.osv" {
                return Err(invalid(format!(
                    "report exceeds requested limit ({} > {}); switch to pageVersion \"v2\" for cursor-paged OSV",
                    rows.len(),
                    p.request.limit
                )));
            }
            return Err(invalid("report exceeds requested limit"));
        }
    }
    data["rows"] = serde_json::Value::Array(rows);
    Ok(QueryPage { data, next_cursor })
}
