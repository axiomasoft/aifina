//! Shared independent wire and storage expectations for both hosts.
use super::forecast_sources::*;
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PaymentId, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_store_sqlite::engines::bank::forecast::GENERATE;
use aifina_testkit::document_scenario::Call;
use aifina_treasury::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, ForecastInputs,
    free_cash_b0::CashPosition,
    query::{CoverAction, CoverOption},
    tax_piggy_bank::{OutflowKind, ScheduledOutflow},
};
use aifina_treasury::payment_calendar::AccountRestriction;
use serde_json::{Value, json};

pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const JUNE: &str = "2026-06-05";
pub(super) const JULY: &str = "2026-07-01";
pub(super) const DECEMBER: &str = "2026-12-01";

#[derive(Clone, Copy)]
pub(super) struct Case {
    pub day: &'static str,
    pub days: u8,
    digest: &'static str,
}

// SHA-256 of sorted, compact UTF-8 arrays built from the calendar breakpoints below.
pub(super) const EXPECT: [Case; 6] = [
    Case {
        day: JUNE,
        days: 30,
        digest: "53dc834e00c1427ab95cc115ca39d7af37107d807e4eb3af64726c6111c34086",
    },
    Case {
        day: JUNE,
        days: 90,
        digest: "74292c6a9b9fe0ec0ecf698d2e5eb91dfd65d729cc069a44e9b31307cfe44697",
    },
    Case {
        day: JULY,
        days: 30,
        digest: "93e7a5aaedc7eefe558653ad2fb6a36c67ac6b4d359dbdb1b4996fbca44775c1",
    },
    Case {
        day: JULY,
        days: 90,
        digest: "0e37d81bdd31670fa2b1764c02dac24352c3ff499179342b16a6f5a159431b0f",
    },
    Case {
        day: DECEMBER,
        days: 30,
        digest: "ba2bb5d02bf5617936c6b2e44a42823876afbf856c5838c658d0c52627af2006",
    },
    Case {
        day: DECEMBER,
        days: 90,
        digest: "e065ab24ecb3e6df4cd4ef075ac1ff19a596ae4a40ca7cbfd4ceaacd4767c89c",
    },
];

pub(super) fn money(n: i64) -> Value {
    json!({"currency":"RUB","minor":n.to_string()})
}
pub(super) fn quantiles(n: i64) -> Value {
    json!({"p10":money(n),"p50":money(n),"p90":money(n)})
}
fn trace(day: &str, id: &str, reason: &str, n: i64) -> Value {
    json!({"day":day,"sourceId":id,"reason":reason,"contribution":quantiles(n)})
}
impl Case {
    pub(super) fn filters(self) -> Value {
        json!({"asOfDay":self.day,"currency":"RUB","horizonDays":self.days})
    }
    pub(super) fn call(self) -> Call {
        Call::new(
            GENERATE,
            &format!("forecast-{}-{}", self.day, self.days),
            self.filters(),
        )
    }

    fn result(self) -> (&'static str, i64, i64) {
        match self.day {
            JUNE => ("2026-06-29", 65_000_000, -30_000_000),
            JULY => ("2026-07-28", 75_000_000, -44_000_000),
            _ => ("2026-12-30", 65_000_000, -30_000_000),
        }
    }

    fn evidence(self) -> Value {
        let mut rows = vec![
            trace(self.day, CASH, "art76_freeze", 35_000_000),
            trace(self.day, LOCKED, "restricted_account", 0),
            trace(self.day, EARMARKED, "restricted_account", 0),
        ];
        match self.day {
            JUNE => rows.push(trace("2026-06-29", VAT, "ens_reserve", -65_000_000)),
            JULY => rows.extend([
                trace("2026-07-06", SECOND, "ens_reserve", -5_000_000),
                trace("2026-07-15", INJURY, "payroll", -4_000_000),
                trace("2026-07-28", FIRST, "ens_reserve", -70_000_000),
            ]),
            _ => rows.push(trace("2026-12-30", YEAR_END, "ens_reserve", -65_000_000)),
        }
        Value::Array(rows)
    }

    fn expected_series(self) -> Check<Value> {
        let mut rows = Vec::new();
        let start: BusinessDate = self.day.parse()?;
        for i in 1..=self.days {
            let amount = match (self.day, i) {
                (JUNE, 24..) => -30_000_000,
                (DECEMBER, 29..) => -30_000_000,
                (JULY, 27..) => -44_000_000,
                (JULY, 14..) => 26_000_000,
                (JULY, 5..) => 30_000_000,
                _ => 35_000_000,
            };
            let mut row = quantiles(amount);
            row["day"] = json!(start.checked_add_days(i.into())?);
            rows.push(row);
        }
        Ok(Value::Array(rows))
    }

    pub(super) fn view(self, v: &Value, id: &str) -> Check {
        PaymentId::parse(id)?;
        let (gap, reserve, min) = self.result();
        assert_eq!(v["id"], id);
        assert_eq!(v["asOfDay"], self.day);
        assert_eq!(v["currency"], "RUB");
        assert_eq!(v["horizonDays"], self.days);
        assert_eq!(v["freeCashB0"], money(35_000_000));
        assert_eq!(v["ensUpcomingReserve"], money(reserve));
        assert_eq!(v["minBalance"], quantiles(min));
        assert_eq!(v["firstGapDays"], json!([gap, gap, gap]));
        assert_eq!(v["drilldownTrace"], self.evidence());
        assert_eq!(v["gapCoverPlan"], json!([]));
        assert_eq!(v["dailySeries"], self.expected_series()?);
        Ok(())
    }

    pub(super) fn stored(self, raw: &str, trace: &str, plan: &str) -> Check {
        let parsed: Value = serde_json::from_str(raw)?;
        assert_eq!(parsed, self.expected_series()?);
        assert_eq!(trace.as_bytes(), canonicalize_jcs_bytes(&self.evidence())?);
        assert_eq!(plan, "[]");
        assert_eq!(raw.as_bytes(), canonicalize_jcs_bytes(&parsed)?);
        assert_eq!(raw.as_bytes(), self.domain_series()?);
        assert_eq!(jcs_sha256_hex(&parsed)?, self.digest);
        Ok(())
    }

    // The SQL loader currently offers only accelerated collection. Exercise all three
    // options in the domain and verify recommendations never alter the daily balances.
    fn domain_series(self) -> Check<Vec<u8>> {
        let q: CashGapForecastQuery = serde_json::from_value(self.filters())?;
        let org = OrgId::from_parts(1, 0, 1);
        let rub = |n| Money::new(n, CurrencyCode::RUB);
        let gap = self.result().0.parse()?;
        let mut outflows = vec![];
        let debit = |id: &str, day: &str, n, kind| -> Check<ScheduledOutflow> {
            Ok(ScheduledOutflow {
                source_id: id.parse()?,
                due_day: day.parse()?,
                outstanding: rub(n)?,
                kind,
            })
        };
        if self.day == JULY {
            outflows.push(debit(
                SECOND,
                "2026-07-06",
                20_000_000,
                OutflowKind::EnsTax,
            )?);
            outflows.push(debit(
                INJURY,
                "2026-07-15",
                4_000_000,
                OutflowKind::Payroll,
            )?);
            outflows.push(debit(FIRST, "2026-07-28", 70_000_000, OutflowKind::EnsTax)?);
        } else {
            let id = if self.day == JUNE { VAT } else { YEAR_END };
            outflows.push(debit(id, self.result().0, 80_000_000, OutflowKind::EnsTax)?);
        }
        let mut cover_options = Vec::new();
        for (id, action, amount) in [
            (
                "ctr_01J00000000000000000000001",
                CoverAction::RequestCredit,
                50_000_000,
            ),
            (
                "pay_01J00000000000000000000002",
                CoverAction::NegotiateDeferral,
                8_000_000,
            ),
            (
                "inv_01J00000000000000000000003",
                CoverAction::AccelerateCollection,
                7_000_000,
            ),
        ] {
            cover_options.push(CoverOption {
                source_id: id.parse()?,
                action,
                available_day: gap,
                capacity: rub(amount)?,
            });
        }
        let inputs = ForecastInputs {
            org_id: org.clone(),
            as_of_day: q.as_of_day,
            accounts: vec![CashPosition {
                account_id: CASH.parse()?,
                ledger_code: "51".into(),
                fin_cash_scope: true,
                restriction: AccountRestriction::Operating,
                balance: rub(60_000_000)?,
                frozen: rub(25_000_000)?,
            }],
            ens_credit: rub(15_000_000)?,
            outflows,
            receivables: vec![],
            acquiring: Default::default(),
            calendar: Default::default(),
            cover_options,
        };
        let forecast = CashGapForecastEngine::project(&org, &q, &inputs)?;
        let credit = if self.day == JULY {
            29_000_000
        } else {
            15_000_000
        };
        assert_eq!(
            json!(forecast.gap_cover_plan),
            json!([
                {"sourceId":"inv_01J00000000000000000000003","action":"accelerateCollection","amount":money(7_000_000)},
                {"sourceId":"pay_01J00000000000000000000002","action":"negotiateDeferral","amount":money(8_000_000)},
                {"sourceId":"ctr_01J00000000000000000000001","action":"requestCredit","amount":money(credit)}
            ])
        );
        Ok(forecast.daily_series_jcs()?)
    }
}
