use super::*;

#[derive(Deserialize)]
struct Withholding {
    kbk: String,
    base_group: String,
    gross_base: Money,
    net_base: Money,
    calculated: Money,
    withheld: Money,
    credit: Money,
    ens_window: String,
    notification_due: BusinessDate,
    payment_due: BusinessDate,
}
#[derive(Deserialize)]
struct Deduction {
    kbk: String,
    entitlement_month: String,
    base_group: String,
    deduction: Money,
}
/// Calculated before debt offset and committed after its parent tranche exists.
pub struct Cash<'a> {
    source: &'a Source<'a>,
    taxes: Vec<Withholding>,
    deductions: Vec<Deduction>,
    /// Withholding by signed ledger account.
    pub credits: BTreeMap<String, Money>,
    state: BTreeMap<String, i64>,
}

impl Source<'_> {
    /// Evaluate cash YTD for the person, including earlier contracts in the same year.
    pub async fn cash(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
        bases: &BTreeMap<String, Money>,
    ) -> Result<Cash<'_>> {
        self.check()?;
        let person=one(db,"SELECT children_deduction_spec_jcs,tax_residency_kind FROM hr_person WHERE org_id=$1 AND id=$2",
            args![self.org(),self.person()]).await?;
        if person["tax_residency_kind"] != "RESIDENT_RF" {
            return Err(invalid("unsupported payroll residency"));
        }
        let children: Vec<Value> = parse(&person["children_deduction_spec_jcs"])?;
        let date = self.date.to_string();
        let month = &date[..7];
        let mut prior = json!({"period_month":month,"gross_ytd":{},"gross_month":{},"deduction_ytd":{},
            "deduction_month":{},"calculated":{},"credit":{}});
        let rows=db.rows("SELECT metric_key,as_of,raw_decimal,CAST(value_minor AS TEXT) AS amount FROM (
            SELECT metric_key,as_of,raw_decimal,value_minor,ROW_NUMBER() OVER(PARTITION BY metric_key ORDER BY as_of DESC,source_watermark DESC,id DESC) AS seq
            FROM tax_payer_state s WHERE org_id=$1 AND party_id=$2 AND period_year=$3 AND metric_key LIKE 'payroll.cash.%'
            ) latest WHERE seq=1",args![self.org(),self.person(),self.year()]).await?;
        let mut balances = BTreeMap::new();
        for r in rows {
            if field(&r, "raw_decimal")? != self.currency.as_str() {
                return Err(invalid("cash YTD currency mismatch"));
            }
            if r["as_of"] > date {
                return Err(conflict("cash source precedes posted payroll tax"));
            }
            let key = r["metric_key"]
                .strip_prefix("payroll.cash.")
                .ok_or_else(|| invalid("invalid cash metric"))?;
            let (metric, group) = key
                .split_once("::")
                .ok_or_else(|| invalid("invalid cash metric"))?;
            if !prior[metric].is_object() {
                return Err(invalid("unknown cash metric"));
            }
            if !metric.ends_with("_month") || r["as_of"].starts_with(month) {
                let amount = number(&r, "amount")?;
                prior[metric][group] = json!(self.money(amount)?);
                balances.insert(key.to_owned(), amount);
            }
        }
        let taxable: BTreeMap<_, _> = bases
            .iter()
            .filter(|(k, _)| k.as_str() != "EXEMPT")
            .collect();
        let batch = json!({"cash_date":date,"currency":self.currency,"children":children.len(),"cash_bases":taxable,"prior":prior});
        let mut cash = Cash {
            source: self,
            taxes: Vec::new(),
            deductions: Vec::new(),
            credits: Amounts::new(),
            state: BTreeMap::new(),
        };
        for d in self
            .run(db, host, "RU_PAYROLL_CASH_WITHHOLDING", batch)
            .await?
        {
            match d.entry_kind.as_str() {
                "TAX_WITHHELD" => {
                    let t: Withholding = parse(&d.metadata)?;
                    if d.signed(&d.tax_minor)? != t.withheld.minor
                        || d.base_minor != t.net_base.minor.unsigned_abs().to_string()
                    {
                        return Err(invalid("inconsistent withholding delta"));
                    }
                    for (metric, key, delta) in [
                        ("gross_ytd", &t.base_group, t.gross_base),
                        ("gross_month", &t.base_group, t.gross_base),
                        ("calculated", &t.kbk, t.calculated),
                    ] {
                        cash.advance(&mut balances, metric, key, delta, self.currency)?;
                    }
                    if [t.net_base, t.withheld, t.credit]
                        .iter()
                        .any(|m| m.currency != self.currency)
                    {
                        return Err(invalid("cash currency mismatch"));
                    }
                    cash.state
                        .insert(format!("credit::{}", t.kbk), t.credit.minor);
                    increment(&mut cash.credits, &d.account, t.withheld)?;
                    cash.taxes.push(t);
                }
                "PIT_DEDUCTION" => {
                    let t: Deduction = parse(&d.metadata)?;
                    if d.signed(&d.base_minor)? != t.deduction.minor || t.entitlement_month != month
                    {
                        return Err(invalid("inconsistent deduction delta"));
                    }
                    for metric in ["deduction_ytd", "deduction_month"] {
                        cash.advance(
                            &mut balances,
                            metric,
                            &t.base_group,
                            t.deduction,
                            self.currency,
                        )?;
                    }
                    cash.deductions.push(t);
                }
                _ => return Err(invalid("unexpected cash movement")),
            }
        }
        Ok(cash)
    }
}

impl Cash<'_> {
    fn advance(
        &mut self,
        balances: &mut BTreeMap<String, i64>,
        metric: &str,
        group: &str,
        m: Money,
        c: CurrencyCode,
    ) -> Result<()> {
        if m.currency != c {
            return Err(invalid("cash currency mismatch"));
        }
        let key = format!("{metric}::{group}");
        let v = balances.entry(key.clone()).or_default();
        *v = add(*v, m.minor)?;
        self.state.insert(key, *v);
        Ok(())
    }
    /// Append per-budget tax and entitlement movements and their cumulative snapshots.
    pub async fn persist(self, db: &mut impl TaxStorePort) -> Result<()> {
        let s = self.source;
        for t in self.taxes {
            let mut params = s.identity("TAX_WITHHELD", t.withheld.minor)?;
            params.extend(args![
                t.kbk,
                s.date.to_string(),
                t.gross_base.minor,
                t.net_base.minor,
                t.calculated.minor,
                t.withheld.minor,
                t.credit.minor,
                t.ens_window,
                t.notification_due.to_string(),
                t.payment_due.to_string()
            ]);
            db.execute("INSERT INTO pay_ndfl_ledger(org_id,id,person_id,direction_id,source_id,movement_kind,currency,pack_sha256,delta_minor,
                kbk,cash_date,gross_base_minor,net_base_minor,calculated_minor,withheld_minor,credit_minor,ens_window,notification_due,payment_due)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",params).await?;
        }
        for t in self.deductions {
            let mut params = s.identity("PIT_DEDUCTION", t.deduction.minor)?;
            params.extend(args![
                t.kbk,
                s.date.to_string(),
                t.entitlement_month,
                t.base_group
            ]);
            db.execute("INSERT INTO pay_pit_deduction_ledger(org_id,id,person_id,direction_id,source_id,movement_kind,currency,pack_sha256,delta_minor,
                kbk,cash_date,entitlement_month,base_group) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",params).await?;
        }
        for (key, n) in self.state {
            s.snapshot(db, &format!("payroll.cash.{key}"), n).await?;
        }
        Ok(())
    }
}
