//! Pure RU marketplace seller tax procedure (`ru.marketplace.seller_tax`).
#![forbid(unsafe_code)]

mod reward;
#[cfg(test)]
mod tests;

use crate::json::{
    JObj, JVal, as_obj, opt_bool, opt_str, parse_json, req_arr, req_bool, req_i64, req_minor_str,
    req_obj, req_str, to_jcs_string,
};
use crate::math::{PackErr, RoundingMode, checked_gl_i64, div_rounded_i128, parse_rounding_mode};
use crate::vat::DeltaOut;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::{format, vec::Vec};

pub(super) struct Engine<'a> {
    pub(super) ccy: &'a str,
    pack_sha: &'a str,
    rule_hash: &'a str,
    pol: &'a JObj,
    accounts: &'a JObj,
    entries: &'a JObj,
    rates: BTreeMap<String, (i64, i64, RoundingMode, String)>,
    pub(super) deductible: bool,
    pub(super) weights: BTreeMap<String, i128>,
    pub(super) out: Vec<DeltaOut>,
}

macro_rules! jmap { ($($k:expr => $v:expr),* $(,)?) => {{ let mut m = BTreeMap::new(); $(m.insert(String::from($k), $v);)* m }}; }
pub(super) use jmap;

pub(super) fn chk(ok: bool, msg: &str) -> Result<(), PackErr> {
    ok.then_some(()).ok_or_else(|| PackErr::invalid(msg))
}
pub(super) fn chk_date(raw: &str) -> Result<(), PackErr> {
    let b = raw.as_bytes();
    let d = |i: usize| i == 4 || i == 7 || b[i].is_ascii_digit();
    let ok = b.len() == 10 && b[4] == b'-' && b[7] == b'-' && (0..10).all(d);
    chk(ok, "bad ISO date")
}
pub(super) fn req_ne<'a>(o: &'a JObj, k: &str) -> Result<&'a str, PackErr> {
    let v = req_str(o, k)?;
    chk(!v.trim().is_empty(), k)?;
    Ok(v)
}
pub(super) fn add128(a: i128, b: i64) -> Result<i128, PackErr> {
    a.checked_add(i128::from(b))
        .ok_or_else(|| PackErr::invalid("overflow"))
}
pub(super) fn js(v: &str) -> JVal {
    JVal::Str(v.into())
}

impl<'a> Engine<'a> {
    fn parse(root: &'a JObj) -> Result<Self, PackErr> {
        let pol = req_obj(root, "policy")?;
        let _ = parse_rounding_mode(req_str(pol, "rounding_mode")?)?;
        let wb = req_ne(pol, "wb_netting_period")?;
        let prem = req_ne(pol, "ozon_premium_policy")?;
        let ok_wb = matches!(wb, "REPORT_WEEKLY" | "MONTHLY_UPD_TRUEUP");
        chk(ok_wb, "bad wb_netting_period")?;
        let ok_pr = matches!(prem, "EXEMPT" | "PRICE_LINKED_ART162");
        chk(ok_pr, "bad ozon_premium_policy")?;
        let u = req_ne(pol, "ozon_points_offset_until")?;
        let f = req_ne(pol, "ozon_direct_discount_from")?;
        chk_date(u)?;
        chk_date(f)?;
        chk(u < f, "invalid ozon cutoff")?;
        let (accounts, entries) = (req_obj(pol, "accounts")?, req_obj(pol, "entries")?);
        const EK: &str = "sale_vat reward_comp_vat reward_upd_expense points_service_upd points_premium_income points_premium_vat penalty_expense loss_compensation return_vat";
        const AK: &str = "sales_revenue vat_payable selling_expense other_income other_expense";
        const KK: &str = "kvo_retail kvo_upd kvo_return_retail kvo_return_upd";
        for (o, ks) in [(pol, KK), (accounts, AK), (entries, EK)] {
            for k in ks.split_whitespace() {
                req_ne(o, k)?;
            }
        }
        let mut rates = BTreeMap::new();
        for (code, raw) in req_obj(pol, "rates")? {
            let r = as_obj(raw, code)?;
            let (n, d) = (req_i64(r, "rate_num")?, req_i64(r, "rate_den")?);
            chk(n >= 0 && d > 0, "bad rate fraction")?;
            let rm = parse_rounding_mode(req_str(r, "rounding_mode")?)?;
            rates.insert(code.clone(), (n, d, rm, req_ne(r, "rule_code")?.into()));
        }
        Ok(Self {
            ccy: req_ne(root, "currency")?,
            pack_sha: req_ne(root, "pack_sha256")?,
            rule_hash: req_ne(root, "rule_snapshot_hash")?,
            pol,
            accounts,
            entries,
            rates,
            deductible: req_bool(pol, "input_vat_deductible")?,
            weights: BTreeMap::new(),
            out: Vec::new(),
        })
    }
    pub(super) fn p(&self, k: &str) -> Result<&'a str, PackErr> {
        req_ne(self.pol, k)
    }
    pub(super) fn mp_inn(&self) -> Result<&'a str, PackErr> {
        Ok(opt_str(self.pol, "marketplace_inn")?.unwrap_or(""))
    }
    pub(super) fn mon(&self, m: &JObj) -> Result<i64, PackErr> {
        chk(req_str(m, "currency")? == self.ccy, "currency mismatch")?;
        req_minor_str(m, "minor")
    }
    pub(super) fn money(&self, o: &JObj, k: &str) -> Result<i64, PackErr> {
        self.mon(req_obj(o, k)?)
    }
    pub(super) fn opt_money(&self, o: &JObj, k: &str) -> Result<Option<i64>, PackErr> {
        match o.get(k) {
            None | Some(JVal::Null) => Ok(None),
            Some(_) => self.money(o, k).map(Some),
        }
    }
    pub(super) fn rate_vat(&self, base: i64, rc: &str) -> Result<(i64, String), PackErr> {
        let Some((n, d, rm, c)) = self.rates.get(rc) else {
            return Err(PackErr::invalid(format!("missing rate `{rc}`")));
        };
        let num = i128::from(base).checked_mul(i128::from(*n));
        let num = num.ok_or_else(|| PackErr::invalid("overflow"))?;
        let tax = checked_gl_i64(div_rounded_i128(num, i128::from(*d), *rm)?, "tax")?;
        Ok((tax, c.clone()))
    }
    pub(super) fn emit(
        &mut self,
        (ek, acc, kvo): (&str, &str, &str),
        (s, b, t): (i8, i64, i64),
        mut m: BTreeMap<String, JVal>,
    ) -> Result<(), PackErr> {
        m.insert("pack_sha256".into(), js(self.pack_sha));
        m.insert("rule_snapshot_hash".into(), js(self.rule_hash));
        m.insert("kvo".into(), js(kvo));
        let tags = (!kvo.is_empty()).then(|| (format!("KVO:{kvo}"), s));
        self.out.push(DeltaOut {
            entry_kind: req_ne(self.entries, ek)?.into(),
            sign: s,
            base_minor: b,
            tax_minor: t,
            gl_account_code: Some(req_ne(self.accounts, acc)?.into()),
            tags: tags.into_iter().collect(),
            metadata_json: to_jcs_string(&JVal::Object(m)),
        });
        Ok(())
    }

    fn emit_premium(
        &mut self,
        (fp, rd, doc): (&str, &str, &str),
        ex: i64,
        rc: Option<&str>,
    ) -> Result<(), PackErr> {
        chk(!doc.trim().is_empty(), "missing documentRef")?;
        let mode = self.p("ozon_premium_policy")?;
        let (vat, spec) = if mode == "PRICE_LINKED_ART162" {
            let c = rc.ok_or_else(|| PackErr::invalid("missing vatRateCode"))?;
            let kvo = self.p("kvo_retail")?;
            (
                self.rate_vat(ex, c)?.0,
                ("points_premium_vat", "vat_payable", kvo),
            )
        } else {
            (0, ("points_premium_income", "other_income", ""))
        };
        let net = checked_gl_i64(i128::from(ex) - i128::from(vat), "net")?.to_string();
        let m = jmap!["fingerprint" => js(fp), "base_kind" => js("OZON_POINTS_PREMIUM"), "basis" => js("POINTS_PREMIUM_ACT"), "recipient" => js("MARKETPLACE_ACT"), "document_ref" => js(doc), "points_income_minor" => js(&net), "premium_policy" => js(mode), "redemption_date" => js(rd)];
        self.emit(spec, (1, ex, vat), m)
    }

    fn process_ozon(&mut self, line: &JObj, fp: &str) -> Result<(), PackErr> {
        let b = self.opt_money(line, "servicesBeforeDiscount")?;
        let a = self.opt_money(line, "servicesAfterDiscount")?;
        let p = self.opt_money(line, "redeemedPoints")?;
        if b.is_none() && a.is_none() && p.is_none() {
            return Ok(());
        }
        let rd = req_ne(line, "redemptionDate")?;
        chk_date(rd)?;
        let pts = p.unwrap_or(0);
        let non_neg = pts >= 0 && b.is_none_or(|v| v >= 0) && a.is_none_or(|v| v >= 0);
        chk(non_neg, "negative service/points")?;
        let until = self.p("ozon_points_offset_until")?;
        let from = self.p("ozon_direct_discount_from")?;
        let (regime, upd, ex) = if rd <= until {
            let (u, e) = match (b, a) {
                (Some(bv), Some(av)) => {
                    chk(av == (bv - pts).max(0), "bad servicesAfterDiscount")?;
                    (av, (pts - bv).max(0))
                }
                (Some(bv), None) => ((bv - pts).max(0), (pts - bv).max(0)),
                (None, Some(av)) => (av, 0),
                (None, None) => (0, pts),
            };
            ("POINTS_OFFSET", u, e)
        } else if rd >= from {
            chk(pts == 0, "nonzero redeemedPoints rejected after cutoff")?;
            ("DIRECT_DISCOUNT", a.or(b).unwrap_or(0), 0)
        } else {
            return Err(PackErr::invalid("redemptionDate in policy gap"));
        };
        let m = jmap!["fingerprint" => js(fp), "base_kind" => js("OZON_SERVICES_UPD"), "basis" => js("SERVICES_UPD"), "recipient" => js(self.mp_inn()?), "redemption_date" => js(rd), "regime" => js(regime), "upd_expense_minor" => js(&upd.to_string()), "points_income_minor" => js(&ex.to_string())];
        let sp = ("points_service_upd", "selling_expense", "");
        self.emit(sp, (1, upd, 0), m)?;
        if ex > 0 {
            let doc = opt_str(line, "documentRef")?.unwrap_or("");
            self.emit_premium((fp, rd, doc), ex, opt_str(line, "vatRateCode")?)?;
        }
        Ok(())
    }

    fn process_sale(&mut self, line: &JObj, fp: &str) -> Result<(), PackErr> {
        let ok_inn = |s: &str| matches!(s.len(), 10 | 12) && s.bytes().all(|b| b.is_ascii_digit());
        let paid = self.money(line, "buyerPaid")?;
        let econ = req_ne(line, "economicDate")?;
        let rc = req_ne(line, "vatRateCode")?;
        let seg = req_ne(line, "buyerSegment")?;
        chk(paid >= 0, "negative buyerPaid")?;
        chk_date(econ)?;
        let buyout = opt_bool(line, "marketplaceBuyout", false)? || seg == "EAEU_BUYOUT_MP";
        let inn = opt_str(line, "buyerTaxId")?.filter(|v| !v.trim().is_empty());
        let (grp, kvo, basis, rec) = if buyout {
            let mp = self.mp_inn()?;
            chk(ok_inn(mp), "invalid marketplace_inn")?;
            ("MP_BUYOUT", self.p("kvo_upd")?, "UPD_503_BUYOUT", mp)
        } else if seg == "EAEU_DIRECT_EXPORT" {
            return Err(PackErr::invalid("direct export routed separately"));
        } else if seg == "B2B_UPD_KVO01" || inn.is_some() {
            let id = inn.filter(|v| ok_inn(v));
            let id = id.ok_or_else(|| PackErr::invalid("bad buyerTaxId"))?;
            ("B2B_IDENTIFIED", self.p("kvo_upd")?, "UPD_503_BUYER", id)
        } else if seg == "B2C_KVO26" {
            let kvo = self.p("kvo_retail")?;
            ("B2C_RETAIL", kvo, "RETAIL_SUMMARY_26", "RETAIL_B2C")
        } else {
            return Err(PackErr::invalid("unknown buyerSegment"));
        };
        let (vat, rule_code) = self.rate_vat(paid, rc)?;
        let net = checked_gl_i64(i128::from(paid) - i128::from(vat), "net")?.to_string();
        let w = self.weights.entry(rc.into()).or_insert(0);
        *w = add128(*w, paid)?;
        let m = jmap!["fingerprint" => js(fp), "base_kind" => js("SALE"), "basis" => js(basis), "recipient" => js(rec), "economic_date" => js(econ), "rate_code" => js(rc), "revenue_net_minor" => js(&net), "rule_code" => js(&rule_code), "sales_book_group" => js(grp)];
        self.emit(("sale_vat", "vat_payable", kvo), (1, paid, vat), m)?;
        self.process_ozon(line, fp)
    }

    fn process_line(&mut self, line: &JObj) -> Result<(), PackErr> {
        let (fp, op) = (req_ne(line, "fingerprint")?, req_ne(line, "operation")?);
        match op {
            "SALE" => self.process_sale(line, fp)?,
            "POINTS_PREMIUM" => {
                let rd = req_ne(line, "redemptionDate")?;
                let pts = self.money(line, "redeemedPoints")?;
                chk_date(rd)?;
                let ok = rd <= self.p("ozon_points_offset_until")? && pts > 0;
                chk(ok, "bad points premium")?;
                let doc = opt_str(line, "documentRef")?.unwrap_or("");
                self.emit_premium((fp, rd, doc), pts, opt_str(line, "vatRateCode")?)?;
            }
            "RETURN" => {
                let paid = self.money(line, "buyerPaid")?.abs();
                let rc = req_ne(line, "vatRateCode")?;
                let b2c = req_ne(line, "buyerSegment")? == "B2C_KVO26";
                let (kvo, basis) = if b2c {
                    (self.p("kvo_return_retail")?, "RETAIL_RETURN_17")
                } else {
                    (self.p("kvo_return_upd")?, "UKD_502_18")
                };
                let vat = self.rate_vat(paid, rc)?.0;
                let m = jmap!["fingerprint" => js(fp), "base_kind" => js("RETURN"), "basis" => js(basis), "rate_code" => js(rc)];
                self.emit(("return_vat", "vat_payable", kvo), (-1, paid, vat), m)?;
            }
            "PENALTY" => {
                let amt = self.opt_money(line, "netForPay")?.unwrap_or(0).abs();
                let m = jmap!["fingerprint" => js(fp), "base_kind" => js("PENALTY"), "basis" => js("NON_DEDUCTIBLE_PENALTY"), "nu_expense_minor" => js("0"), "is_tax_deductible" => JVal::Bool(false)];
                self.emit(("penalty_expense", "other_expense", ""), (1, amt, 0), m)?;
            }
            "LOSS_COMPENSATION" => {
                let amt = self.opt_money(line, "netForPay")?.unwrap_or(0).abs();
                let m = jmap!["fingerprint" => js(fp), "base_kind" => js("LOSS_COMPENSATION"), "basis" => js("LOSS_COMPENSATION"), "vat_exempt_art39" => JVal::Bool(true)];
                self.emit(("loss_compensation", "other_income", ""), (1, amt, 0), m)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// Execute `ru.marketplace.seller_tax` on one host-prefetched JCS snapshot.
pub fn run(snapshot_jcs: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let parsed = parse_json(snapshot_jcs)?;
    let root = as_obj(&parsed, "seller_tax_snapshot")?;
    let mut eng = Engine::parse(root)?;
    let mut ordered = BTreeMap::new();
    for raw in req_arr(root, "lines")? {
        let obj = as_obj(raw, "line")?;
        let fp = req_ne(obj, "fingerprint")?;
        chk(
            ordered.insert(fp, obj).is_none(),
            "duplicate line fingerprint",
        )?;
    }
    for (_, line) in ordered {
        eng.process_line(line)?;
    }
    match root.get("wb_reward") {
        None | Some(JVal::Null) => {}
        Some(wb) => eng.process_wb(as_obj(wb, "wb_reward")?)?,
    }
    Ok(eng.out)
}
