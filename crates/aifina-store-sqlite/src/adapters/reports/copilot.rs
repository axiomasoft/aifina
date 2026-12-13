//! Read-only projections over the same sealed, authorized rows as the OSV.
use super::{Report, invalid, scope, session_key};
use aifina_analytics::{
    cfo_whatif::{
        ephemeral_ledger_overlay::EphemeralLedgerOverlay,
        verified_narrative_assembler::{
            NarrativePart, NumberSlot, VerifiedNarrative, VerifiedPart,
        },
        whatif_shocks_and_tax_matrix::{
            HireStaffShock, LeaseCapexShock, PriceVolumeShock, RegimeRate, TaxRegimeMatrix,
            TaxRegimeShock,
        },
    },
    drilldown::uri_codec::DrilldownToken,
    month_close::osv_before_after_simulator::{TrialBalance, TrialBalanceRow, simulate},
    reports::{ReportLine, Snapshot, Unit, trial_balance_osv::Accounts},
};
use aifina_core::{AccountId, ProblemDetails, RationalRate, RoundingMode, TenantCtx, WireMoney};
use aifina_ledger::domain::coa::LegSide;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const CLOSE: &str = "analytics.month_close_osv";
pub(crate) const PROJECTION: &str = "analytics.whatif_projection";
pub(crate) const TAX: &str = "analytics.whatif_tax_matrix";

/// Required report capability for the managed form's projection.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        CLOSE => Some("report.statutory.read"),
        PROJECTION | TAX => Some("report.mgmt.read"),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Posting {
    debit: AccountId,
    credit: AccountId,
    amount: WireMoney,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rate {
    rate: RationalRate,
    rounding: RoundingMode,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Scenario {
    HireStaff {
        staff: i32,
        months: u32,
        monthly_wage: WireMoney,
        debit: AccountId,
        credit: AccountId,
    },
    PriceVolume {
        sales: bool,
        unit_price: WireMoney,
        current_units: u32,
        projected_units: u32,
        change: RationalRate,
        rounding: RoundingMode,
        debit: AccountId,
        credit: AccountId,
    },
    LeaseCapex {
        lease: bool,
        basis: WireMoney,
        debit: AccountId,
        credit: AccountId,
    },
    TaxRegime {
        basis: WireMoney,
        regimes: BTreeMap<String, Rate>,
        current: String,
        projected: String,
        debit: AccountId,
        credit: AccountId,
    },
}

impl Scenario {
    fn accounts(&self) -> (&AccountId, &AccountId) {
        match self {
            Self::HireStaff { debit, credit, .. }
            | Self::PriceVolume { debit, credit, .. }
            | Self::LeaseCapex { debit, credit, .. }
            | Self::TaxRegime { debit, credit, .. } => (debit, credit),
        }
    }

    fn apply(
        &self,
        ledger: &mut EphemeralLedgerOverlay<'_>,
    ) -> Result<BTreeMap<String, WireMoney>, ProblemDetails> {
        let (debit, credit) = self.accounts();
        let (dr, cr) = (debit.as_str(), credit.as_str());
        match self {
            Self::HireStaff {
                staff,
                months,
                monthly_wage,
                ..
            } => HireStaffShock {
                staff: *staff,
                months: *months,
                monthly_wage: *monthly_wage,
                expense_account: dr,
                payable_account: cr,
            }
            .apply(ledger),
            Self::PriceVolume {
                sales,
                unit_price,
                current_units,
                projected_units,
                change,
                rounding,
                ..
            } => {
                let shock = if *sales {
                    PriceVolumeShock::Sales {
                        receivable: dr,
                        revenue: cr,
                    }
                } else {
                    PriceVolumeShock::Purchases {
                        cost: dr,
                        payable: cr,
                    }
                };
                shock.apply(
                    ledger,
                    *unit_price,
                    *current_units,
                    *projected_units,
                    *change,
                    *rounding,
                )
            }
            Self::LeaseCapex { lease, basis, .. } => {
                let shock = if *lease {
                    LeaseCapexShock::Lease {
                        asset: dr,
                        liability: cr,
                    }
                } else {
                    LeaseCapexShock::Purchase {
                        asset: dr,
                        funding: cr,
                    }
                };
                shock.apply(ledger, *basis)
            }
            Self::TaxRegime {
                basis,
                regimes,
                current,
                projected,
                ..
            } => {
                let rates = regimes
                    .iter()
                    .map(|(code, r)| {
                        (
                            code.clone(),
                            RegimeRate {
                                rate: r.rate,
                                rounding: r.rounding,
                            },
                        )
                    })
                    .collect();
                let taxes = TaxRegimeMatrix(rates).compare(*basis).map_err(invalid)?;
                let pick = |code: &str| {
                    taxes
                        .get(code)
                        .copied()
                        .ok_or_else(|| invalid("unknown scenario regime"))
                };
                TaxRegimeShock {
                    booked: pick(current)?,
                    projected: pick(projected)?,
                    expense: dr,
                    payable: cr,
                }
                .apply(ledger)
                .map_err(invalid)?;
                return Ok(taxes);
            }
        }
        .map_err(invalid)?;
        Ok(BTreeMap::new())
    }
}

/// Validate the same typed scenario shape advertised at the MCP boundary.
pub fn valid_scenario(value: &Value) -> bool {
    serde_json::from_value::<Scenario>(value.clone()).is_ok()
}

impl Report {
    /// Accounts targeted by proposed entries, including accounts with no sealed movements yet.
    pub fn projection_accounts(&self) -> std::collections::BTreeSet<&AccountId> {
        self.f
            .postings
            .iter()
            .flat_map(|p| [&p.debit, &p.credit])
            .chain(self.f.scenario.iter().flat_map(|s| {
                let (dr, cr) = s.accounts();
                [dr, cr]
            }))
            .collect()
    }
}

/// Check the same effective, postable on-balance account identities in either store.
pub const ACCOUNTS: &str = "SELECT DISTINCT a.id FROM fin_account a
    JOIN fin_account_version v ON v.org_id=a.org_id AND v.account_id=a.id
    WHERE a.org_id=$1 AND a.book_scope IN ($2,'SHARED') AND a.currency=$3
    AND a.opened_on<=$4 AND (a.closed_on IS NULL OR a.closed_on>$4)
    AND v.valid_from<=$4 AND (v.valid_to IS NULL OR v.valid_to>$4)
    AND v.superseded_at IS NULL AND v.is_postable AND v.account_class='balance'";

/// Verify that every requested identity belongs to this org/book before creating zero-balance rows.
pub fn check_accounts(p: &Report, found: i64) -> Result<(), ProblemDetails> {
    if usize::try_from(found).ok() != Some(p.projection_accounts().len()) {
        return Err(invalid("invalid projection account"));
    }
    Ok(())
}

pub(super) fn trial_balance(
    p: &Report,
    accounts: &Accounts,
) -> Result<TrialBalance, ProblemDetails> {
    let currency = p.f.currency;
    let mut rows = BTreeMap::new();
    for ((id, unit), row) in accounts {
        if *unit != Unit::Currency(currency) {
            return Err(invalid("unexpected OSV currency"));
        }
        let opening_minor = row
            .opening
            .dr
            .checked_sub(row.opening.cr)
            .ok_or_else(|| invalid("opening balance overflow"))?;
        rows.insert(
            id.to_string(),
            TrialBalanceRow {
                opening_minor,
                debit_turnover_minor: row.debit,
                credit_turnover_minor: row.credit,
            },
        );
    }
    for id in p.projection_accounts() {
        rows.entry(id.to_string()).or_default();
    }
    Ok(TrialBalance { currency, rows })
}

pub(super) fn close_balances(
    p: &Report,
    base: &TrialBalance,
    booked: &BTreeMap<&AccountId, i128>,
    account: &AccountId,
    after: TrialBalanceRow,
) -> Result<(WireMoney, WireMoney), ProblemDetails> {
    let current = base
        .rows
        .get(account.as_str())
        .copied()
        .unwrap_or_default()
        .closing_minor()
        .map_err(invalid)?;
    let before = if p.f.postings.is_empty() {
        i64::try_from(i128::from(current) - booked.get(account).copied().unwrap_or_default())
            .map_err(invalid)?
    } else {
        current
    };
    Ok((
        WireMoney::new(before, base.currency),
        WireMoney::new(after.closing_minor().map_err(invalid)?, base.currency),
    ))
}

pub(super) fn preview<'a>(
    p: &Report,
    base: &'a TrialBalance,
) -> Result<EphemeralLedgerOverlay<'a>, ProblemDetails> {
    simulate(
        base,
        p.f.postings
            .iter()
            .map(|x| (x.debit.as_str(), x.credit.as_str(), x.amount)),
    )
    .map_err(invalid)
}

pub(super) fn project(
    ctx: &TenantCtx,
    p: &Report,
    snapshot: &Snapshot,
    accounts: Accounts,
    lines: &[ReportLine],
) -> Result<Vec<Value>, ProblemDetails> {
    let base = trial_balance(p, &accounts)?;
    let money = |n| WireMoney::new(n, base.currency);
    let scenario =
        p.f.scenario
            .as_ref()
            .ok_or_else(|| invalid("scenario required"))?;
    let (debit, credit) = scenario.accounts();
    let mut overlay = EphemeralLedgerOverlay::new(&base);
    let taxes = scenario.apply(&mut overlay)?;
    if p.request.view_key == TAX {
        if taxes.is_empty() {
            return Err(invalid("taxRegime scenario required"));
        }
        return Ok(taxes
            .into_iter()
            .map(|(regime, tax)| json!({"regime":regime,"tax":tax}))
            .collect());
    }
    let key = session_key(ctx)?;
    let mut rows = Vec::new();
    for change in overlay.changes() {
        let (account, side) = if change.account == debit.as_str() {
            (debit, LegSide::Debit)
        } else {
            (credit, LegSide::Credit)
        };
        let scope = scope(ctx, &p.f, account, p.f.period);
        let members = lines
            .iter()
            .filter(|l| {
                l.account == *account
                    && l.side == side
                    && (p.f.period.start()..=p.f.period.end()).contains(&l.occurred_on)
            })
            .map(|l| (l, true))
            .collect::<Vec<_>>();
        let uri = DrilldownToken::issue(scope.clone(), snapshot.pinned_watermark, &members, &key)
            .map_err(invalid)?;
        let amount = money(change.after.closing_minor().map_err(invalid)?);
        let slot = NumberSlot::from_trace(amount, uri, &scope, &key).map_err(invalid)?;
        let slots = BTreeMap::from([("projected".into(), slot)]);
        let narrative = VerifiedNarrative::assemble(
            &[
                NarrativePart::Text("Projected balance"),
                NarrativePart::Slot("projected"),
            ],
            &slots,
        )?;
        let parts = narrative
            .parts()
            .iter()
            .map(|part| match part {
                VerifiedPart::Text(text) => json!({"text":text}),
                VerifiedPart::Number(slot) => {
                    json!({"amount":slot.amount,"drilldownUri":slot.drilldown_uri()})
                }
            })
            .collect::<Vec<_>>();
        let before = money(change.before.closing_minor().map_err(invalid)?);
        rows.push(json!({"account":account,"before":before,"after":amount,"narrative":parts}));
    }
    Ok(rows)
}

// Proposed postings have no party. Only change the unassigned leaf, keeping
// receivables and payables expanded. Without any booked rows the projection
// has a signed net balance and no historical normal side.
pub(super) fn project_closing(
    row: &mut aifina_analytics::reports::trial_balance_osv::OsvRow,
    lines: &[&ReportLine],
    (before, after): (WireMoney, WireMoney),
) -> Result<(), ProblemDetails> {
    use aifina_ledger::domain::coa::AccountKind;
    let kind = lines
        .first()
        .map_or(AccountKind::ActivePassive, |line| line.kind);
    let mut leaves = BTreeMap::new();
    for line in lines {
        let n = i128::from(line.bu.minor);
        *leaves.entry(line.party.as_ref()).or_insert(0_i128) +=
            if line.side == LegSide::Debit { n } else { -n };
    }
    *leaves.entry(None).or_default() += i128::from(after.minor) - i128::from(before.minor);
    let (mut dr, mut cr, mut warning) = (0_i128, 0_i128, None);
    for net in leaves.into_values() {
        match kind {
            AccountKind::Active => {
                dr += net;
                if net < 0 {
                    warning = Some("SYS_ACTIVE_RED_SALDO");
                }
            }
            AccountKind::Passive => {
                cr -= net;
                if net > 0 {
                    warning = Some("SYS_PASSIVE_RED_SALDO");
                }
            }
            _ if net >= 0 => dr += net,
            _ => cr -= net,
        }
    }
    row.closing.dr = i64::try_from(dr).map_err(invalid)?;
    row.closing.cr = i64::try_from(cr).map_err(invalid)?;
    row.closing.warning = warning;
    Ok(())
}
