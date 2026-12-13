//! Cumulative expense targets and book deltas on the date of the causal event.
use super::{Context, attr, date_parts, delta, lot};
use crate::json::{
    JObj, JVal, as_obj, jcs_obj, opt_bool, opt_str, req_arr, req_bool, req_i64, req_str,
};
use crate::math::{PackErr, allocate_keyed_i64, parse_i64_unbounded};
use crate::vat::DeltaOut;
use alloc::{collections::BTreeSet, format, string::String, vec::Vec};

fn invariant() -> PackErr {
    PackErr::new(
        "aifina.tax.usn_lot_invariant_violation",
        "invalid cumulative lot facts",
        "Reconcile receipts, payments, sales and shortages for the root lot",
    )
}

struct GoodsLot {
    received: bool,
    qty: i64,
    sold: i64,
    written_off: i64,
    net: i64,
    vat: i64,
    paid: i64,
    recognized_net: i64,
    recognized_vat: i64,
    deducted: i64,
}

impl GoodsLot {
    fn read(ctx: &Context<'_>, row: &JObj) -> Result<Self, PackErr> {
        let lot = Self {
            received: req_bool(row, "is_received_in_stock")?,
            qty: parse_i64_unbounded(req_str(row, "qty_rec_micro")?)?,
            sold: parse_i64_unbounded(req_str(row, "sold_qty_cum_micro")?)?,
            written_off: parse_i64_unbounded(req_str(row, "written_off_qty_micro")?)?,
            net: ctx.money(row, "cost_net")?,
            vat: ctx.money(row, "input_vat")?,
            paid: ctx.money(row, "paid_cum")?,
            recognized_net: ctx.money(row, "recognized_net")?,
            recognized_vat: ctx.money(row, "recognized_vat")?,
            deducted: if row.contains_key("deducted_vat") {
                ctx.money(row, "deducted_vat")?
            } else {
                0
            },
        };
        if [
            lot.qty,
            lot.sold,
            lot.written_off,
            lot.net,
            lot.vat,
            lot.paid,
            lot.recognized_net,
            lot.recognized_vat,
            lot.deducted,
        ]
        .iter()
        .any(|n| *n < 0)
            || lot.deducted > lot.vat
            || (lot.received
                && (lot.qty == 0
                    || lot.paid > lot.net + lot.vat
                    || lot.sold > lot.qty - lot.written_off))
            || (!lot.received
                && (lot.recognized_net != 0 || lot.recognized_vat != 0 || lot.deducted != 0))
        {
            return Err(invariant());
        }
        Ok(lot)
    }

    // Assign the rounding remainder to stock on hand. Rounding both halves
    // of an odd amount independently would restore a kopeck already sold.
    fn stock_vat(&self, ctx: &Context<'_>) -> Result<i64, PackErr> {
        if !self.received {
            return Ok(0);
        }
        Ok(self.vat - ctx.share(self.vat, self.sold + self.written_off, self.qty)?)
    }

    fn targets(&self, ctx: &Context<'_>) -> Result<(i64, i64, i64), PackErr> {
        let gross = self.net + self.vat;
        if !self.received || gross == 0 {
            return Ok((0, 0, 0));
        }
        if self.paid == gross && self.sold == self.qty {
            return Ok((self.net, self.vat - self.deducted, 0));
        }
        let (num, den) = if i128::from(self.paid) * i128::from(self.qty)
            <= i128::from(self.sold) * i128::from(gross)
        {
            (self.paid, gross)
        } else {
            (self.sold, self.qty)
        };
        // VAT already credited on sales during the excluded interval must
        // never reappear in the book when recognition resumes.
        let net = ctx.share(self.net, num, den)?;
        let vat = ctx.share(self.vat, num, den)?;
        if self.deducted == 0 {
            return Ok((net, vat, 0));
        }
        // Returns can reduce sold VAT below the retained credit. Restore the excess once.
        let remaining = ctx.share(self.vat, self.sold, self.qty)? - self.deducted;
        Ok((net, vat.min(remaining.max(0)), (-remaining).max(0)))
    }
}

struct BookRow<'a> {
    ctx: &'a Context<'a>,
    root: &'a str,
    date: &'a str,
}

impl BookRow<'_> {
    fn entry(&self, category: &str, target: i64, previous: i64) -> DeltaOut {
        let amount = target - previous;
        delta(
            "TAX_BASE",
            amount,
            0,
            jcs_obj(&[
                ("category", JVal::Str(category.into())),
                ("root_cost_lot_id", JVal::Str(self.root.into())),
                ("operation_date", JVal::Str(self.date.into())),
                ("expense_gr5", self.ctx.wire(amount)),
                ("recognized", self.ctx.wire(target)),
            ]),
        )
    }
}

fn goods<'a>(
    row: &JObj,
    book: &BookRow<'a>,
    credit: Option<bool>,
    transitions: &mut BTreeSet<&'a str>,
    out: &mut Vec<DeltaOut>,
) -> Result<(), PackErr> {
    let lot = GoodsLot::read(book.ctx, row)?;
    let (net, vat, excess) = lot.targets(book.ctx)?;
    let separate = match req_str(row, "vat_kudir_mode")? {
        "SEPARATE_KUDIR_LINE" => true,
        "EXCLUDED_DEDUCTIBLE_22" => false,
        _ => return Err(invariant()),
    };
    let cut = opt_bool(row, "cut_to_full_credit", false)?;
    let restore = opt_bool(row, "restore_to_kudir_vat", false)?;
    if (cut && restore) || (cut && credit == Some(false)) || (restore && credit == Some(true)) {
        return Err(invariant());
    }
    let automatic = credit.filter(|_| lot.received && lot.sold < lot.qty - lot.written_off);
    if net != lot.recognized_net {
        out.push(book.entry("GOODS_COST_PP23", net, lot.recognized_net));
    }
    if separate && vat != lot.recognized_vat {
        out.push(book.entry("INPUT_VAT_PP8", vat, lot.recognized_vat));
    }
    let cut = separate && (cut || automatic == Some(true));
    let restore = !separate && (restore || automatic == Some(false));
    if !(cut || restore || separate && excess > 0) {
        return Ok(());
    }
    if !transitions.insert(book.root) {
        return Err(invariant());
    }
    // Only the host knows how much was actually claimed. Sold stock
    // retains its credit, even when the original cut was larger.
    if restore
        && (!row.contains_key("deducted_vat")
            || !lot.received
            || lot.deducted + lot.recognized_vat > lot.vat)
    {
        return Err(invariant());
    }
    let stock = lot.stock_vat(book.ctx)?;
    let (kind, category, field, mode) = if cut {
        (
            "TAX_INPUT",
            "LOT_VAT_REGIME_CUT",
            "purchase_book_vat",
            "EXCLUDED_DEDUCTIBLE_22",
        )
    } else {
        (
            "TAX_OUTPUT",
            "LOT_VAT_REGIME_RESTORE",
            "restored_vat",
            "SEPARATE_KUDIR_LINE",
        )
    };
    let (amount, balance, recognized) = if cut {
        let transfer = (stock - excess).max(0).min(lot.vat - vat - lot.deducted);
        (transfer, lot.deducted + transfer, vat)
    } else if separate {
        (excess, lot.deducted - excess, vat)
    } else {
        let restored = stock.min(lot.deducted);
        (restored, lot.deducted - restored, lot.recognized_vat)
    };
    out.push(delta(
        kind,
        0,
        amount,
        jcs_obj(&[
            ("category", JVal::Str(category.into())),
            ("root_cost_lot_id", JVal::Str(book.root.into())),
            ("operation_date", JVal::Str(book.date.into())),
            (field, book.ctx.wire(amount)),
            ("deducted_vat", book.ctx.wire(balance)),
            ("recognized_vat", book.ctx.wire(recognized)),
            ("vat_kudir_mode", JVal::Str(mode.into())),
        ]),
    ));
    Ok(())
}

fn service(
    batch: &JObj,
    row: &JObj,
    book: &BookRow<'_>,
    out: &mut Vec<DeltaOut>,
) -> Result<(), PackErr> {
    let prior = book.ctx.money(row, "recognized")?;
    let cost = book.ctx.money(row, "accepted_cost")?;
    let paid = book.ctx.money(row, "paid_cum")?;
    if [cost, paid, prior].iter().any(|x| *x < 0) {
        return Err(invariant());
    }
    let (Some(accepted), Some(payment)) = (opt_str(row, "accepted_on")?, opt_str(row, "paid_on")?)
    else {
        return Ok(());
    };
    date_parts(accepted)?;
    date_parts(payment)?;
    let date = accepted.max(payment);
    let target = cost.min(paid);
    if date <= book.date && target != prior {
        lot::open_period(batch, date)?;
        lot::open_period(row, date)?;
        out.push(BookRow { date, ..*book }.entry("SERVICE_MAT_EXPENSE", target, prior));
    }
    Ok(())
}

fn asset(
    batch: &JObj,
    row: &JObj,
    book: &BookRow<'_>,
    out: &mut Vec<DeltaOut>,
) -> Result<(), PackErr> {
    let policy = book.ctx.policy;
    let (Some(commissioned), Some(paid)) =
        (opt_str(row, "commissioned_on")?, opt_str(row, "paid_on")?)
    else {
        return Ok(());
    };
    date_parts(commissioned)?;
    date_parts(paid)?;
    let transfer = req_bool(row, "pre_transition_asset")?;
    let mut start = commissioned.max(paid);
    if transfer {
        let transition = req_str(row, "transition_on")?;
        date_parts(transition)?;
        start = start.max(transition);
    }
    let (start_year, month, _) = date_parts(start)?;
    let (year, _, _) = date_parts(book.date)?;
    let life = req_i64(row, "useful_life_months")?;
    if life <= 0 {
        return Err(invariant());
    }
    let long = life > attr(policy, "medium_life_months")?;
    if let Some(disposal) = opt_str(row, "disposed_on")? {
        let (dy, dm, dd) = date_parts(disposal)?;
        let years = attr(
            policy,
            if long {
                "long_recapture_years"
            } else {
                "recapture_years"
            },
        )?;
        let (sy, sm, sd) = date_parts(req_str(row, "recapture_start_on")?)?;
        if disposal <= book.date && (dy, dm, dd) < (sy + years, sm, sd) {
            return Err(PackErr::new(
                "aifina.tax.usn_fa_early_disposal_recapture",
                "early disposal requires recapture",
                "Recalculate depreciation in an amendment proposal",
            ));
        }
    }
    if book.date < start {
        return Ok(());
    }
    let cost = book.ctx.money(row, "paid_cost")?;
    let prior = book.ctx.money(row, "recognized")?;
    if cost < 0 || prior < 0 {
        return Err(invariant());
    }
    let weight_list = if !transfer || life <= attr(policy, "short_life_months")? {
        "single_year_weights"
    } else if long {
        "long_year_weights"
    } else {
        "medium_year_weights"
    };
    let weights: Vec<(String, i128)> = req_str(policy, weight_list)?
        .split_whitespace()
        .enumerate()
        .map(|(i, w)| Ok((format!("{i:02}"), i128::from(parse_i64_unbounded(w)?))))
        .collect::<Result<_, PackErr>>()?;
    let year_weights: Vec<_> = weights.iter().map(|(k, w)| (k.as_str(), *w)).collect();
    let annual = allocate_keyed_i64(cost, &year_weights)?;
    let mut target = 0;
    let quarters = [("03-31", 1), ("06-30", 1), ("09-30", 1), ("12-31", 1)];
    for (i, (_, amount)) in annual.into_iter().enumerate() {
        let y = start_year + i64::try_from(i).map_err(|_| invariant())?;
        if y > year {
            break;
        }
        let first = if i == 0 {
            usize::from((month - 1) / 3)
        } else {
            0
        };
        for (end, share) in allocate_keyed_i64(amount, &quarters[first..])? {
            let date = format!("{y:04}-{end}");
            if date.as_str() > book.date {
                break;
            }
            let previous_target = target;
            target += share;
            if target > prior && share != 0 {
                lot::open_period(batch, &date)?;
                lot::open_period(row, &date)?;
                out.push(
                    BookRow {
                        date: &date,
                        ..*book
                    }
                    .entry(
                        "FA_QUARTERLY_SHARE",
                        target,
                        prior.max(previous_target),
                    ),
                );
            }
        }
    }
    if prior > target {
        out.push(book.entry("FA_QUARTERLY_SHARE", target, prior));
    }
    Ok(())
}

pub(super) fn run(batch: &JObj, ctx: &Context<'_>) -> Result<Vec<DeltaOut>, PackErr> {
    let mut out = Vec::new();
    let credit = lot::full_credit(batch, ctx.catalog)?;
    let mut roots = BTreeSet::new();
    for value in req_arr(batch, "rows")? {
        let row = as_obj(value, "expense row")?;
        let date = req_str(row, "event_date")?;
        date_parts(date)?;
        lot::open_period(batch, date)?;
        lot::open_period(row, date)?;
        let root = req_str(row, "root_cost_lot_id")?;
        if root.is_empty() {
            return Err(invariant());
        }
        let book = BookRow { ctx, root, date };
        match req_str(row, "category")? {
            "GOODS_RESALE" => goods(row, &book, credit, &mut roots, &mut out)?,
            "SERVICE_MAT_EXPENSE" => service(batch, row, &book, &mut out)?,
            "FA_QUARTERLY_SHARE" => asset(batch, row, &book, &mut out)?,
            _ => return Err(PackErr::invalid("unknown expense category")),
        }
    }
    Ok(out)
}
