use super::*;

fn eligible(p: &Policy, profile: &JObj, month: &str) -> Result<bool, PackErr> {
    let list = req_str(p.row, "okved_prefixes")?;
    if req_str(p.row, "okved_list_ref")?.is_empty()
        || month < req_str(p.row, "valid_from_month")?
        || month > req_str(p.row, "valid_through_month")?
    {
        return Err(PackErr::invalid(
            "missing applicable employer activity list",
        ));
    }
    if !req_bool(profile, "is_sme")? {
        return Ok(false);
    }
    let code = req_str(profile, "primary_okved")?;
    let digits = code.as_bytes();
    if !(2..=8).contains(&digits.len())
        || !digits.iter().enumerate().all(|(i, c)| {
            if matches!(i, 2 | 5) {
                *c == b'.'
            } else {
                c.is_ascii_digit()
            }
        })
        || code.ends_with('.')
    {
        return Err(PackErr::invalid("invalid primary activity code"));
    }
    if !list
        .split(',')
        .any(|prefix| !prefix.is_empty() && code.starts_with(prefix))
    {
        return Ok(false);
    }
    let total = p.amount(profile, "total_income")?;
    let qualified = p.amount(profile, "profile_income")?;
    if !req_bool(profile, "share_verified")? || total <= 0 || !(0..=total).contains(&qualified) {
        return Err(PackErr::invalid("verified employer income share required"));
    }
    Ok(i128::from(qualified) * 10_000
        >= i128::from(total) * i128::from(attr_i64(p.row, "minimum_share_bps")?))
}

pub(crate) fn run(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let value = parse_json(snapshot)?;
    let batch = as_obj(&value, "contribution snapshot")?;
    let month = req_str(batch, "for_period_month")?;
    let (year, _, _) = parse_iso_date(&format!("{month}-01"))?;
    let p = Policy::load(batch, &month[..4])?;
    let prior = req_obj(batch, "prior")?;
    let ytd = p.amount(prior, "base_ytd")?;
    let deficit = p.amount(prior, "deficit")?;
    if req_i64(prior, "year")? != year || ytd < 0 || deficit < 0 {
        return Err(PackErr::invalid("invalid contribution year or carry"));
    }
    let profile = req_obj(batch, "employer_profile")?;
    let sme = eligible(&p, profile, month)?;
    let mut taxable = -i128::from(deficit);
    let mut insured = 0i128;
    let org = req_str(batch, "org_id")?;
    let person = req_str(batch, "person_id")?;
    for earnings in req_arr(batch, "earnings")? {
        let row = as_obj(earnings, "contract earnings")?;
        if req_str(row, "org_id")? != org
            || req_str(row, "person_id")? != person
            || req_str(row, "for_period_month")? != month
        {
            return Err(PackErr::invalid("contribution scope mismatch"));
        }
        taxable = taxable
            .checked_add(i128::from(p.amount(row, "taxable")?))
            .ok_or_else(|| PackErr::invalid("taxable earnings overflow"))?;
        let injury = p.amount(row, "injury_earnings")?;
        if !req_bool(row, "is_gph")? || req_bool(row, "gph_trauma_insured")? {
            insured = insured
                .checked_add(i128::from(injury))
                .ok_or_else(|| PackErr::invalid("insured earnings overflow"))?;
        }
    }
    let taxable = checked_gl_i64(taxable, "monthly contribution base")?;
    let carry = (-taxable).max(0);
    let base = taxable.max(0);
    let amounts = encoded(p.tariffs, "amounts")?;
    let amounts = as_obj(&amounts, "contribution thresholds")?;
    let limit = p.amount(amounts, "epbUnifiedMinor")?;
    let threshold = p.amount(amounts, "smeSlice15MrotMinor")?;
    if limit <= 0 || threshold <= 0 {
        return Err(PackErr::invalid("invalid contribution limits"));
    }
    let remaining = (limit - ytd).max(0);
    let low = if sme { base.min(threshold) } else { base };
    let high = base - low;
    let low_in = low.min(remaining);
    let high_in = high.min(remaining - low_in);
    let rates = encoded(p.tariffs, "rates")?;
    let rates = as_obj(&rates, "contribution rates")?;
    let mut out = Vec::new();
    let mut unified = 0i128;
    for (bucket, base, tariff) in [
        ("01-in", low_in, "general"),
        ("01-over", low - low_in, "general_above_limit"),
        ("32-in", high_in, "eligible_sme_above_monthly_slice"),
        (
            "32-over",
            high - high_in,
            "eligible_sme_above_monthly_slice",
        ),
    ] {
        let amount = rate(base, req_obj(rates, tariff)?, RoundingMode::HalfUp)?;
        unified += i128::from(amount);
        out.push(make_delta(
            "CONTRIBUTION",
            base,
            amount,
            req_str(p.row, "unified_account")?,
            None,
            jcs_obj(&[
                ("bucket", string(bucket)),
                ("for_period_month", string(month)),
                ("deficit", p.money(carry)),
                ("base", p.money(base)),
                ("amount", p.money(amount)),
                ("eligible_sme", JVal::Bool(sme)),
            ]),
        ));
    }
    checked_gl_i64(unified, "unified contribution")?;
    checked_gl_i64(i128::from(ytd) + i128::from(base), "contribution YTD")?;
    let injury_base = checked_gl_i64(insured.max(0), "injury base")?;
    let num = req_i64(profile, "injury_rate_num")?;
    let den = req_i64(profile, "injury_rate_den")?;
    let rounding = parse_rounding_mode(req_str(p.row, "injury_rounding")?)?;
    if rounding != RoundingMode::HalfUp || !(0..=den).contains(&num) {
        return Err(PackErr::invalid("invalid injury tariff"));
    }
    let injury = mul_div(injury_base, num, den, rounding, "injury contribution")?;
    out.push(make_delta(
        "INJURY_CONTRIBUTION",
        injury_base,
        injury,
        req_str(p.row, "injury_account")?,
        None,
        jcs_obj(&[
            ("bucket", string("injury")),
            ("for_period_month", string(month)),
            ("base", p.money(injury_base)),
            ("amount", p.money(injury)),
        ]),
    ));
    Ok(out)
}
