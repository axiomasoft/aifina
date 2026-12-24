//! Map core statements into canonical report rows after authorization.
use super::*;
use crate::reports::{
    Unit,
    account_analysis_and_chess::account_analysis,
    account_osv_and_card::account_card,
    general_ledger_official::MonthlyLedger,
    trial_balance_osv::{Accounts, OsvRow},
};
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

/// Version identifier for cursor-paged `reports.osv` reads bound to one snapshot.
pub(super) const OSV_PAGE_VERSION: &str = "v2";

#[derive(Default)]
struct OsvSums {
    opening_dr: i128,
    opening_cr: i128,
    turnover_dr: i128,
    turnover_cr: i128,
    closing_dr: i128,
    closing_cr: i128,
}

impl OsvSums {
    fn add(&mut self, row: &OsvRow) -> Result<(), ProblemDetails> {
        let acc = |target: &mut i128, delta: i64| {
            *target = target
                .checked_add(i128::from(delta))
                .ok_or_else(|| invalid("OSV total overflow"))?;
            Ok::<_, ProblemDetails>(())
        };
        acc(&mut self.opening_dr, row.opening.dr)?;
        acc(&mut self.opening_cr, row.opening.cr)?;
        acc(&mut self.turnover_dr, row.debit)?;
        acc(&mut self.turnover_cr, row.credit)?;
        acc(&mut self.closing_dr, row.closing.dr)?;
        acc(&mut self.closing_cr, row.closing.cr)
    }

    fn json(&self, currency: CurrencyCode) -> serde_json::Value {
        let c = currency.as_str();
        let m = |v: i128| json!({"minor": v.to_string(), "currency": c});
        json!({
            "openingDr": m(self.opening_dr),
            "openingCr": m(self.opening_cr),
            "turnoverDr": m(self.turnover_dr),
            "turnoverCr": m(self.turnover_cr),
            "closingDr": m(self.closing_dr),
            "closingCr": m(self.closing_cr),
        })
    }
}

fn osv_cursor(
    watermark: u64,
    window: DateRange,
    off_balance: bool,
    book: BookScope,
    currency: CurrencyCode,
    account: &AccountId,
) -> Result<KeysetCursor, ProblemDetails> {
    let off = if off_balance { "1" } else { "0" };
    let sort_key = format!(
        "{watermark}/{}/{}/{off}/{}/{}/{}",
        window.start(),
        window.end(),
        book.as_str(),
        currency.as_str(),
        account.as_str(),
    );
    Ok(KeysetCursor {
        sort_key,
        ulid: PrefixedUlid::parse(account.as_str()).map_err(invalid)?,
    })
}

fn validate_osv_cursor(
    after: &KeysetCursor,
    watermark: u64,
    period: DateRange,
    book: BookScope,
    currency: CurrencyCode,
) -> Result<(), ProblemDetails> {
    let parts: Vec<&str> = after.sort_key.split('/').collect();
    if parts.len() != 7 {
        return Err(invalid("invalid OSV cursor format"));
    }
    let wm = watermark.to_string();
    let start = period.start().to_string();
    let end = period.end().to_string();
    if parts[0] != wm
        || parts[1] != start
        || parts[2] != end
        || !matches!(parts[3], "0" | "1")
        || parts[4] != book.as_str()
        || parts[5] != currency.as_str()
        || parts[6] != after.ulid.as_str()
        || !after.ulid.as_str().starts_with("acc_")
    {
        return Err(invalid("OSV cursor does not match snapshot scope"));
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
    let mut on_balance_sums = OsvSums::default();
    let mut off_balance_sums = OsvSums::default();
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
                    if osv_paged {
                        let cursor = osv_cursor(s.pinned_watermark, window, off, s.book, c, &id)?;
                        if off {
                            off_balance_sums.add(&row)?;
                        } else {
                            on_balance_sums.add(&row)?;
                        }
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
        if let Some(after) = &p.after {
            validate_osv_cursor(after, s.pinned_watermark, period, s.book, p.f.currency)?;
        }
        keyed_osv.sort_by(|a, b| a.0.cmp(&b.0));
        let total_rows = keyed_osv.len();
        let mut remaining: Vec<_> = keyed_osv
            .into_iter()
            .filter(|(cursor, _)| p.after.as_ref().is_none_or(|after| cursor > after))
            .collect();
        let has_more = remaining.len() > p.request.limit as usize;
        remaining.truncate(p.request.limit as usize);
        next_cursor = remaining
            .last()
            .filter(|_| has_more)
            .map(|(cursor, _)| cursor.token());
        rows = remaining.into_iter().map(|(_, value)| value).collect();
        data["pageVersion"] = json!(OSV_PAGE_VERSION);
        data["bookCode"] = json!(s.book.as_str());
        data["currency"] = json!(p.f.currency.as_str());
        data["period"] = json!(period);
        data["totalRows"] = json!(total_rows);
        data["totals"] = on_balance_sums.json(p.f.currency);
        data["offBalanceTotals"] = off_balance_sums.json(p.f.currency);
    } else if key != "reports.card" {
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

#[cfg(test)]
mod tests {
    use super::super::{Report, evaluate};
    use aifina_core::{
        ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    };
    use aifina_ports::QueryRequest;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    fn ctx() -> TenantCtx {
        TenantCtx {
            org_id: OrgId::from_parts(0, 0, 1),
            tenant_id: TenantId::from_parts(0, 0, 1),
            actor_id: ActorId::from_parts(0, 0, 1),
            actor_kind: ActorKind::Human,
            session_id: SessionId::from_parts(0, 0, 1),
            correlation_id: CommandReceiptId::from_parts(0, 0, 1),
            policy_epoch: 1,
            staff_epoch: 1,
            active_role_id: "chief_accountant".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn account_id(n: u64) -> String {
        format!("acc_01J{n:023}")
    }

    fn raw_leg(
        seq: u64,
        line_id: u64,
        account: &str,
        kind: &str,
        side: &str,
        minor: i64,
        currency: &str,
    ) -> String {
        json!([
            seq,
            "2026-03-10",
            format!("jln_{line_id:026}"),
            account,
            kind,
            side,
            null,
            null,
            minor,
            minor,
            minor,
            currency,
            format!("jrn_{seq:026}"),
            null,
            "RSBU",
            format!("grp_{seq:026}"),
            "IDENTICAL",
            null,
            null
        ])
        .to_string()
    }

    /// Build `count` distinct accounts in ascending ID order.
    /// For `count == 161`, position 81 (index 80) carries 340,50 RUB debit/closing
    /// while all other accounts carry 100 minor units balanced across peers.
    fn build_osv_lines(count: usize, off_balance_tail: usize) -> Vec<String> {
        assert!(count >= 2);
        let on_count = count - off_balance_tail;
        let mut lines = Vec::new();
        let mut seq = 1u64;
        let mut lid = 1u64;
        let receipt_idx = if count >= 81 { 80 } else { on_count - 1 };
        let receipt_amount: i64 = 34_050;
        let base_amount: i64 = 100;

        // Assign sides so every on-balance pair balances, while keeping account at
        // `receipt_idx` (position 81 when count == 161) on debit 34050 minor RUB.
        let mut i = 0;
        while i < on_count {
            if i == receipt_idx && i + 1 < on_count {
                let dr = account_id((i + 1) as u64);
                let cr = account_id((i + 2) as u64);
                lines.push(raw_leg(
                    seq,
                    lid,
                    &dr,
                    "active",
                    "debit",
                    receipt_amount,
                    "RUB",
                ));
                lid += 1;
                lines.push(raw_leg(
                    seq,
                    lid,
                    &cr,
                    "passive",
                    "credit",
                    receipt_amount,
                    "RUB",
                ));
                lid += 1;
                seq += 1;
                i += 2;
            } else if i + 1 < on_count && i + 1 == receipt_idx {
                // Pair `i` with `i + 1` where `i + 1` is the receipt account.
                let cr = account_id((i + 1) as u64);
                let dr = account_id((i + 2) as u64);
                lines.push(raw_leg(
                    seq,
                    lid,
                    &dr,
                    "active",
                    "debit",
                    receipt_amount,
                    "RUB",
                ));
                lid += 1;
                lines.push(raw_leg(
                    seq,
                    lid,
                    &cr,
                    "passive",
                    "credit",
                    receipt_amount,
                    "RUB",
                ));
                lid += 1;
                seq += 1;
                i += 2;
            } else if i + 1 < on_count {
                let dr = account_id((i + 1) as u64);
                let cr = account_id((i + 2) as u64);
                lines.push(raw_leg(
                    seq,
                    lid,
                    &dr,
                    "active",
                    "debit",
                    base_amount,
                    "RUB",
                ));
                lid += 1;
                lines.push(raw_leg(
                    seq,
                    lid,
                    &cr,
                    "passive",
                    "credit",
                    base_amount,
                    "RUB",
                ));
                lid += 1;
                seq += 1;
                i += 2;
            } else {
                // Odd trailing on-balance account: pair with account 1 to stay balanced.
                let dr = account_id((i + 1) as u64);
                let cr = account_id(1);
                lines.push(raw_leg(
                    seq,
                    lid,
                    &dr,
                    "active",
                    "debit",
                    base_amount,
                    "RUB",
                ));
                lid += 1;
                lines.push(raw_leg(
                    seq,
                    lid,
                    &cr,
                    "active",
                    "credit",
                    base_amount,
                    "RUB",
                ));
                lid += 1;
                seq += 1;
                i += 1;
            }
        }
        for j in 0..off_balance_tail {
            let off_acc = account_id((on_count + j + 1) as u64);
            let bridge = account_id(999_000 + j as u64);
            lines.push(raw_leg(
                seq,
                lid,
                &off_acc,
                "off_balance",
                "debit",
                50,
                "RUB",
            ));
            lid += 1;
            lines.push(raw_leg(
                seq,
                lid,
                &bridge,
                "off_balance_bridge",
                "credit",
                50,
                "RUB",
            ));
            lid += 1;
            seq += 1;
        }
        lines
    }

    fn osv_request(
        page_version: Option<&str>,
        limit: u32,
        cursor: Option<String>,
        pin: Option<&str>,
    ) -> QueryRequest {
        let mut filters = json!({
            "bookCode": "RSBU",
            "currency": "RUB",
            "period": {"start": "2026-03-01", "end": "2026-03-31"}
        });
        if let Some(v) = page_version {
            filters["pageVersion"] = json!(v);
        }
        if let Some(wm) = pin {
            filters["pinnedWatermark"] = json!(wm);
        }
        QueryRequest {
            view_key: "reports.osv".into(),
            filters,
            limit,
            cursor,
        }
    }

    #[test]
    fn osv_cursor_pages_80_81_and_161_with_pinned_totals() -> Result<(), Box<dyn std::error::Error>>
    {
        let ctx = ctx();

        // 1) 80 rows: legacy v1 and v2 both succeed in one window and match on core fields.
        let lines_80 = build_osv_lines(80, 0);
        let legacy_80 = evaluate(
            &ctx,
            &Report::compile(&ctx, osv_request(None, 80, None, None))?,
            100,
            lines_80.clone(),
            vec![],
        )?;
        let v2_80 = evaluate(
            &ctx,
            &Report::compile(&ctx, osv_request(Some("v2"), 80, None, None))?,
            100,
            lines_80,
            vec![],
        )?;
        assert_eq!(legacy_80.next_cursor, None);
        assert_eq!(v2_80.next_cursor, None);
        assert_eq!(v2_80.data["totalRows"], 80);
        let lrows = legacy_80.data["rows"].as_array().ok_or("legacy rows")?;
        let vrows = v2_80.data["rows"].as_array().ok_or("v2 rows")?;
        assert_eq!(lrows.len(), 80);
        assert_eq!(vrows.len(), 80);
        for (l, v) in lrows.iter().zip(vrows.iter()) {
            assert_eq!(l["accountId"], v["accountId"]);
            assert_eq!(l["openingDr"], v["openingDr"]);
            assert_eq!(l["turnoverDr"], v["turnoverDr"]);
            assert_eq!(l["turnoverCr"], v["turnoverCr"]);
            assert_eq!(l["closingDr"], v["closingDr"]);
            assert_eq!(l["closingCr"], v["closingCr"]);
        }

        // 2) 81 rows: legacy v1 rejects > 80 and names pageVersion "v2"; v2 returns 80 + 1.
        let lines_81 = build_osv_lines(81, 0);
        let legacy_err = evaluate(
            &ctx,
            &Report::compile(&ctx, osv_request(None, 80, None, None))?,
            101,
            lines_81.clone(),
            vec![],
        )
        .expect_err("legacy v1 must reject 81 rows at limit 80");
        assert_eq!(legacy_err.status, 422);
        assert!(legacy_err.detail.contains("81 > 80"));
        assert!(legacy_err.detail.contains("pageVersion \"v2\""));

        let p1 = evaluate(
            &ctx,
            &Report::compile(&ctx, osv_request(Some("v2"), 80, None, None))?,
            101,
            lines_81.clone(),
            vec![],
        )?;
        assert_eq!(p1.data["rows"].as_array().ok_or("p1")?.len(), 80);
        assert_eq!(p1.data["totalRows"], 81);
        let p2 = evaluate(
            &ctx,
            &Report::compile(
                &ctx,
                osv_request(Some("v2"), 80, p1.next_cursor.clone(), Some("101")),
            )?,
            101,
            lines_81,
            vec![],
        )?;
        assert_eq!(p2.data["rows"].as_array().ok_or("p2")?.len(), 1);
        assert_eq!(p2.next_cursor, None);
        assert_eq!(p2.data["totals"], p1.data["totals"]);

        // 3) 161 rows (K13): 80 + 80 + 1, receipt account at position 81 = 340,50 RUB,
        //    off-balance account at position 161 tracked separately in offBalanceTotals.
        let lines_161 = build_osv_lines(161, 1);
        let mut pages = Vec::new();
        let mut cursor = None;
        let mut pin = None;
        loop {
            let req = osv_request(Some("v2"), 80, cursor.clone(), pin.as_deref());
            let page = evaluate(
                &ctx,
                &Report::compile(&ctx, req)?,
                200,
                lines_161.clone(),
                vec![],
            )?;
            pin = Some(
                page.data["pinnedWatermark"]
                    .as_str()
                    .ok_or("pin")?
                    .to_owned(),
            );
            cursor = page.next_cursor.clone();
            pages.push(page);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages.len(), 3);
        let counts: Vec<usize> = pages
            .iter()
            .map(|p| p.data["rows"].as_array().map_or(0, Vec::len))
            .collect();
        assert_eq!(counts, vec![80, 80, 1]);

        let expected_totals = &pages[0].data["totals"];
        let expected_off_totals = &pages[0].data["offBalanceTotals"];
        assert_eq!(
            expected_off_totals["turnoverDr"],
            json!({"minor": "50", "currency": "RUB"})
        );
        assert_eq!(expected_totals["turnoverDr"], expected_totals["turnoverCr"]);

        let mut seen_keys = BTreeSet::new();
        let mut all_rows: Vec<&Value> = Vec::new();
        for page in &pages {
            assert_eq!(page.data["pinnedWatermark"], "200");
            assert_eq!(page.data["totalRows"], 161);
            assert_eq!(&page.data["totals"], expected_totals);
            assert_eq!(&page.data["offBalanceTotals"], expected_off_totals);
            for row in page.data["rows"].as_array().ok_or("rows")? {
                let key = row["sortKey"].as_str().ok_or("sortKey")?.to_owned();
                assert!(seen_keys.insert(key), "duplicate row key");
                all_rows.push(row);
            }
        }
        assert_eq!(all_rows.len(), 161);
        let row_81 = all_rows[80];
        assert_eq!(row_81["accountId"], account_id(81));
        assert_eq!(
            row_81["openingDr"],
            json!({"minor": "0", "currency": "RUB"})
        );
        assert_eq!(
            row_81["openingCr"],
            json!({"minor": "0", "currency": "RUB"})
        );
        assert_eq!(
            row_81["turnoverDr"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(
            row_81["closingDr"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        let row_161 = all_rows[160];
        assert_eq!(row_161["accountId"], account_id(161));
        assert_eq!(row_161["offBalance"], true);
        assert_eq!(
            row_161["turnoverDr"],
            json!({"minor": "50", "currency": "RUB"})
        );

        // Verify cursor past final row returns empty window with identical snapshot checksums.
        let last_sort = row_161["sortKey"].as_str().ok_or("last sortKey")?;
        let last_cursor = format!("{last_sort}|{}", row_161["accountId"].as_str().ok_or("id")?);
        let empty = evaluate(
            &ctx,
            &Report::compile(
                &ctx,
                osv_request(Some("v2"), 80, Some(last_cursor), Some("200")),
            )?,
            200,
            lines_161,
            vec![],
        )?;
        assert_eq!(empty.data["rows"].as_array().ok_or("empty")?.len(), 0);
        assert_eq!(empty.next_cursor, None);
        assert_eq!(empty.data["totalRows"], 161);
        assert_eq!(&empty.data["totals"], expected_totals);
        Ok(())
    }

    #[test]
    fn osv_cursor_rejects_legacy_unknown_version_and_scope_mismatch()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = ctx();
        let lines = build_osv_lines(4, 0);

        // Unknown pageVersion
        assert!(Report::compile(&ctx, osv_request(Some("v99"), 80, None, None)).is_err());

        // pageVersion v2 on non-OSV view
        let mut card_req = osv_request(Some("v2"), 80, None, None);
        card_req.view_key = "reports.card".into();
        assert!(Report::compile(&ctx, card_req).is_err());

        // Cursor on legacy v1
        let cursor = format!(
            "10/2026-03-01/2026-03-31/0/RSBU/RUB/{acc}|{acc}",
            acc = account_id(1)
        );
        let err = evaluate(
            &ctx,
            &Report::compile(
                &ctx,
                osv_request(None, 80, Some(cursor.clone()), Some("10")),
            )?,
            10,
            lines.clone(),
            vec![],
        )
        .expect_err("legacy v1 must reject cursor");
        assert_eq!(err.status, 422);

        // Tampered book, currency, period, watermark, and mismatched ULID in v2 cursor
        let bad_cursors = [
            format!(
                "10/2026-03-01/2026-03-31/0/MGMT/RUB/{acc}|{acc}",
                acc = account_id(1)
            ),
            format!(
                "10/2026-03-01/2026-03-31/0/RSBU/USD/{acc}|{acc}",
                acc = account_id(1)
            ),
            format!(
                "10/2026-02-01/2026-02-28/0/RSBU/RUB/{acc}|{acc}",
                acc = account_id(1)
            ),
            format!(
                "10/2026-03-01/2026-03-31/0/RSBU/RUB/{a}|{b}",
                a = account_id(1),
                b = account_id(2)
            ),
            format!(
                "10/2026-03-01/2026-03-31/9/RSBU/RUB/{acc}|{acc}",
                acc = account_id(1)
            ),
            format!(
                "10/2026-03-01/2026-03-31/RSBU/RUB/{acc}|{acc}",
                acc = account_id(1)
            ),
        ];
        for bad in bad_cursors {
            let res = evaluate(
                &ctx,
                &Report::compile(
                    &ctx,
                    osv_request(Some("v2"), 80, Some(bad.clone()), Some("10")),
                )?,
                10,
                lines.clone(),
                vec![],
            );
            assert!(res.is_err(), "expected error for tampered cursor {bad}");
        }
        // Watermark mismatch caught at compile time.
        assert!(
            Report::compile(&ctx, osv_request(Some("v2"), 80, Some(cursor), Some("11"))).is_err()
        );
        Ok(())
    }
}
