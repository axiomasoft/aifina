//! Universal filing-unit supersession, OSNO catch-up ISF outbox, and backdated reassessment.
use super::cash::SelectedCash;
use super::onboarding::{Decision, assessment_facts};
use super::*;
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, jcs_sha256_hex};
use aifina_tax::domain::quote::rule_hash;

pub(crate) const CATCHUP_ISF_TOPIC: &str = "ru.usn.osno_catchup_isf";
const Q_EV: &str =
    "SELECT filing_unit_id FROM tax_event WHERE org_id=$1 AND tenant_id=$2 AND id=$3 LIMIT 1";
const Q_OLD: &str = "SELECT u.jurisdiction_id,u.superseded_by_id,u.effective_from,CAST(r.config_json AS TEXT) AS config FROM tax_filing_unit u JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3";
const Q_RULE: &str = "SELECT id FROM tax_rule WHERE org_id=$1 AND pack_install_id=$2 AND rule_code=$3 AND superseded_at IS NULL ORDER BY CASE WHEN valid_from<=$4 AND (valid_to IS NULL OR valid_to>$4) THEN 0 ELSE 1 END,valid_from DESC LIMIT 1";
const Q_CLOSE: &str = "UPDATE tax_filing_unit SET effective_to=$3,superseded_by_id=$4,superseded_at_ms=$5 WHERE org_id=$1 AND id=$2";
const Q_LOCKS: &str = "SELECT reporting_period,CAST(period_start AS TEXT) AS ps,CAST(period_end AS TEXT) AS pe FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_end>=$3 AND lock_status='OPEN' ORDER BY period_start";
const Q_ILK: &str = "INSERT INTO tax_period_lock (id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES ($1,$2,$3,$4,$5,$6,'OPEN',$7,$8)";
const Q_IST: &str = "INSERT INTO tax_threshold_state (id,org_id,filing_unit_id,jurisdiction_id,rule_id,window_key,status,gross_amount_minor,tx_count,threshold_minor,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,0,$9,$10)";
const Q_OSEL: &str = "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic=$2";
const Q_OINS: &str = "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)";
const Q_DLK: &str = "SELECT id FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_start<=$3 AND period_end>=$3 LIMIT 1";
const Q_PEX: &str = "SELECT id FROM tax_amendment_proposal WHERE org_id=$1 AND event_id=$2 AND proposed_snapshot_hash=$3 LIMIT 1";
const Q_PIN: &str = "INSERT INTO tax_amendment_proposal (id,org_id,event_id,period_lock_id,pack_sha256,rule_snapshot_hash,proposed_snapshot_hash,recorded_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)";
const MODES: [(&str, &str); 5] = [
    ("USN_VAT_5", "ru_usn_vat_5"),
    ("USN_VAT_7", "ru_usn_vat_7"),
    ("GENERAL_22", "ru_usn_vat_general"),
    ("EXEMPT_145", "ru_usn_vat_exempt"),
    ("OSNO", "ru_osno_vat_22"),
];

pub(super) struct CommitCtx<'a> {
    pub ctx: &'a TenantCtx,
    pub unit: &'a TaxId,
    pub pack_row: &'a Row,
    pub pack: &'a Installed,
    pub period: &'a Row,
    pub settings: &'a Value,
    pub prior: Option<i64>,
    pub current: &'a str,
    pub date: BusinessDate,
    pub event_id: &'a str,
    pub entry: &'a str,
    pub ccy: &'a str,
    pub now: i64,
}
type Tr<'a> = (BusinessDate, &'a str, &'a str, &'a str, &'a str);
fn rg<'a>(r: &'a Row, k: &str) -> Option<&'a str> {
    r.get(k).map(String::as_str)
}
fn nid() -> String {
    TaxId::generate().to_string()
}
fn sv(a: &[&str], n: &[i64]) -> Vec<Param> {
    a.iter()
        .map(|s| (*s).into())
        .chain(n.iter().map(|&v| v.into()))
        .collect()
}
async fn qr(db: &mut impl TaxStorePort, q: &str, a: &[&str], n: &[i64]) -> Result<Vec<Row>> {
    db.rows(q, sv(a, n)).await
}
async fn ex(db: &mut impl TaxStorePort, q: &str, a: &[&str], n: &[i64]) -> Result<()> {
    db.execute(q, sv(a, n)).await?;
    Ok(())
}
pub(super) fn map_lock_err(e: ProblemDetails) -> ProblemDetails {
    if !e.detail.contains("special VAT election is locked") {
        return e;
    }
    ProblemDetails::from_code("aifina.tax.usn_special_vat_lock_12q", e.detail).with_status(422)
}
pub(super) fn apply_lock_overrides(
    b: &mut Value,
    q: Option<i64>,
    f: Option<bool>,
    u: Option<bool>,
) {
    if let Some(n) = q {
        b["completed_special_quarters"] = json!(n);
    }
    if let Some(v) = f {
        b["first_special_election"] = json!(v);
    }
    if let Some(v) = u {
        b["exit_window_used"] = json!(v);
    }
}
pub(super) fn refund_allowed(kind: &str, cur: &str, gross: i64, vat: i64) -> bool {
    let ok = matches!(cur, "EXEMPT_145" | "USN_VAT_5" | "USN_VAT_7" | "GENERAL_22");
    kind == "cash_refund" && gross < 0 && ok && vat <= 0 && (cur != "EXEMPT_145" || vat == 0)
}
pub(super) fn regime_vat_mode(code: &str) -> Option<&'static str> {
    (code == "ru_osno_vat_22")
        .then_some("OSNO")
        .or_else(|| mode(code))
}
async fn lin(db: &mut impl TaxStorePort, c: &TenantCtx, s: &TaxId) -> Result<Vec<Row>> {
    let a = [c.org_id.as_str(), c.tenant_id.as_str(), s.as_str()];
    qr(db, include_str!("sql/unit_lineage.sql"), &a, &[]).await
}
pub(super) async fn lineage(
    db: &mut impl TaxStorePort,
    c: &TenantCtx,
    s: &TaxId,
) -> Result<Vec<TaxId>> {
    let mut ids = Vec::new();
    for r in &lin(db, c, s).await? {
        ids.push(TaxId::parse(field(r, "id")?).map_err(invalid)?);
    }
    if !ids.contains(s) {
        ids.push(s.clone());
    }
    Ok(ids)
}
pub(super) async fn resolve_for_date(
    db: &mut impl TaxStorePort,
    c: &TenantCtx,
    s: &TaxId,
    d: BusinessDate,
) -> Result<TaxId> {
    let (ds, mut cand) = (d.to_string(), None);
    for r in &lin(db, c, s).await? {
        let ok = field(r, "effective_from")? <= ds.as_str()
            && rg(r, "effective_to").is_none_or(|t| ds.as_str() < t);
        if ok {
            let id = TaxId::parse(field(r, "id")?).map_err(invalid)?;
            if r.get("sup").is_none() {
                return Ok(id);
            }
            cand = Some(id);
        }
    }
    Ok(cand.unwrap_or_else(|| s.clone()))
}
pub(super) async fn resolve_event_unit(
    db: &mut impl TaxStorePort,
    c: &TenantCtx,
    s: &TaxId,
    ev: &TaxId,
) -> Result<(TaxId, Vec<TaxId>)> {
    let ch = lineage(db, c, s).await?;
    let a = [c.org_id.as_str(), c.tenant_id.as_str(), ev.as_str()];
    if let Some(r) = qr(db, Q_EV, &a, &[]).await?.first() {
        let id = TaxId::parse(field(r, "filing_unit_id")?).map_err(invalid)?;
        if ch.contains(&id) {
            return Ok((id, ch));
        }
    }
    Ok((s.clone(), ch))
}
pub(super) async fn replay_booked(
    db: &mut impl TaxStorePort,
    c: &TenantCtx,
    req_u: &TaxId,
    src: &Row,
    sel: Option<&SelectedCash>,
    d: BusinessDate,
    now: i64,
) -> Result<Option<String>> {
    let Some(cash) = sel else { return Ok(None) };
    let a = [c.org_id.as_str(), cash.entry.as_str(), c.tenant_id.as_str()];
    let rows = qr(db, include_str!("sql/replay_booked_cash.sql"), &a, &[now]).await?;
    let Some(r) = rows.first() else {
        return Ok(None);
    };
    if field(r, "filing_unit_id")? != req_u.as_str() {
        return Err(conflict("cash already booked by another filing unit"));
    }
    let (ds, p) = (d.to_string(), &cash.policy);
    let cols = [
        ("operation_date", ds.as_str()),
        ("currency_code", cash.income.currency.as_str()),
        ("primary_doc_ref_text", field(src, "number")?),
        ("pack_sha256", p.pack_sha256.as_str()),
        ("rule_snapshot_hash", p.rule_snapshot_hash.as_str()),
        ("source_doc_id", cash.document.as_str()),
    ];
    if number(r, "inc")? != cash.income.minor || cols.iter().any(|&(k, v)| rg(r, k) != Some(v)) {
        return Err(invalid("cash receipt differs from committed quote"));
    }
    Ok(Some(field(r, "tax_event_id")?.into()))
}
pub(super) async fn after_commit(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    c: &CommitCtx<'_>,
    dec: &Decision,
) -> Result<()> {
    let tr = (
        c.date,
        c.event_id,
        c.entry,
        field(c.period, "pack_sha256")?,
        field(c.period, "rule_snapshot_hash")?,
    );
    if dec.vat_mode != c.current {
        c.apply(db, c.unit, dec, tr).await?;
    }
    c.reassess(db, host, dec, tr).await
}
impl CommitCtx<'_> {
    async fn isf(
        &self,
        db: &mut impl TaxStorePort,
        old_u: &TaxId,
        nu: &TaxId,
        es: &str,
        tr: Tr<'_>,
    ) -> Result<()> {
        let org = self.ctx.org_id.as_str();
        for row in qr(db, Q_OSEL, &[org, CATCHUP_ISF_TOPIC], &[]).await? {
            let b: Value = parse(field(&row, "payload_jcs")?)?;
            if b["filingUnitId"] == old_u.as_str() && b["effectiveFrom"] == es {
                return Ok(());
            }
        }
        let body = json!({"orgId":org,"filingUnitId":old_u,"supersededByUnitId":nu,"effectiveFrom":es,"triggerEventDate":tr.0,"triggerTaxEventId":tr.1,"sourceEntryId":tr.2,"packSha256":tr.3,"ruleSnapshotHash":tr.4});
        let pay = canonicalize_jcs_string(&body).map_err(invalid)?;
        let id = nid();
        ex(
            db,
            Q_OINS,
            &[&id, org, CATCHUP_ISF_TOPIC, &pay],
            &[self.now],
        )
        .await
    }
    async fn apply(
        &self,
        db: &mut impl TaxStorePort,
        old_u: &TaxId,
        dec: &Decision,
        tr: Tr<'_>,
    ) -> Result<TaxId> {
        let (org, ten) = (self.ctx.org_id.as_str(), self.ctx.tenant_id.as_str());
        let (eff, es) = (dec.effective_from, dec.effective_from.to_string());
        let old = one(db, Q_OLD, sv(&[org, ten, old_u.as_str()], &[])).await?;
        if let Some(id) = rg(&old, "superseded_by_id").filter(|s| !s.is_empty()) {
            let next = TaxId::parse(id).map_err(invalid)?;
            if dec.lost_usn {
                self.isf(db, old_u, &next, &es, tr).await?;
            }
            return Ok(next);
        }
        let base = MODES
            .iter()
            .find(|(k, _)| *k == dec.vat_mode)
            .map(|(_, v)| *v)
            .ok_or_else(|| invalid("unsupported mode"))?;
        let pref = if eff.inner().year() >= 2027 && base != "ru_osno_vat_22" {
            format!("{base}_2027")
        } else {
            base.into()
        };
        let ps = &self.pack.data.presets;
        let pr = ps
            .iter()
            .find(|x| x.code == pref)
            .or_else(|| ps.iter().find(|x| x.code == base))
            .ok_or_else(|| invalid("missing preset"))?;
        let (jur, pid) = (field(&old, "jurisdiction_id")?, self.pack.id.as_str());
        let rrow = one(db, Q_RULE, sv(&[org, pid, &pr.threshold_rule, &es], &[])).await?;
        let rid = field(&rrow, "id")?.to_owned();
        let ar = self
            .pack
            .data
            .rules
            .iter()
            .filter(|r| r.valid_from <= eff && r.valid_to.is_none_or(|d| d > eff));
        let hash = rule_hash(ar).unwrap_or_else(|_| tr.4.to_owned());
        let (reg, nu) = (TaxId::generate(), TaxId::generate());
        let of = BusinessDate::parse(field(&old, "effective_from")?).map_err(invalid)?;
        let cfg = if eff.inner().year() == of.inner().year() {
            field(&old, "config")?.to_owned()
        } else {
            canonicalize_jcs_string(&json!({"openingIncome": mk_money(0, self.ccy)?}))
                .map_err(invalid)?
        };
        let ra = [
            reg.as_str(),
            org,
            &pr.code,
            pid,
            jur,
            &pr.name,
            &pr.tax_family,
            &pr.accounting_basis,
            &pr.deduction_mode,
            &pr.filing_cadence,
            &es,
            &cfg,
        ];
        ex(
            db,
            include_str!("sql/insert_successor_regime.sql"),
            &ra,
            &[self.now],
        )
        .await?;
        let ua = [nu.as_str(), reg.as_str(), &es, org, ten, old_u.as_str()];
        ex(
            db,
            include_str!("sql/insert_successor_unit.sql"),
            &ua,
            &[self.now],
        )
        .await?;
        ex(
            db,
            Q_CLOSE,
            &[org, old_u.as_str(), &es, nu.as_str()],
            &[self.now],
        )
        .await?;
        let mut periods = Vec::new();
        for r in &qr(db, Q_LOCKS, &[org, old_u.as_str(), &es], &[]).await? {
            periods.push((
                field(r, "reporting_period")?.to_owned(),
                field(r, "ps")?.max(&es).to_owned(),
                field(r, "pe")?.to_owned(),
            ));
        }
        if periods.is_empty() {
            let (d, md) = (eff.inner(), ["03-31", "06-30", "09-30", "12-31"]);
            let q = (d.month() - 1) / 3 + 1;
            periods.push((
                format!("{:04}-Q{q}", d.year()),
                es.clone(),
                format!("{:04}-{}", d.year(), md[(q - 1).clamp(0, 3) as usize]),
            ));
        }
        let (ytd, sha) = (
            dec.ytd_income_ex_vat.minor,
            field(self.pack_row, "content_sha256")?,
        );
        let st = if ytd > pr.threshold.minor {
            "BREACHED"
        } else {
            "BELOW"
        };
        for (w, s0, e0) in periods {
            let (id1, id2) = (nid(), nid());
            let a1 = [&id1, org, nu.as_str(), &w, &s0, &e0, sha, &hash];
            let a2 = [&id2, org, nu.as_str(), jur, &rid, &w, st];
            ex(db, Q_ILK, &a1, &[]).await?;
            ex(db, Q_IST, &a2, &[ytd, pr.threshold.minor, self.now]).await?;
        }
        if dec.lost_usn {
            self.isf(db, old_u, &nu, &es, tr).await?;
        }
        Ok(nu)
    }
    async fn reassess(
        &self,
        db: &mut impl TaxStorePort,
        host: &impl PackHost,
        dec: &Decision,
        tr: Tr<'_>,
    ) -> Result<()> {
        let org = self.ctx.org_id.as_str();
        let ch = lineage(db, self.ctx, self.unit).await?;
        let mut lp = sv(
            &[org, self.ctx.tenant_id.as_str()],
            &[i64::from(tr.0.inner().year())],
        );
        lp.push(tr.0.to_string().into());
        let rows = db
            .rows(include_str!("sql/later_cash_entries.sql"), lp)
            .await?;
        let (mut ytd, mut m_now) = (dec.ytd_income_ex_vat.minor, dec.vat_mode.clone());
        let (mut pend, mut cur_u) = (None::<(BusinessDate, String)>, self.unit.clone());
        let elected = self.settings["usnVatElection"].as_str();
        for row in &rows {
            let row_u = field(row, "filing_unit_id")?;
            if !ch.iter().any(|x| x.as_str() == row_u) {
                continue;
            }
            let rd = BusinessDate::parse(field(row, "operation_date")?).map_err(invalid)?;
            let rm = field(row, "vat_mode")?;
            ytd = ytd
                .checked_add(number(row, "income")?)
                .ok_or_else(|| invalid("overflow"))?;
            if let Some((eff, ref m)) = pend
                && rd >= eff
            {
                m_now = m.clone();
            }
            let ch_m = if m_now == "EXEMPT_145" {
                elected.unwrap_or(&m_now)
            } else {
                &m_now
            };
            let prior = self.prior.map(|v| mk_money(v, self.ccy)).transpose()?;
            let mut b = json!({"operation":"ASSESS","event_date":rd,"current_vat_mode":m_now,"chosen_vat_mode":ch_m,"cash_receipt":mk_money(0,self.ccy)?,"prior_year_income":prior,"ytd_before_receipt":mk_money(ytd,self.ccy)?});
            assessment_facts(self.settings, &mut b, self.ccy)?;
            let res: Vec<Decision> = self
                .pack
                .run(db, host, self.ctx, self.now, "RU_USN_THRESHOLD_EVAL", b)
                .await?;
            let [recalc] = res.as_slice() else {
                return Err(invalid("expected one"));
            };
            let (ev, sha, rh) = (
                field(row, "tax_event_id")?,
                field(row, "pack_sha256")?,
                field(row, "rule_snapshot_hash")?,
            );
            if recalc.vat_mode != m_now {
                cur_u = self
                    .apply(
                        db,
                        &cur_u,
                        recalc,
                        (rd, ev, field(row, "source_entry_id")?, sha, rh),
                    )
                    .await?;
                pend = Some((recalc.effective_from, recalc.vat_mode.clone()));
                if recalc.effective_from <= rd {
                    m_now = recalc.vat_mode.clone();
                }
            }
            if pend
                .as_ref()
                .is_some_and(|(e, m)| rd >= *e && rm != m.as_str())
                || recalc.vat_mode != rm
            {
                let rds = rd.to_string();
                if let Some(lock) = qr(db, Q_DLK, &[org, row_u, &rds], &[]).await?.first() {
                    let pb = json!({"backdatedTriggerEventId":tr.1,"eventId":ev,"priorVatMode":rm,"recalculatedVatMode":recalc.vat_mode,"effectiveFrom":recalc.effective_from,"recalculatedYtdMinor":ytd.to_string()});
                    let prop = jcs_sha256_hex(&pb).map_err(invalid)?;
                    if qr(db, Q_PEX, &[org, ev, &prop], &[]).await?.is_empty() {
                        let pa = [&nid(), org, ev, field(lock, "id")?, sha, rh, &prop];
                        ex(db, Q_PIN, &pa, &[self.now]).await?;
                    }
                }
            }
        }
        Ok(())
    }
}
