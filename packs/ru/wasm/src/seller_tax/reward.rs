//! WB cabinet reward netting, keyed Hamilton allocation, and monthly closing UPD true-up.
use super::*;
use crate::math::allocate_keyed_i64;

type Totals = BTreeMap<String, (i64, i64, i64)>;

impl Engine<'_> {
    fn wb_weights(&self, wb: &JObj) -> Result<BTreeMap<String, i128>, PackErr> {
        let Some(JVal::Object(rw)) = wb.get("rateWeights") else {
            return Ok(self.weights.clone());
        };
        if rw.is_empty() {
            return Ok(self.weights.clone());
        }
        let mut out = BTreeMap::new();
        for (rc, v) in rw {
            let w = self.mon(as_obj(v, rc)?)?;
            chk(w >= 0, "negative weight")?;
            out.insert(rc.clone(), i128::from(w));
        }
        Ok(out)
    }

    fn wb_provisional(&self, wb: &JObj) -> Result<(Totals, i128), PackErr> {
        let (mut prior, mut upd) = (Totals::new(), 0_i128);
        let add = |a: i64, b: i64| checked_gl_i64(add128(i128::from(a), b)?, "prov");
        if let Some(JVal::Array(rows)) = wb.get("provisional") {
            for raw in rows {
                let p = as_obj(raw, "provisional")?;
                upd = add128(upd, self.opt_money(p, "updExpense")?.unwrap_or(0))?;
                let rc = req_ne(p, "rateCode")?.into();
                let e = prior.entry(rc).or_insert((0, 0, 0));
                e.0 = add(e.0, self.money(p, "compGross")?)?;
                e.1 = add(e.1, self.money(p, "vat")?)?;
                e.2 = add(e.2, self.money(p, "netIncome")?)?;
            }
        }
        Ok((prior, upd))
    }

    pub(super) fn process_wb(&mut self, wb: &JObj) -> Result<(), PackErr> {
        let pkey = req_ne(wb, "periodKey")?;
        let net_mode = opt_str(wb, "nettingPeriod")?.unwrap_or(self.p("wb_netting_period")?);
        let ok = matches!(net_mode, "REPORT_WEEKLY" | "MONTHLY_UPD_TRUEUP");
        chk(ok, "bad nettingPeriod")?;
        let closing = opt_bool(wb, "isClosingUpd", net_mode == "REPORT_WEEKLY")?;
        let mut sum = 0_i128;
        for item in req_arr(wb, "rewardItems")? {
            sum = add128(sum, self.mon(as_obj(item, "rewardItem")?)?)?;
        }
        let net_reward = checked_gl_i64(sum, "net reward")?;
        let weights = self.wb_weights(wb)?;
        let mut target = Totals::new();
        let target_upd = if net_reward < 0 {
            let supp = checked_gl_i64(-i128::from(net_reward), "supplement")?;
            let pairs: Vec<(&str, i128)> = weights.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            for (rc, sh) in allocate_keyed_i64(supp, &pairs)? {
                let vat = self.rate_vat(sh, &rc)?.0;
                let net = checked_gl_i64(i128::from(sh) - i128::from(vat), "net")?;
                target.insert(rc, (sh, vat, net));
            }
            0
        } else {
            net_reward
        };
        let (prior, prior_upd) = self.wb_provisional(wb)?;
        let kvo_ret = self.p("kvo_retail")?;
        let keys: BTreeSet<_> = target.keys().chain(prior.keys()).cloned().collect();
        for rc in keys {
            let (tg, tv, tn) = target.get(&rc).copied().unwrap_or((0, 0, 0));
            let (pg, pv, pn) = prior.get(&rc).copied().unwrap_or((0, 0, 0));
            let dg = i128::from(tg) - i128::from(pg);
            let dv = i128::from(tv) - i128::from(pv);
            let dn = i128::from(tn) - i128::from(pn);
            if dg == 0 && dv == 0 && dn == 0 {
                continue;
            }
            let sign: i8 = if dg < 0 { -1 } else { 1 };
            let ag = checked_gl_i64(dg.abs(), "dg")?;
            let av = checked_gl_i64(dv.abs(), "dv")?;
            let an = checked_gl_i64(dn.abs(), "dn")?;
            let rev = sign < 0;
            let bk = if rev {
                "WB_NEGATIVE_REWARD_COMP_REVERSAL"
            } else {
                "WB_NEGATIVE_REWARD_COMP"
            };
            let prov = net_mode == "MONTHLY_UPD_TRUEUP" && !closing;
            let m = jmap!["period_key" => js(pkey), "base_kind" => js(bk), "basis" => js("ONE_SIDED_CERTIFICATE_26"), "recipient" => js("ONE_SIDED_CERTIFICATE"), "other_income_net_minor" => js(&an.to_string()), "rate_code" => js(&rc), "sales_book_group" => js("COMPENSATION_ART162"), "provisional" => JVal::Bool(prov), "reversal" => JVal::Bool(rev)];
            let sp = ("reward_comp_vat", "vat_payable", kvo_ret);
            self.emit(sp, (sign, ag, av), m)?;
        }
        let diff = i128::from(target_upd) - prior_upd;
        if diff != 0 {
            let sign: i8 = if diff < 0 { -1 } else { 1 };
            let abs = checked_gl_i64(diff.abs(), "diff upd")?;
            let vat = match (self.deductible, opt_str(wb, "updVatRateCode")?) {
                (true, Some(rc)) => self.rate_vat(abs, rc)?.0,
                _ => 0,
            };
            let kvo = if vat > 0 { self.p("kvo_upd")? } else { "" };
            let doc = opt_str(wb, "documentRef")?.unwrap_or("");
            let m = jmap!["period_key" => js(pkey), "base_kind" => js("WB_REWARD_UPD_EXPENSE"), "basis" => js("CLOSING_UPD"), "recipient" => js(self.mp_inn()?), "document_ref" => js(doc), "upd_expense_minor" => js(&abs.to_string())];
            let sp = ("reward_upd_expense", "selling_expense", kvo);
            self.emit(sp, (sign, abs, vat), m)?;
        }
        Ok(())
    }
}
