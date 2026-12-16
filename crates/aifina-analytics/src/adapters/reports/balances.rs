//! Reduce trial balances and signed drilldown membership without retaining journal rows.
use super::*;
use crate::{
    planner::expand_bifurcate_rollup::SettlementGrain,
    reports::general_ledger_official::MonthlyLedger,
};

#[derive(Default)]
pub(super) struct Cells(BTreeMap<(BusinessDate, AccountId, LegSide), DrilldownCell>);

impl Cells {
    pub(super) fn sign(
        &self,
        scope: DrilldownScope,
        side: LegSide,
        watermark: u64,
        key: &[u8; 32],
    ) -> Result<String, ProblemDetails> {
        match self
            .0
            .get(&(scope.period.start(), scope.account.clone(), side))
        {
            Some(cell) => cell.sign(key),
            None => DrilldownCell::new(scope, watermark).sign(key),
        }
        .map_err(invalid)
    }
}

#[derive(Default)]
pub(super) struct Balances {
    pub(super) trial: Option<TrialBalanceFold>,
    pub(super) monthly: Option<MonthlyLedger>,
    pub(super) booked: BTreeMap<AccountId, i128>,
    pub(super) cells: Cells,
}

impl Balances {
    pub(super) fn new(p: &Report, snapshot: &Snapshot) -> Result<Self, ProblemDetails> {
        let mut state = Self::default();
        match p.request.view_key.as_str() {
            "reports.account_osv" if p.f.account_id.is_none() => {
                return Err(invalid("accountId required"));
            }
            "reports.ledger" => {
                state.monthly = Some(
                    MonthlyLedger::new(snapshot, p.f.period, SettlementGrain::Party)
                        .map_err(invalid)?,
                );
            }
            "reports.osv"
            | "reports.account_osv"
            | copilot::CLOSE
            | copilot::PROJECTION
            | copilot::TAX => {
                state.trial = Some(
                    TrialBalanceFold::new(Some(p.f.period), p.measure()?, SettlementGrain::Party)
                        .map_err(invalid)?,
                );
            }
            _ => {}
        }
        Ok(state)
    }

    pub(super) fn consume(
        &mut self,
        ctx: &TenantCtx,
        p: &Report,
        snapshot: &Snapshot,
        line: &ReportLine,
        close: bool,
    ) -> Result<bool, ProblemDetails> {
        let key = p.request.view_key.as_str();
        let window = if let Some(ledger) = &mut self.monthly {
            let Some(window) = ledger.push(snapshot, line).map_err(invalid)? else {
                return Ok(true);
            };
            if !snapshot
                .contains(&line.org, line.book, line.committed_seq)
                .map_err(invalid)?
                || line.kind == AccountKind::OffBalance
                || p.measure()? != AccountingLayer::Bu
            {
                return Ok(true);
            }
            window
        } else if let Some(balance) = &mut self.trial {
            balance.push(snapshot, line).map_err(invalid)?;
            if !snapshot
                .contains(&line.org, line.book, line.committed_seq)
                .map_err(invalid)?
                || balance.layer() != AccountingLayer::Bu
            {
                return Ok(true);
            }
            p.f.period
        } else {
            return Ok(false);
        };
        if !(window.start()..=window.end()).contains(&line.occurred_on) {
            return Ok(true);
        }
        if key == copilot::CLOSE && close && p.f.postings.is_empty() {
            let n = i128::from(line.bu.minor);
            *self.booked.entry(line.account.clone()).or_default() +=
                if line.side == LegSide::Debit { n } else { -n };
        }
        let selected = match key {
            copilot::TAX => false,
            copilot::PROJECTION => p.f.scenario.as_ref().is_some_and(|s| {
                let (dr, cr) = s.accounts();
                (match line.side {
                    LegSide::Debit => dr,
                    LegSide::Credit => cr,
                }) == &line.account
            }),
            "reports.account_osv" => p.f.account_id.as_ref() == Some(&line.account),
            _ => true,
        };
        if selected && line.kind != AccountKind::OffBalanceBridge {
            self.cells
                .0
                .entry((window.start(), line.account.clone(), line.side))
                .or_insert_with(|| {
                    DrilldownCell::new(
                        scope(ctx, &p.f, &line.account, window),
                        snapshot.pinned_watermark,
                    )
                })
                .push(line, true)
                .map_err(invalid)?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Report, evaluate};
    use aifina_core::{
        ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    };
    use aifina_ports::QueryRequest;
    use serde_json::json;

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
            active_role_id: "owner".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn raw_line(
        seq: u64,
        id: u64,
        account: &str,
        side: &str,
        minor: i64,
        close: Option<&str>,
    ) -> String {
        json!([
            seq,
            "2026-03-10",
            format!("jln_{id:026}"),
            account,
            "active_passive",
            side,
            null,
            null,
            minor,
            minor,
            minor,
            "EUR",
            format!("jrn_{seq:026}"),
            null,
            "RSBU",
            format!("grp_{seq:026}"),
            "IDENTICAL",
            null,
            close
        ])
        .to_string()
    }

    #[test]
    fn post_watermark_lines_never_pollute_close_balances_or_drilldown_cells()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = ctx();
        let cash = "acc_01J00000000000000000000051";
        let rev = "acc_01J00000000000000000000062";
        let raw = vec![
            raw_line(1, 1, cash, "debit", 100, None),
            raw_line(1, 2, rev, "credit", 100, None),
            raw_line(
                2,
                3,
                cash,
                "debit",
                500,
                Some("cls_01J00000000000000000000001"),
            ),
            raw_line(
                2,
                4,
                rev,
                "credit",
                500,
                Some("cls_01J00000000000000000000001"),
            ),
        ];
        for view in ["reports.osv", "reports.ledger", "analytics.month_close_osv"] {
            let report = Report::compile(
                &ctx,
                QueryRequest {
                    view_key: view.into(),
                    filters: json!({
                        "bookCode": "RSBU",
                        "currency": "EUR",
                        "period": {"start": "2026-03-01", "end": "2026-03-31"}
                    }),
                    limit: 10,
                    cursor: None,
                },
            )?;
            let page = evaluate(&ctx, &report, 1, raw.clone(), Vec::new())?;
            let rows = page.data["rows"].as_array().ok_or("rows")?;
            assert_eq!(rows.len(), 2, "{view}");
            assert_eq!(rows[0]["closingDr"]["minor"], "100", "{view}");
            if view == "analytics.month_close_osv" {
                assert_eq!(rows[0]["before"]["minor"], "100");
                assert_eq!(rows[0]["after"]["minor"], "100");
            }
            let drill = Report::compile(
                &ctx,
                QueryRequest {
                    view_key: "reports.drilldown".into(),
                    filters: json!({
                        "bookCode": "RSBU",
                        "currency": "EUR",
                        "period": {"start": "2026-03-01", "end": "2026-03-31"},
                        "accountId": cash,
                        "token": rows[0]["debitToken"]
                    }),
                    limit: 10,
                    cursor: None,
                },
            )?;
            let members = evaluate(&ctx, &drill, 1, raw.clone(), Vec::new())?;
            assert_eq!(members.data["rows"].as_array().ok_or("drill")?.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn reconciliation_and_management_reports_validate_inputs_before_scanning_lines()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = ctx();
        let cash = "acc_01J00000000000000000000051";
        let raw = vec![
            raw_line(1, 1, cash, "debit", 10, None),
            raw_line(1, 2, cash, "credit", 10, None),
        ];
        let recon = Report::compile(
            &ctx,
            QueryRequest {
                view_key: "reports.reconciliation".into(),
                filters: json!({
                    "bookCode": "RSBU",
                    "currency": "EUR",
                    "period": {"start": "2026-03-01", "end": "2026-03-31"},
                    "roles": {cash: "cash"}
                }),
                limit: 1,
                cursor: None,
            },
        )?;
        let err = evaluate(&ctx, &recon, 1, raw.clone(), Vec::new()).expect_err("missing party");
        assert_eq!(err.detail, "partyId required");

        let pnl = Report::compile(
            &ctx,
            QueryRequest {
                view_key: "reports.pnl".into(),
                filters: json!({
                    "bookCode": "RSBU",
                    "currency": "EUR",
                    "period": {"start": "2026-03-01", "end": "2026-03-31"}
                }),
                limit: 10,
                cursor: None,
            },
        )?;
        let err = evaluate(&ctx, &pnl, 1, raw, Vec::new()).expect_err("wrong book");
        assert_eq!(err.detail, "management book required");
        Ok(())
    }
}
