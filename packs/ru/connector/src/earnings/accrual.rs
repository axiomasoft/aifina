//! Assemble a posting from a posted personnel order or a gateway-certified absence.
use super::{active, history, tariff};
use aifina_config_payroll::application::earnings::{
    EarningsPlan, Event, ReserveBasis, SickCase, Snapshot, WorkingYear, calculate,
};
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, Money, PrefixedUlid, ProblemDetails, RationalRate,
    TenantCtx,
};
use aifina_ports::ports::payroll::{HrEmploymentRecord, SensitivePayrollPosting};
use aifina_tax::{domain::pack::PackData, ports::TaxStorePort};
use serde::Deserialize;
use std::collections::BTreeMap;

pub(super) type Result<T> = std::result::Result<T, ProblemDetails>;
pub(super) fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.invalid_earnings", e.to_string()).with_status(422)
}
type Row = BTreeMap<String, String>;
fn number(row: &Row, key: &str) -> Result<i64> {
    row[key].parse().map_err(invalid)
}
fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or_else(|| invalid("payroll balance overflow"))
}

/// Confirmed order details; monetary history and ledger balances are loaded by the writer.
#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Order {
    /// Calendar days payable under the vacation order.
    Vacation {
        /// Paid days excluding holidays.
        days: u16,
        /// Effective working-year terms.
        year: Year,
    },
    /// Termination settlement.
    Compensation {
        /// Effective working-year terms and net settlement.
        year: Year,
    },
    /// Scheduled work lost to travel.
    Travel {
        /// Payable work units.
        units: u32,
    },
    /// Dismissal schedule in the order.
    Severance {
        /// Work units for the period.
        period_units: u32,
        /// Scheduled work units in the dismissal year.
        annual_units: u32,
    },
}
/// Personnel facts in the approved order.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Year {
    start: BusinessDate,
    annual_days: u16,
    exclusions: (u16, u16),
    settlement: Option<(String, Money, Money)>,
}
/// Authenticated event and allocation evidence for the historical register.
#[derive(Deserialize)]
pub struct PersonnelOrder {
    #[serde(flatten)]
    order: Order,
    #[serde(default)]
    allocations: BTreeMap<String, history::Allocation>,
}
/// Accepted source of this calculation.
pub enum Origin {
    /// Approved personnel order read inside the transaction.
    Order(PersonnelOrder),
    /// Authenticated notification of the certificate's transition to certified.
    Certificate(SickCase),
}
/// Inputs bound to one tenant, employee, economic period and source.
pub struct Accrual<'a> {
    /// Source and owner.
    pub source: &'a PrefixedUlid,
    /// Verified employee.
    pub employment: &'a HrEmploymentRecord,
    /// Economic interval on the order or certificate.
    pub period: DateRange,
    /// Currency of the organization.
    pub currency: CurrencyCode,
    /// Transaction timestamp for policy resolution.
    pub now: i64,
}
/// Ordered journals (gross pay first), plus the calculated register and leave effects.
pub struct Posting {
    /// Payroll effects.
    pub earnings: EarningsPlan,
    /// Positive journals; each entry is sealed by the existing sensitive posting pipeline.
    pub journals: Vec<SensitivePayrollPosting>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    payroll_accounts: BTreeMap<String, BTreeMap<String, Account>>,
    payroll_contributions: Option<Contributions>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    code: String,
    article_id: Option<PrefixedUlid>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Contributions {
    tariff: String,
    injury: RationalRate,
    tax: Option<(Money, RationalRate, Money)>,
}

impl Accrual<'_> {
    async fn working_year(
        &self,
        db: &mut impl TaxStorePort,
        org: &str,
        year: Year,
    ) -> Result<(WorkingYear, i64)> {
        if year.start < self.employment.hired_on || year.annual_days == 0 {
            return Err(invalid("invalid working year terms"));
        }
        let rows=db.rows("SELECT year_start,CAST(SUM(earned_days_milli) AS TEXT) AS earned,CAST(SUM(used_days_milli) AS TEXT) AS used
        FROM hr_leave_working_year_ledger WHERE org_id=$1 AND employment_id=$2 AND direction_id=$3 GROUP BY year_start",
        vec![org.into(),self.employment.id.as_str().into(),self.employment.direction_id.as_str().into()]).await?;
        let (mut carry, mut credited, mut used) = (0, 0, 0);
        for row in rows {
            let start: BusinessDate = row["year_start"].parse().map_err(invalid)?;
            let earned = number(&row, "earned")?;
            let spent = number(&row, "used")?;
            if start > year.start {
                return Err(invalid("working year precedes recorded leave"));
            }
            if start == year.start {
                (credited, used) = (earned, spent);
            } else {
                carry = add(
                    carry,
                    earned
                        .checked_sub(spent)
                        .ok_or_else(|| invalid("leave overflow"))?,
                )?;
            }
        }
        let balance = add(credited, carry)?
            .checked_sub(used)
            .ok_or_else(|| invalid("leave overflow"))?;
        Ok((
            WorkingYear {
                start: year.start,
                exclusions: year.exclusions,
                annual_days: year.annual_days,
                balances: (carry, used),
                credited_milli: credited,
                settlement: year.settlement,
            },
            balance,
        ))
    }

    /// Build the signed-pack calculation and the corresponding account movements.
    pub async fn plan(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        origin: Origin,
    ) -> Result<Posting> {
        let org = ctx.org_id.as_str();
        let emp = self.employment;
        let c = self.currency;
        let date = self.period.start();
        let (data, digest) = active(db, ctx, emp, c).await?;
        let mut allocations = BTreeMap::new();
        let mut available_days = 0;
        let event = match origin {
            Origin::Certificate(case) => Event::Sickness(case),
            Origin::Order(order) => {
                allocations = order.allocations;
                match order.order {
                    Order::Vacation { year, days } => {
                        let (year, balance) = self.working_year(db, org, year).await?;
                        available_days = balance;
                        Event::Vacation(days, year)
                    }
                    Order::Compensation { year } => {
                        let (year, balance) = self.working_year(db, org, year).await?;
                        available_days = balance;
                        Event::Compensation(year)
                    }
                    Order::Travel { units } => Event::Travel(units),
                    Order::Severance {
                        period_units,
                        annual_units,
                    } => Event::Severance(period_units, annual_units),
                }
            }
        };
        let months =
            history::months(db, org, emp, date, c, &data.catalog_attrs, &allocations).await?;
        let snapshot = Snapshot {
            source: (self.source, None),
            employment: emp,
            period: self.period,
            currency: c,
            months: &months,
            event,
            reserve: None,
        };
        let mut earnings = calculate(&snapshot, &data.catalog_attrs, digest)?;
        if earnings.rows.is_empty() && earnings.leave.is_none() {
            return Ok(Posting {
                earnings,
                journals: Vec::new(),
            });
        }
        let policy = db
            .rows(
                "SELECT policy_jcs FROM fin_statutory_policy_version
             WHERE org_id=$1 AND valid_from<=$2 AND recorded_at<=$3
             ORDER BY valid_from DESC, recorded_at DESC, id DESC LIMIT 1",
                vec![org.into(), date.to_string().into(), self.now.into()],
            )
            .await?;
        let policy: Policy = serde_json::from_str(
            &policy
                .first()
                .ok_or_else(|| invalid("missing posting policy"))?["policy_jcs"],
        )
        .map_err(invalid)?;
        let gross = earnings.amounts.1;
        let (mut current, insurance, injury) = self
            .contributions_and_reserve(
                db,
                org,
                &data,
                policy.payroll_contributions,
                available_days,
                &mut earnings,
            )
            .await?;
        let mut journals = Vec::new();
        let account = |role: &str| {
            policy
                .payroll_accounts
                .get("RSBU")
                .and_then(|r| r.get(role))
                .ok_or_else(|| invalid(format!("missing payroll role {role}")))
        };
        for (role, amount) in [
            ("payable", gross.minor),
            ("insurance", insurance),
            ("injury", injury),
        ] {
            let covered = amount.min(current);
            current -= covered;
            for (dr, value) in [("vacation_reserve", covered), ("expense", amount - covered)] {
                if value == 0 {
                    continue;
                }
                let debit = account(dr)?;
                journals.push(SensitivePayrollPosting {
                    occurred_on: date,
                    currency: c,
                    debit_account_code: debit.code.clone(),
                    credit_account_code: account(role)?.code.clone(),
                    amount_minor: value,
                    direction_id: Some(emp.direction_id.clone()),
                    article_id: debit.article_id.clone(),
                    party_id: None,
                    contract_id: None,
                    description: format!("Payroll accrual {}", self.source),
                });
            }
        }
        Ok(Posting { earnings, journals })
    }
    async fn contributions_and_reserve(
        &self,
        db: &mut impl TaxStorePort,
        org: &str,
        data: &PackData,
        config: Option<Contributions>,
        available_days: i64,
        earnings: &mut EarningsPlan,
    ) -> Result<(i64, i64, i64)> {
        let c = self.currency;
        let date = self.period.start();
        let emp = self.employment;
        let gross = earnings.amounts.1;
        let money = |v| Money::new(v, c).map_err(invalid);
        let mut current = 0;

        if earnings.leave.is_none() && earnings.contribution_bases.0.minor == 0 {
            return Ok((0, 0, 0));
        }
        let cfg = config.ok_or_else(|| invalid("missing contribution policy"))?;
        let month = date.to_string()[..7].to_owned();
        let rows = db
            .rows(
                include_str!("contribution_base.sql"),
                vec![
                    org.into(),
                    emp.id.as_str().into(),
                    emp.direction_id.as_str().into(),
                    format!("{}-01", date.inner().year()).into(),
                    month.as_str().into(),
                ],
            )
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| invalid("missing contribution base"))?;
        let ytd = money(number(row, "ytd")?)?;
        let schedule = tariff::resolve(data, date, &cfg.tariff, ytd, number(row, "mtd")?)?;
        let mut basis = ReserveBasis {
            remaining_milli: 0,
            ytd,
            bands: schedule.bands,
            rates: (schedule.tail, cfg.injury),
            tax: cfg.tax,
            current: (money(0)?, money(0)?),
        };
        let (insurance, injury) =
            basis.contributions(earnings.contribution_bases.0, schedule.rounding)?;
        if let Some(leave) = &earnings.leave {
            let prior = db
                .rows(
                    include_str!("available_reserve.sql"),
                    vec![
                        org.into(),
                        emp.id.as_str().into(),
                        emp.direction_id.as_str().into(),
                        month.as_str().into(),
                    ],
                )
                .await?;
            let mut nu = 0;
            if let Some(row) = prior.first() {
                if row["currency"] != c.as_str() || row["period_month"] > month {
                    return Err(invalid("reserve outside posting period or currency"));
                }
                current = number(row, "bu")?;
                nu = number(row, "nu")?;
                if current < 0 || nu < 0 {
                    return Err(invalid("negative available reserve"));
                }
            }
            let expense = add(add(gross.minor, insurance)?, injury)?;
            basis.current = (
                money((current - expense).max(0))?,
                money((nu - expense).max(0))?,
            );
            basis.remaining_milli = add(available_days, leave.earned_milli)?
                .checked_sub(leave.used_milli)
                .ok_or_else(|| invalid("leave overflow"))?
                .max(0);
            basis.ytd = money(add(basis.ytd.minor, gross.minor)?)?;
            earnings.reserve = Some(basis.targets(earnings.amounts.0, earnings.rounding)?);
        }
        Ok((current, insurance, injury))
    }
}
