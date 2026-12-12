use super::*;
use aifina_core::WireMoney;
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub(super) struct Balance {
    #[serde(rename = "Tp")]
    kind: Kind,
    #[serde(rename = "Amt")]
    amount: Option<Amount>,
    #[serde(rename = "CdtDbtInd")]
    direction: Option<String>,
    #[serde(rename = "Dt")]
    date: Option<Choice<Booking>>,
}
#[derive(Deserialize)]
struct Kind {
    #[serde(rename = "CdOrPrtry")]
    choice: Code,
}
#[derive(Deserialize)]
struct Code {
    #[serde(rename = "Cd")]
    code: Option<String>,
}

/// One account's entries and complete booked balance pairs by local business day.
#[derive(Debug)]
pub struct CamtStatement {
    /// Movements in source order.
    pub batch: RawBankStatementBatch,
    /// Signed opening and closing amounts.
    pub daily_balances: BTreeMap<BusinessDate, [WireMoney; 2]>,
    /// Currency declared or observed for this account.
    pub currency: Option<CurrencyCode>,
}

#[derive(Default)]
struct Evidence {
    currency: Option<CurrencyCode>,
    pairs: BTreeMap<BusinessDate, [Option<WireMoney>; 2]>,
    entries: Vec<RawBankStatementEntry>,
}
impl Evidence {
    fn observe(&mut self, ccy: CurrencyCode) -> Result<(), XmlXsdError> {
        if self.currency.replace(ccy).is_some_and(|c| c != ccy) {
            return Err(invalid("inconsistent account currency"));
        }
        Ok(())
    }
}

/// Read booked balances across statement fragments for the same account.
pub fn parse_camt_with_balances(
    raw: &[u8],
    period: DateRange,
    exponent: impl Fn(CurrencyCode) -> Option<u8>,
) -> Result<Vec<CamtStatement>, XmlXsdError> {
    let mut grouped = BTreeMap::<String, Evidence>::new();
    for account in read_accounts(raw)? {
        let account20 = match account.account.id.value {
            IdChoice::Iban(id) | IdChoice::Othr { id } => id,
        };
        if account20.trim().is_empty() {
            return Err(invalid("empty account"));
        }
        let data = grouped.entry(account20).or_default();
        if let Some(ccy) = account.account.currency {
            data.observe(ccy)?;
        }
        for entry in account.entries {
            let entry = entry.normalize(&exponent)?;
            if entry.booking_date < period.start() || entry.booking_date > period.end() {
                return Err(invalid("booking outside import period"));
            }
            data.observe(entry.amount.currency)?;
            data.entries.push(entry);
        }
        for bal in account.balances {
            let index = match bal.kind.choice.code.as_deref() {
                Some("OPBD") => 0,
                Some("CLBD") => 1,
                _ => continue,
            };
            let day = bal
                .date
                .ok_or_else(|| invalid("missing balance date"))?
                .value
                .day()?;
            if day < period.start() || day > period.end() {
                return Err(invalid("balance outside import period"));
            }
            let amount = bal
                .amount
                .ok_or_else(|| invalid("missing balance amount"))?
                .money(&exponent)?;
            data.observe(amount.currency)?;
            let signed = match bal.direction.as_deref() {
                Some("CRDT") => amount.minor,
                Some("DBIT") => -amount.minor,
                _ => return Err(invalid("invalid balance sign")),
            };
            if data.pairs.entry(day).or_default()[index]
                .replace(WireMoney::new(signed, amount.currency))
                .is_some()
            {
                return Err(invalid("duplicate booked balance"));
            }
        }
    }
    grouped
        .into_iter()
        .map(|(account20, data)| {
            let mut daily_balances = BTreeMap::<BusinessDate, [WireMoney; 2]>::new();
            for (day, pair) in data.pairs {
                let [Some(open), Some(close)] = pair else {
                    return Err(invalid("incomplete booked balance"));
                };
                if let Some((&previous, [_, last])) = daily_balances.last_key_value()
                    && BusinessDate::checked_add_days(previous, 1).map_err(invalid)? == day
                    && *last != open
                {
                    return Err(invalid("discontinuous booked balances"));
                }
                daily_balances.insert(day, [open, close]);
            }
            Ok(CamtStatement {
                batch: RawBankStatementBatch {
                    account20,
                    period,
                    entries: data.entries,
                },
                daily_balances,
                currency: data.currency,
            })
        })
        .collect()
}
