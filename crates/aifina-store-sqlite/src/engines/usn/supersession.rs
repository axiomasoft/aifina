//! Universal filing-unit supersession, OSNO catch-up ISF outbox, and backdated reassessment.
use super::cash::{Commit, SelectedCash};
use super::onboarding::{Decision, assessment_facts};
use super::*;
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, jcs_sha256_hex};
use aifina_tax::domain::quote::rule_hash;
pub(crate) const CATCHUP_ISF_TOPIC: &str = "ru.usn.osno_catchup_isf";
const SQLS: &str = include_str!("sql/supersession.sql");
type Dt = BusinessDate;
type Tr<'a> = (Dt, &'a str, &'a str, &'a str, &'a str);
type C<'a> = CommitCtx<'a>;
type T<'a> = &'a TenantCtx;
type I<'a> = &'a TaxId;
pub(super) struct CommitCtx<'a>(
    pub T<'a>,
    pub I<'a>,
    pub &'a Row,
    pub &'a Installed,
    pub &'a Row,
    pub &'a Value,
    pub (Option<i64>, &'a str, Dt, &'a str, &'a str, &'a str, i64),
);
fn sq(k: &str) -> Result<&'static str> {
    let mut it = SQLS.lines();
    it.find(|l| l.strip_prefix("-- @") == Some(k));
    it.next().ok_or_else(|| invalid(k))
}
fn sv(a: &[&str], n: &[i64]) -> Vec<Param> {
    let s = a.iter().map(|&v| v.into());
    s.chain(n.iter().map(|&v| v.into())).collect()
}
pub(super) fn map_lock_err(e: ProblemDetails) -> ProblemDetails {
    if !e.detail.contains("special VAT election is locked") {
        return e;
    }
    ProblemDetails::from_code("aifina.tax.usn_special_vat_lock_12q", e.detail).with_status(422)
}
pub(super) fn apply_lock_overrides(b: &mut Value, r: &Commit) {
    let mut set = |k, v: Option<Value>| {
        if let Some(v) = v {
            b[k] = v;
        }
    };
    set(
        "completed_special_quarters",
        r.completed_special_quarters.map(Into::into),
    );
    set(
        "first_special_election",
        r.first_special_election.map(Into::into),
    );
    set("exit_window_used", r.exit_window_used.map(Into::into));
}
pub(super) struct Store<'a, D>(pub &'a mut D);
pub(super) fn on<D: TaxStorePort>(db: &mut D) -> Store<'_, D> {
    Store(db)
}
impl<D: TaxStorePort> Store<'_, D> {
    async fn qr(&mut self, k: &str, a: &[&str]) -> Result<Vec<Row>> {
        self.0.rows(sq(k)?, sv(a, &[])).await
    }
    async fn ex(&mut self, k: &str, a: &[&str], n: &[i64]) -> Result<()> {
        self.0.execute(sq(k)?, sv(a, n)).await.map(|_| ())
    }
    pub(super) async fn hist_delta(&mut self, o: &str, s: &str, d: Dt) -> Result<i64> {
        let (ds, y) = (d.to_string(), i64::from(d.inner().year()));
        number(
            &one(self.0, sq("hd")?, sv(&[o, s, &ds], &[y])).await?,
            "delta",
        )
    }
    async fn lin(&mut self, c: T<'_>, s: I<'_>) -> Result<Vec<Row>> {
        let p = sv(&[c.org_id.as_str(), c.tenant_id.as_str(), s.as_str()], &[]);
        self.0.rows(include_str!("sql/unit_lineage.sql"), p).await
    }
    pub(super) async fn lineage(&mut self, c: T<'_>, s: I<'_>) -> Result<Vec<TaxId>> {
        let pid = |r: &Row| TaxId::parse(field(r, "id")?).map_err(invalid);
        let rows = self.lin(c, s).await?;
        let mut ids: Vec<TaxId> = rows.iter().map(pid).collect::<Result<_>>()?;
        if !ids.contains(s) {
            ids.push(s.clone());
        }
        Ok(ids)
    }
    pub(super) async fn for_date(&mut self, c: T<'_>, s: I<'_>, d: Dt) -> Result<TaxId> {
        let (ds, mut cand) = (d.to_string(), None);
        for r in &self.lin(c, s).await? {
            let to = r.get("effective_to").map(String::as_str);
            if field(r, "effective_from")? <= ds.as_str() && to.is_none_or(|t| ds.as_str() < t) {
                let id = TaxId::parse(field(r, "id")?).map_err(invalid)?;
                if r.get("sup").is_none() {
                    return Ok(id);
                }
                cand = Some(id);
            }
        }
        Ok(cand.unwrap_or_else(|| s.clone()))
    }
    pub(super) async fn event_unit(
        &mut self,
        c: T<'_>,
        s: I<'_>,
        e: I<'_>,
    ) -> Result<(TaxId, Vec<TaxId>)> {
        let ch = self.lineage(c, s).await?;
        let a = [c.org_id.as_str(), c.tenant_id.as_str(), e.as_str()];
        if let Some(r) = self.qr("ev", &a).await?.first() {
            let id = TaxId::parse(field(r, "filing_unit_id")?).map_err(invalid)?;
            if ch.contains(&id) {
                return Ok((id, ch));
            }
        }
        Ok((s.clone(), ch))
    }
    pub(super) async fn replay(
        &mut self,
        c: T<'_>,
        u: I<'_>,
        src: &Row,
        x: &SelectedCash,
        t: (Dt, i64),
    ) -> Result<Option<String>> {
        let (ds, p, num) = (t.0.to_string(), &x.policy, field(src, "number")?);
        let mut a = vec![c.org_id.as_str(), x.entry.as_str(), c.tenant_id.as_str()];
        a.extend([&ds, x.income.currency.as_str(), num, &p.pack_sha256]);
        a.extend([p.rule_snapshot_hash.as_str(), x.document.as_str()]);
        let q = include_str!("sql/replay_booked_cash.sql");
        let rows = self.0.rows(q, sv(&a, &[t.1, x.income.minor])).await?;
        let Some(r) = rows.first() else {
            return Ok(None);
        };
        if field(r, "filing_unit_id")? != u.as_str() {
            return Err(conflict("cash already booked by another filing unit"));
        }
        if field(r, "ok")? != "1" {
            return Err(invalid("cash receipt differs from committed quote"));
        }
        Ok(Some(field(r, "tax_event_id")?.into()))
    }
    pub(super) async fn after_commit(
        &mut self,
        h: &impl PackHost,
        c: &C<'_>,
        d: &Decision,
    ) -> Result<()> {
        let (m, p) = (c.6, c.4);
        let (sha, rh) = (field(p, "pack_sha256")?, field(p, "rule_snapshot_hash")?);
        let tr = (m.2, m.3, m.4, sha, rh);
        if d.vat_mode != m.1 {
            self.apply(c, c.1, d, tr).await?;
        }
        self.reassess(h, c, d, tr).await
    }
    async fn isf(&mut self, c: &C<'_>, u: [I<'_>; 2], es: &str, tr: Tr<'_>) -> Result<()> {
        let org = c.0.org_id.as_str();
        for row in self.qr("osel", &[org, CATCHUP_ISF_TOPIC]).await? {
            let b: Value = parse(field(&row, "payload_jcs")?)?;
            if b["filingUnitId"] == u[0].as_str() && b["effectiveFrom"] == es {
                return Ok(());
            }
        }
        let body = json!({"orgId":org,"filingUnitId":u[0],"supersededByUnitId":u[1],"effectiveFrom":es,"triggerEventDate":tr.0,"triggerTaxEventId":tr.1,"sourceEntryId":tr.2,"packSha256":tr.3,"ruleSnapshotHash":tr.4});
        let id = TaxId::generate().to_string();
        let pay = canonicalize_jcs_string(&body).map_err(invalid)?;
        let a = [id.as_str(), org, CATCHUP_ISF_TOPIC, &pay];
        self.ex("oins", &a, &[c.6.6]).await
    }
    async fn apply(&mut self, c: &C<'_>, ou: I<'_>, d: &Decision, tr: Tr<'_>) -> Result<TaxId> {
        let (org, ten) = (c.0.org_id.as_str(), c.0.tenant_id.as_str());
        let (eff, now, es) = (d.effective_from, c.6.6, d.effective_from.to_string());
        let old = one(self.0, sq("old")?, sv(&[org, ten, ou.as_str()], &[])).await?;
        if let Some(id) = old.get("superseded_by_id").filter(|s| !s.is_empty()) {
            let next = TaxId::parse(id).map_err(invalid)?;
            if d.lost_usn {
                self.isf(c, [ou, &next], &es, tr).await?;
            }
            return Ok(next);
        }
        let base = match d.vat_mode.as_str() {
            "USN_VAT_5" => "ru_usn_vat_5",
            "USN_VAT_7" => "ru_usn_vat_7",
            "GENERAL_22" => "ru_usn_vat_general",
            "EXEMPT_145" => "ru_usn_vat_exempt",
            "OSNO" => "ru_osno_vat_22",
            _ => return Err(invalid("mode")),
        };
        let y27 = eff.inner().year() >= 2027 && base != "ru_osno_vat_22";
        let pref = if y27 {
            format!("{base}_2027")
        } else {
            base.into()
        };
        let f = |k: &str| c.3.data.presets.iter().find(|x| x.code == k);
        let pr = f(&pref).or_else(|| f(base)).ok_or_else(|| invalid("p"))?;
        let (jur, pid) = (field(&old, "jurisdiction_id")?, c.3.id.as_str());
        let rp = sv(&[org, pid, &pr.threshold_rule, &es], &[]);
        let rid = field(&one(self.0, sq("rule")?, rp).await?, "id")?.to_owned();
        let flt = |r: &&aifina_tax::domain::quote::Rule| {
            r.valid_from <= eff && r.valid_to.is_none_or(|x| x > eff)
        };
        let hash = rule_hash(c.3.data.rules.iter().filter(flt)).unwrap_or_else(|_| tr.4.to_owned());
        let (reg, nu) = (TaxId::generate(), TaxId::generate());
        let of = Dt::parse(field(&old, "effective_from")?).map_err(invalid)?;
        let cfg = if eff.inner().year() == of.inner().year() {
            field(&old, "config")?.to_owned()
        } else {
            let j = json!({"openingIncome": mk_money(0, c.6.5)?, "openingStart": eff});
            canonicalize_jcs_string(&j).map_err(invalid)?
        };
        let (rs, ns, os) = (reg.as_str(), nu.as_str(), ou.as_str());
        let mut ra = vec![rs, org, &pr.code, pid, jur, &pr.name, &pr.tax_family];
        ra.extend([pr.accounting_basis.as_str(), &pr.deduction_mode]);
        ra.extend([pr.filing_cadence.as_str(), &es, &cfg]);
        self.ex("reg", &ra, &[now]).await?;
        let ua = [ns, rs, &es, org, ten, os];
        self.ex("unit", &ua, &[now]).await?;
        self.ex("close", &[org, os, &es, ns], &[now]).await?;
        let mut periods = Vec::new();
        for r in &self.qr("locks", &[org, os, &es]).await? {
            let (w, s0) = (field(r, "reporting_period")?, field(r, "ps")?.max(&es));
            periods.push((w.to_owned(), s0.to_owned(), field(r, "pe")?.into()));
        }
        if periods.is_empty() {
            let (dt, md) = (eff.inner(), ["03-31", "06-30", "09-30", "12-31"]);
            let q = (dt.month() - 1) / 3 + 1;
            let end = format!("{:04}-{}", dt.year(), md[(q - 1).clamp(0, 3) as usize]);
            periods.push((format!("{:04}-Q{q}", dt.year()), es.clone(), end));
        }
        let (sha, ytd) = (field(c.2, "content_sha256")?, d.ytd_income_ex_vat.minor);
        let st = ["BELOW", "BREACHED"][usize::from(ytd > pr.threshold.minor)];
        for (w, s0, e0) in periods {
            let (i1, i2) = (TaxId::generate().to_string(), TaxId::generate().to_string());
            let a1 = [i1.as_str(), org, ns, &w, &s0, &e0, sha, &hash];
            let a2 = [i2.as_str(), org, ns, jur, &rid, &w, st];
            self.ex("ilk", &a1, &[]).await?;
            self.ex("ist", &a2, &[ytd, pr.threshold.minor, now]).await?;
        }
        if d.lost_usn {
            self.isf(c, [ou, &nu], &es, tr).await?;
        }
        Ok(nu)
    }
    async fn reassess(
        &mut self,
        h: &impl PackHost,
        c: &C<'_>,
        d: &Decision,
        tr: Tr<'_>,
    ) -> Result<()> {
        let (org, ten, ccy, now) = (c.0.org_id.as_str(), c.0.tenant_id.as_str(), c.6.5, c.6.6);
        let ch = self.lineage(c.0, c.1).await?;
        let mut lp = sv(&[org, ten], &[i64::from(tr.0.inner().year())]);
        lp.push(tr.0.to_string().into());
        let q = include_str!("sql/later_cash_entries.sql");
        let rows = self.0.rows(q, lp).await?;
        let (mut ytd, mut m_now) = (d.ytd_income_ex_vat.minor, d.vat_mode.clone());
        let (mut pend, mut cur_u) = (None::<(Dt, String)>, c.1.clone());
        let elected = c.5["usnVatElection"].as_str();
        for row in &rows {
            let row_u = field(row, "filing_unit_id")?;
            if !ch.iter().any(|x| x.as_str() == row_u) {
                continue;
            }
            let rd = Dt::parse(field(row, "operation_date")?).map_err(invalid)?;
            let (rm, inc) = (field(row, "vat_mode")?, number(row, "income")?);
            ytd = ytd.checked_add(inc).ok_or_else(|| invalid("overflow"))?;
            if let Some((_, m)) = pend.as_ref().filter(|(e, _)| rd >= *e) {
                m_now = m.clone();
            }
            let ch_m = if m_now == "EXEMPT_145" {
                elected.unwrap_or(&m_now)
            } else {
                &m_now
            };
            let prior = c.6.0.map(|v| mk_money(v, ccy)).transpose()?;
            let mut b = json!({"operation":"ASSESS","event_date":rd,"current_vat_mode":m_now,"chosen_vat_mode":ch_m,"cash_receipt":mk_money(0,ccy)?,"prior_year_income":prior,"ytd_before_receipt":mk_money(ytd,ccy)?});
            assessment_facts(c.5, &mut b, ccy)?;
            let pc = "RU_USN_THRESHOLD_EVAL";
            let res: Vec<Decision> = c.3.run(self.0, h, c.0, now, pc, b).await?;
            let [recalc] = res.as_slice() else {
                return Err(invalid("expected one"));
            };
            let (ev, sha) = (field(row, "tax_event_id")?, field(row, "pack_sha256")?);
            let rh = field(row, "rule_snapshot_hash")?;
            if recalc.vat_mode != m_now {
                let se = field(row, "source_entry_id")?;
                cur_u = self.apply(c, &cur_u, recalc, (rd, ev, se, sha, rh)).await?;
                pend = Some((recalc.effective_from, recalc.vat_mode.clone()));
                if recalc.effective_from <= rd {
                    m_now = recalc.vat_mode.clone();
                }
            }
            let chg = pend
                .as_ref()
                .is_some_and(|(e, m)| rd >= *e && rm != m.as_str());
            if !(chg || recalc.vat_mode != rm) {
                continue;
            }
            let rds = rd.to_string();
            if let Some(lock) = self.qr("dlk", &[org, row_u, &rds]).await?.first() {
                let pb = json!({"backdatedTriggerEventId":tr.1,"eventId":ev,"priorVatMode":rm,"recalculatedVatMode":recalc.vat_mode,"effectiveFrom":recalc.effective_from,"recalculatedYtdMinor":ytd.to_string()});
                let prop = jcs_sha256_hex(&pb).map_err(invalid)?;
                if self.qr("pex", &[org, ev, &prop]).await?.is_empty() {
                    let id = TaxId::generate().to_string();
                    let a = [id.as_str(), org, ev, field(lock, "id")?, sha, rh, &prop];
                    self.ex("pin", &a, &[now]).await?;
                }
            }
        }
        Ok(())
    }
}
