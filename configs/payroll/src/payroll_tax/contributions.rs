use super::*;

/// Dated employer evidence and injury tariff from the organization's statutory policy.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributionPolicy {
    employer_profile: EmployerProfile,
    injury: aifina_core::RationalRate,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all(deserialize = "camelCase", serialize = "snake_case"))]
struct EmployerProfile {
    is_sme: bool,
    primary_okved: Option<String>,
    share_verified: Option<bool>,
    total_income: Option<Money>,
    profile_income: Option<Money>,
}

const BUCKETS: [&str; 5] = ["01-in", "01-over", "32-in", "32-over", "injury"];
#[derive(Deserialize)]
struct Target {
    bucket: String,
    deficit: Option<Money>,
    base: Money,
    amount: Money,
}

impl Source<'_> {
    /// Settle the economic month's cumulative targets and return signed changes per GL account.
    pub async fn contributions(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
        policy: &ContributionPolicy,
    ) -> Result<BTreeMap<String, Money>> {
        self.check()?;
        let date = self.date.to_string();
        let month = &date[..7];
        let previous=db.rows("SELECT metric_key,as_of,raw_decimal,CAST(value_minor AS TEXT) AS amount FROM tax_payer_state
            WHERE org_id=$1 AND party_id=$2 AND period_year=$3 AND metric_key IN ('payroll.contrib.base','payroll.contrib.deficit')
            ORDER BY as_of DESC,source_watermark DESC,id DESC",args![self.org(),self.person(),self.year()]).await?;
        if previous.first().is_some_and(|r| r["as_of"] > date) {
            return Err(conflict("later contribution month already settled"));
        }
        if previous
            .iter()
            .any(|r| r.get("raw_decimal").map(String::as_str) != Some(self.currency.as_str()))
        {
            return Err(invalid("contribution YTD currency mismatch"));
        }
        let opening = |key: &str| {
            previous
                .iter()
                .find(|r| r["metric_key"] == key && r["as_of"].as_str() < month)
                .map(|r| number(r, "amount"))
                .transpose()
                .map(|n| n.unwrap_or(0))
        };
        let ytd = opening("payroll.contrib.base")?;
        let deficit = opening("payroll.contrib.deficit")?;
        let through = previous
            .iter()
            .find(|r| r["metric_key"] == "payroll.contrib.base" && r["as_of"].as_str() < month)
            .map_or("", |r| &r["as_of"][..7]);
        let gaps=db.rows("SELECT r.id FROM pay_calc_register r JOIN hr_employment e
            ON e.org_id=r.org_id AND e.id=r.employment_id AND e.person_id=r.person_id
            WHERE r.org_id=$1 AND r.person_id=$2 AND r.for_period_month>=$3 AND r.for_period_month>$4 AND r.for_period_month<$5
            AND r.amount_minor<>0 AND NOT r.is_superseded AND r.component_class<>'DEDUCTION'
            AND e.employment_kind<>'NPD_SELF_EMPLOYED' AND r.pit_base_group NOT IN ('EXEMPT','RES_DIV_2STEP') LIMIT 1",
            args![self.org(),self.person(),format!("{}-01",self.year()),through,month]).await?;
        if !gaps.is_empty() {
            return Err(invalid("missing prior monthly contribution settlement"));
        }
        let rows=db.rows("SELECT e.employment_kind,
            (SELECT CASE WHEN f.gph_trauma_insured THEN '1' ELSE '0' END FROM hr_efs1_outbox f
                WHERE f.org_id=e.org_id AND f.employment_id=e.id AND f.event_code='GPH_START' AND f.event_date<=r.for_end_date
                ORDER BY f.event_date DESC,f.id DESC LIMIT 1) AS insured,
            r.direction_id,e.direction_id AS contract_direction,j.functional_currency,
            CAST(r.amount_minor AS TEXT) AS amount,r.posted_entry_id FROM pay_calc_register r
            JOIN hr_employment e ON e.org_id=r.org_id AND e.id=r.employment_id AND e.person_id=r.person_id
            LEFT JOIN fin_journal_entry j ON j.org_id=r.org_id AND j.id=r.posted_entry_id
            WHERE r.org_id=$1 AND r.person_id=$2 AND r.for_period_month=$3 AND NOT r.is_superseded
              AND r.component_class<>'DEDUCTION' AND e.employment_kind<>'NPD_SELF_EMPLOYED'
              AND r.pit_base_group NOT IN ('EXEMPT','RES_DIV_2STEP') AND r.component_code<>'sickness_code'
              AND NOT EXISTS (SELECT 1 FROM pay_calc_register sick WHERE sick.org_id=r.org_id
                 AND sick.posted_entry_id=r.posted_entry_id AND sick.component_code='sickness_code')",args![self.org(),self.person(),month]).await?;
        let mut earnings = Vec::new();
        for r in rows {
            if r.get("direction_id")
                .is_some_and(|d| d != &r["contract_direction"])
                || r.contains_key("posted_entry_id")
                    && r.get("functional_currency").map(String::as_str)
                        != Some(self.currency.as_str())
            {
                return Err(invalid("inconsistent contract direction or currency"));
            }
            let gph = r["employment_kind"] == "GPH_SERVICE";
            let insured = gph && field(&r, "insured")? == "1";
            let n = self.money(number(&r, "amount")?)?;
            earnings.push(
                json!({"org_id":self.org(),"person_id":self.person(),"for_period_month":month,
                "taxable":n,"injury_earnings":n,"is_gph":gph,"gph_trauma_insured":insured}),
            );
        }
        let mut profile = serde_json::to_value(&policy.employer_profile).map_err(invalid)?;
        profile["injury_rate_num"] = json!(policy.injury.num());
        profile["injury_rate_den"] = json!(policy.injury.den());
        let batch = json!({"currency":self.currency,"org_id":self.org(),"person_id":self.person(),"for_period_month":month,
            "prior":{"year":self.year(),"base_ytd":self.money(ytd)?,"deficit":self.money(deficit)?},"earnings":earnings,
            "employer_profile":profile});
        let targets = self
            .run(db, host, "RU_PAYROLL_MONTHLY_CONTRIBUTIONS", batch)
            .await?;
        let prior=db.rows("SELECT bucket,CAST(SUM(base_01_in_minor+base_01_over_minor+base_32_in_minor+base_32_over_minor+injury_base_minor) AS TEXT) AS base,
            CAST(SUM(delta_minor) AS TEXT) AS amount,CAST(SUM(deficit_minor) AS TEXT) AS deficit,currency
            FROM pay_contrib_rsv_buckets_ledger WHERE org_id=$1 AND person_id=$2 AND is_sensitive AND for_period_month=$3 GROUP BY bucket,currency",
            args![self.org(),self.person(),month]).await?;
        if prior
            .iter()
            .any(|r| r["currency"] != self.currency.as_str())
        {
            return Err(invalid("contribution currency mismatch"));
        }
        let mut credits = Amounts::new();
        let mut total = ytd;
        let mut carry = None;
        let mut seen = [false; 5];
        for d in targets {
            let t: Target = parse(&d.metadata)?;
            let i = BUCKETS
                .iter()
                .position(|&b| b == t.bucket)
                .ok_or_else(|| invalid("unknown contribution bucket"))?;
            if std::mem::replace(&mut seen[i], true)
                || d.entry_kind
                    != if i == 4 {
                        "INJURY_CONTRIBUTION"
                    } else {
                        "CONTRIBUTION"
                    }
                || t.base.currency != self.currency
                || t.amount.currency != self.currency
                || d.signed(&d.base_minor)? != t.base.minor
                || d.signed(&d.tax_minor)? != t.amount.minor
            {
                return Err(invalid("invalid contribution target"));
            }
            let old = prior.iter().find(|r| r["bucket"] == t.bucket);
            let change = |key: &str, n: i64| {
                n.checked_sub(old.map(|r| number(r, key)).transpose()?.unwrap_or(0))
                    .ok_or_else(|| invalid("contribution movement overflow"))
            };
            let base = change("base", t.base.minor)?;
            let amount = change("amount", t.amount.minor)?;
            let mut shortfall = 0;
            if i < 4 {
                total = add(total, t.base.minor)?;
                let target = t
                    .deficit
                    .filter(|m| m.currency == self.currency)
                    .ok_or_else(|| invalid("missing deficit"))?
                    .minor;
                if carry.replace(target).is_some_and(|n| n != target) {
                    return Err(invalid("inconsistent contribution deficit"));
                }
                if i == 0 {
                    shortfall = change("deficit", target)?;
                }
            }
            if (base, amount, shortfall) == (0, 0, 0) {
                continue;
            }
            let mut bases = [0; 5];
            let mut amounts = [0; 5];
            bases[i] = base;
            amounts[i] = amount;
            let mut params = self.identity(&d.entry_kind, amount)?;
            params.extend(args![
                month, t.bucket, bases[0], bases[1], bases[2], bases[3], amounts[0], amounts[1],
                amounts[2], amounts[3], bases[4], amounts[4], shortfall
            ]);
            db.execute("INSERT INTO pay_contrib_rsv_buckets_ledger(org_id,id,person_id,direction_id,source_id,movement_kind,currency,pack_sha256,delta_minor,
                for_period_month,bucket,base_01_in_minor,base_01_over_minor,base_32_in_minor,base_32_over_minor,amount_01_in_minor,
                amount_01_over_minor,amount_32_in_minor,amount_32_over_minor,injury_base_minor,injury_minor,deficit_minor)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22)",params).await?;
            increment(&mut credits, &d.account, self.money(amount)?)?;
        }
        if seen.contains(&false) {
            return Err(invalid("incomplete contribution targets"));
        }
        for (key, n) in [
            ("payroll.contrib.base", total),
            (
                "payroll.contrib.deficit",
                carry.ok_or_else(|| invalid("missing deficit"))?,
            ),
        ] {
            if previous
                .iter()
                .find(|r| r["as_of"] == date && r["metric_key"] == key)
                .map(|r| number(r, "amount"))
                .transpose()?
                != Some(n)
            {
                self.snapshot(db, key, n).await?;
            }
        }
        Ok(credits)
    }
}
