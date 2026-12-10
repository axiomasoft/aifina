use super::*;
use crate::math::allocate_keyed_i64;
use crate::osno::{opt_i64, opt_money_field};
use alloc::{collections::BTreeSet, string::String};

struct Order<'a> {
    id: &'a str,
    claim: &'a str,
    queue: i64,
    tier: &'a str,
    pm: bool,
    rem: Option<i64>,
    eligible: bool,
    desired: i64,
    withheld: i64,
    basis: String,
}

fn opt_pos(o: &JObj, k: &str) -> Result<Option<i64>, PackErr> {
    match o.get(k) {
        None | Some(JVal::Null) => Ok(None),
        Some(JVal::Int(n)) if *n > 0 => Ok(Some(*n)),
        _ => Err(PackErr::invalid(format!("invalid positive `{k}`"))),
    }
}

fn opt_nonneg(o: &JObj, k: &str, ccy: &str) -> Result<Option<i64>, PackErr> {
    match o.get(k) {
        None | Some(JVal::Null) => Ok(None),
        Some(_) => {
            let v = money_field(o, k, ccy)?;
            (v >= 0)
                .then_some(Some(v))
                .ok_or_else(|| PackErr::invalid(format!("negative `{k}`")))
        }
    }
}

fn alloc(orders: &mut [Order<'_>], idxs: &[usize], avail: i64) -> Result<i64, PackErr> {
    if idxs.is_empty() || avail <= 0 {
        return Ok(0);
    }
    let want: i128 = idxs.iter().map(|&i| i128::from(orders[i].desired)).sum();
    if want <= i128::from(avail) {
        idxs.iter()
            .for_each(|&i| orders[i].withheld = orders[i].desired);
        return checked_gl_i64(want, "withheld");
    }
    let w: Vec<_> = idxs
        .iter()
        .map(|&i| (orders[i].id, i128::from(orders[i].desired)))
        .collect();
    let mut sum = 0i128;
    for (&i, (_, s)) in idxs.iter().zip(allocate_keyed_i64(avail, &w)?) {
        orders[i].withheld = s;
        sum += i128::from(s);
    }
    checked_gl_i64(sum, "withheld")
}

fn tier_bps(limits: &JObj, tier: &str) -> Result<i64, PackErr> {
    let key = match tier {
        "exceptional" => "exceptional_bps",
        "enforcement" => "enforcement_bps",
        "ordinary" => "ordinary_bps",
        _ => return Err(PackErr::invalid("unknown cap tier")),
    };
    let bps = attr_i64(limits, key)?;
    (1..=10_000)
        .contains(&bps)
        .then_some(bps)
        .ok_or_else(|| PackErr::invalid("invalid cap bps"))
}

pub(crate) fn run(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let val = parse_json(snapshot)?;
    let batch = as_obj(&val, "garnishment snapshot")?;
    let date = req_str(batch, "payout_date")?;
    parse_iso_date(date)?;
    let catalog = req_obj(batch, "catalog_attrs")?;
    let limits = req_obj(req_obj(catalog, "payroll_garnishment")?, "limits")?;
    let claims = req_obj(catalog, "payroll_garnishment_claims")?;
    let pm_row = req_obj(req_obj(catalog, "payroll_subsistence_pm")?, &date[..4])?;
    let ccy = req_str(limits, "currency")?;
    if req_str(batch, "currency")? != ccy || req_str(pm_row, "currency")? != ccy || ccy != "RUB" {
        return Err(PackErr::invalid("invalid garnishment currency"));
    }
    let limit_rm = parse_rounding_mode(req_str(limits, "limit_rounding")?)?;
    let index_rm = parse_rounding_mode(req_str(limits, "index_rounding")?)?;
    let (exempt_q, pm_scale, exc_bps) = (
        attr_i64(limits, "subsistence_exempt_queue")?,
        attr_i64(limits, "pm_scale_nano")?,
        attr_i64(limits, "exceptional_bps")?,
    );
    if limit_rm != RoundingMode::Floor || pm_scale <= 0 {
        return Err(PackErr::invalid("invalid garnishment rounding or scale"));
    }
    let gl = req_str(limits, "gl_account")?;
    let income_code = req_str(batch, "income_code")?;
    let code_row = req_obj(
        req_obj(catalog, "payroll_garnishment_income_codes")?,
        income_code,
    )?;
    let (mode, allowed, f20, c_basis) = (
        req_str(code_row, "mode")?,
        req_str(code_row, "allowed_claims")?,
        req_str(code_row, "field20")?,
        req_str(code_row, "basis_ref")?,
    );
    let net_ev = money_field(batch, "net_event", ccy)?;
    let net_mtd = money_field(batch, "net_mtd", ccy)?;
    let prior_mtd = money_field(batch, "prior_withheld_mtd", ccy)?;
    let prior_ev = opt_money_field(batch, "prior_withheld_event", ccy)?;
    if prior_mtd < 0 || prior_ev < 0 {
        return Err(PackErr::invalid("negative prior withholding"));
    }
    let cat_fed = attr_i64(pm_row, "federal_working_minor")?;
    let pm = match batch.get("subsistence") {
        None | Some(JVal::Null) => cat_fed,
        Some(v) => {
            let s = as_obj(v, "subsistence")?;
            opt_nonneg(s, "federal_pm", ccy)?
                .unwrap_or(cat_fed)
                .max(opt_nonneg(s, "regional_pm", ccy)?.unwrap_or(0))
        }
    };
    let (mut seen, mut orders, mut max_bps) = (BTreeSet::new(), Vec::new(), 0i64);
    for raw in req_arr(batch, "orders")? {
        let o = as_obj(raw, "garnishment order")?;
        let id = req_str(o, "order_id")?;
        let claim = req_str(o, "claim_kind")?;
        let crow = req_obj(claims, claim)?;
        let exp_q = attr_i64(crow, "queue")?;
        let queue = opt_i64(o, "priority_queue", exp_q)?;
        let tier = req_str(crow, "cap_tier")?;
        let preserve_pm = opt_bool(o, "preserve_subsistence_pm", false)?;
        let (share, fixed) = (
            opt_pos(o, "share_bps")?,
            opt_pos(o, "fixed_pm_multiple_nano")?,
        );
        if id.is_empty()
            || !seen.insert(id)
            || queue != exp_q
            || !(1..=5).contains(&queue)
            || (queue <= exempt_q && preserve_pm)
            || share.is_some() == fixed.is_some()
            || share.is_some_and(|s| s > exc_bps)
        {
            return Err(PackErr::invalid("invalid garnishment order"));
        }
        max_bps = max_bps.max(tier_bps(limits, tier)?);
        let rem = opt_nonneg(o, "remaining_debt", ccy)?;
        let prior_ord = opt_money_field(o, "prior_withheld_mtd", ccy)?;
        if prior_ord < 0 {
            return Err(PackErr::invalid("negative order prior_withheld_mtd"));
        }
        let eligible = match mode {
            "ALL" => true,
            "EXEMPT" => false,
            "RESTRICTED" => allowed.split(',').any(|c| c == claim),
            _ => return Err(PackErr::invalid("unknown income code mode")),
        };
        let due = if !eligible || net_ev <= 0 {
            0
        } else if let Some(s) = share {
            mul_div(net_ev, s, 10_000, limit_rm, "share garnishment")?
        } else {
            let mult = fixed.ok_or_else(|| PackErr::invalid("missing fixed_pm"))?;
            (mul_div(pm, mult, pm_scale, index_rm, "fixed PM due")? - prior_ord).max(0)
        };
        let cb = req_str(crow, "basis_ref")?;
        let basis = match opt_str(o, "basis_ref")? {
            Some(b) if !b.trim().is_empty() => format!("{b}; {cb}; {c_basis}"),
            _ => format!("{cb}; {c_basis}"),
        };
        orders.push(Order {
            id,
            claim,
            queue,
            tier,
            pm: preserve_pm,
            rem,
            eligible,
            desired: rem.map_or(due, |r| due.min(r)),
            withheld: 0,
            basis,
        });
    }
    orders.sort_by(|a, b| a.queue.cmp(&b.queue).then_with(|| a.id.cmp(b.id)));
    let (mut w_ev, mut w_mtd) = (prior_ev, prior_mtd);
    for (q, tier) in [
        (1, "exceptional"),
        (1, "enforcement"),
        (2, "enforcement"),
        (3, "enforcement"),
        (4, "enforcement"),
        (5, "ordinary"),
    ] {
        let (mut pm_ix, mut free_ix) = (Vec::new(), Vec::new());
        for (i, o) in orders.iter().enumerate() {
            if o.queue == q && o.tier == tier && o.desired > 0 {
                if q > exempt_q && o.pm {
                    pm_ix.push(i);
                } else {
                    free_ix.push(i);
                }
            }
        }
        if pm_ix.is_empty() && free_ix.is_empty() {
            continue;
        }
        let bps = tier_bps(limits, tier)?;
        let cap_ev = mul_div(net_ev.max(0), bps, 10_000, limit_rm, "event cap")?;
        let cap_m = mul_div(net_mtd.max(0), bps, 10_000, limit_rm, "mtd cap")?;
        let free = (cap_ev - w_ev)
            .max(0)
            .min((cap_m - w_mtd).max(0))
            .min((net_ev - w_ev).max(0));
        if free == 0 {
            continue;
        }
        let pm_free = (net_mtd - pm - w_mtd).max(0).min(free);
        let used = if pm_ix.is_empty() {
            alloc(&mut orders, &free_ix, free)?
        } else if free_ix.is_empty() {
            alloc(&mut orders, &pm_ix, pm_free)?
        } else {
            let mut all = [pm_ix.as_slice(), free_ix.as_slice()].concat();
            all.sort_unstable();
            let u = alloc(&mut orders, &all, free)?;
            if pm_ix.iter().map(|&i| orders[i].withheld).sum::<i64>() <= pm_free {
                u
            } else {
                all.iter().for_each(|&i| orders[i].withheld = 0);
                let p = alloc(&mut orders, &pm_ix, pm_free)?;
                p + alloc(&mut orders, &free_ix, free - p)?
            }
        };
        w_ev = checked_gl_i64(i128::from(w_ev) + i128::from(used), "event withheld")?;
        w_mtd = checked_gl_i64(i128::from(w_mtd) + i128::from(used), "mtd withheld")?;
    }
    let total = checked_gl_i64(orders.iter().map(|o| i128::from(o.withheld)).sum(), "total")?;
    let payable = checked_gl_i64(i128::from(net_ev) - i128::from(total), "payable")?;
    let mtd_max = if max_bps > 0 {
        mul_div(net_mtd.max(0), max_bps, 10_000, limit_rm, "mtd max")?
    } else {
        prior_mtd
    };
    let overpay = (prior_mtd - mtd_max).max(0);
    let f24 = if total > 0 {
        let (p, s) = (
            req_str(limits, "vzs_prefix")?,
            req_str(limits, "vzs_suffix")?,
        );
        JVal::Str(format!("{p}{}-{:02}{s}", total / 100, total % 100))
    } else {
        JVal::Null
    };
    let mut out = Vec::with_capacity(orders.len() + 1);
    for o in &orders {
        let rem = o.rem.map(|d| (d - o.withheld).max(0));
        let meta = jcs_obj(&[
            ("basis_ref", string(&o.basis)),
            ("claim_kind", string(o.claim)),
            ("completed", JVal::Bool(rem == Some(0))),
            ("eligible", JVal::Bool(o.eligible)),
            ("field_20", string(f20)),
            ("field_24", f24.clone()),
            ("income_code", string(income_code)),
            ("order_id", string(o.id)),
            ("overpayment", wire_money(overpay, ccy)),
            ("priority_queue", JVal::Int(o.queue)),
            (
                "remaining_debt_after",
                rem.map_or(JVal::Null, |v| wire_money(v, ccy)),
            ),
            ("withheld", wire_money(o.withheld, ccy)),
        ]);
        let tag = format!("Q{}", o.queue);
        out.push(make_delta(
            "GARNISHMENT_WITHHOLDING",
            net_ev.max(0),
            o.withheld,
            gl,
            Some(&tag),
            meta,
        ));
    }
    let basis = format!(
        "{}; {c_basis}; {}",
        req_str(limits, "basis_ref")?,
        req_str(pm_row, "basis_ref")?
    );
    let meta = jcs_obj(&[
        ("basis_ref", string(&basis)),
        ("field_20", string(f20)),
        ("field_24", f24),
        ("income_code", string(income_code)),
        ("net_event", wire_money(net_ev, ccy)),
        ("net_mtd", wire_money(net_mtd, ccy)),
        ("overpayment", wire_money(overpay, ccy)),
        ("payable", wire_money(payable, ccy)),
        ("protected_pm", wire_money(pm, ccy)),
        ("total_withheld", wire_money(total, ccy)),
    ]);
    let tag = format!("CODE_{income_code}");
    out.push(make_delta(
        "GARNISHMENT_SUMMARY",
        net_ev.max(0),
        total,
        gl,
        Some(&tag),
        meta,
    ));
    Ok(out)
}
