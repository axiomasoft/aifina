use super::*;

fn day_period(offset: u16) -> Result<(i32, i32), String> {
    let clamped = i32::from(offset).clamp(0, 391);
    let d = Date::constant(2025, 12, 20)
        .checked_add(clamped.days())
        .map_err(|e| e.to_string())?;
    Ok((clamped, i32::from(d.year()) * 100 + i32::from(d.month())))
}

fn pct(total: i64, bp: u16) -> Result<i64, String> {
    if bp >= 10_000 {
        return Ok(total);
    }
    let q = div_rounded(
        i128::from(total) * i128::from(bp),
        10_000,
        RoundingMode::HalfUp,
    )
    .map_err(|e| e.to_string())?;
    Ok(i64::try_from(q).unwrap_or(total).clamp(1, total))
}

pub(super) fn apply_op(s: &mut TraceState, op: &AccountingOp, step: usize) -> Result<(), String> {
    match *op {
        AccountingOp::PostBalancedEntry(o, b, c, d, amt, slot) => {
            let (org, dp) = (format!("org_{o}"), day_period(d)?);
            let ik = (org.clone(), format!("idem_{slot}"));
            if s.is_closed(&org, dp.0) || s.oracle.idem_results.contains_key(&ik) {
                return Ok(());
            }
            let (book, cur) = (
                BOOKS[usize::from(b) % 3].to_owned(),
                CURRENCIES[usize::from(c) % 5].0,
            );
            s.books.insert(book.clone());
            s.curs.insert(cur);
            if !s.oracle.doc_numbers.insert((
                org.clone(),
                "JRN".into(),
                dp.1 / 100,
                format!("D-{step:06}"),
            )) {
                s.oracle.duplicate_doc_number_events += 1;
            }
            let eid = s.post(
                org.clone(),
                book.clone(),
                dp,
                cur,
                ("62.01", "90.01"),
                amt,
                false,
            );
            s.oracle.idem_results.insert(
                ik,
                (*blake3::hash(&amt.to_le_bytes()).as_bytes(), eid.clone()),
            );
            *s.oracle
                .tax_threshold_income
                .entry(org.clone())
                .or_default() += amt;
            s.last_entry.insert(org, (eid, amt, cur, book, dp.0, dp.1));
        }
        AccountingOp::AdvanceReceipt(o, ci, c, d, amt) => {
            let (org, dp) = (format!("org_{o}"), day_period(d)?);
            if s.is_closed(&org, dp.0) {
                return Ok(());
            }
            let cur = CURRENCIES[usize::from(c) % 5].0;
            s.curs.insert(cur);
            let vat = ShadowOracle::calc_tax(
                amt,
                RationalRate::new(20, 120).map_err(|e| e.to_string())?,
                RoundingMode::HalfUp,
            )?;
            let cid = format!("cnt_{ci}");
            let adv = s
                .open_adv
                .entry((org.clone(), cid.clone(), cur))
                .or_default();
            adv.0 += amt;
            adv.1 += vat;
            *s.oracle
                .advance_vat_remaining
                .entry((org.clone(), cid))
                .or_default() += vat;
            s.post(org, "RSBU".into(), dp, cur, ("51", "62.02"), amt, false);
        }
        AccountingOp::ClearAdvanceSlice(o, ci, c, d, bp) => {
            let (org, dp, cur, cid) = (
                format!("org_{o}"),
                day_period(d)?,
                CURRENCIES[usize::from(c) % 5].0,
                format!("cnt_{ci}"),
            );
            let Some(&(oa, ov)) = s.open_adv.get(&(org.clone(), cid.clone(), cur)) else {
                return Ok(());
            };
            if oa <= 0 || s.is_closed(&org, dp.0) {
                return Ok(());
            }
            let take = pct(oa, bp)?;
            let cc = CurrencyCode::parse(std::str::from_utf8(&cur).unwrap_or("RUB"))
                .map_err(|e| e.to_string())?;
            let m = |v| Money::new(v, cc).map_err(|e| e.to_string());
            let vs = TelescopicVatAllocator::allocate_vat_slice(
                m(take)?,
                m(oa)?,
                m(ov)?,
                RoundingMode::HalfUp,
            )
            .map_err(|e| e.detail)?;
            s.open_adv
                .insert((org.clone(), cid.clone(), cur), (oa - take, ov - vs.minor));
            if let Some(rem) = s.oracle.advance_vat_remaining.get_mut(&(org.clone(), cid)) {
                *rem -= vs.minor;
            }
            s.post(org, "RSBU".into(), dp, cur, ("62.02", "62.01"), take, false);
        }
        AccountingOp::RedStornoLast(o, bp) => {
            let org = format!("org_{o}");
            let Some((oid, oamt, cur, book, day, per)) = s.last_entry.get(&org).cloned() else {
                return Ok(());
            };
            let used = s
                .oracle
                .storno_ceiling
                .get(&(org.clone(), oid.clone()))
                .map_or(0, |&(_, u)| u);
            let rem = i64::try_from(i128::from(oamt) - used).unwrap_or(0);
            if rem <= 0 || s.is_closed(&org, day) {
                return Ok(());
            }
            let delta = pct(rem, bp)?;
            s.oracle.apply_storno_ceiling(&org, &oid, delta)?;
            s.post(org, book, (day, per), cur, ("62.01", "90.01"), -delta, true);
        }
        AccountingOp::StockReceipt(o, l, m, q, c) => {
            let _m = if m == 0 {
                StockMethod::Fifo
            } else {
                StockMethod::Avco
            };
            let slot = s
                .oracle
                .stock_lots
                .entry((format!("org_{o}"), format!("lot_{l}")))
                .or_default();
            slot.0 += q;
            slot.1 += c;
        }
        AccountingOp::StockIssue(o, l, bp) => {
            if let Some(slot) = s
                .oracle
                .stock_lots
                .get_mut(&(format!("org_{o}"), format!("lot_{l}")))
                && slot.0 > 0
            {
                let tq = pct(slot.0, bp)?;
                let tc = if tq == slot.0 {
                    slot.1
                } else {
                    let c = div_rounded(
                        i128::from(slot.1) * i128::from(tq),
                        i128::from(slot.0),
                        RoundingMode::HalfUp,
                    )
                    .map_err(|e| e.to_string())?;
                    i64::try_from(c).unwrap_or(slot.1).clamp(0, slot.1)
                };
                slot.0 -= tq;
                slot.1 -= tc;
            }
        }
        AccountingOp::ClosePeriod(o, d) => {
            let (org, (day, _)) = (format!("org_{o}"), day_period(d)?);
            if s.oracle
                .closed_through
                .get(&org)
                .is_none_or(|&prev| day > prev)
            {
                s.oracle.close_period(&org, day);
            }
        }
        AccountingOp::ReplayIdempotent(o, slot, mutate) => {
            if let Some(&(h, _)) = s
                .oracle
                .idem_results
                .get(&(format!("org_{o}"), format!("idem_{slot}")))
                && mutate
                && [h[0] ^ 1; 32] == h
            {
                s.oracle.idempotency_violations += 1;
            }
        }
    }
    Ok(())
}
