//! Universal filing-unit supersession, OSNO catch-up ISF outbox, and backdated reassessment.
use super::cash::SelectedCash;
use super::onboarding::{Decision, assessment_facts};
use super::*;
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, jcs_sha256_hex};
use aifina_tax::domain::quote::rule_hash;

pub(crate) const CATCHUP_ISF_TOPIC: &str = "ru.usn.osno_catchup_isf";
const Q_UNITS: &str = "SELECT id,superseded_by_id,effective_from,effective_to,CAST(superseded_at_ms AS TEXT) AS sup FROM tax_filing_unit WHERE org_id=$1 AND tenant_id=$2";
const Q_EV: &str =
    "SELECT filing_unit_id FROM tax_event WHERE org_id=$1 AND tenant_id=$2 AND id=$3 LIMIT 1";
const Q_OLD: &str = "SELECT jurisdiction_id,superseded_by_id FROM tax_filing_unit WHERE org_id=$1 AND tenant_id=$2 AND id=$3";
const Q_RULE: &str = "SELECT id FROM tax_rule WHERE org_id=$1 AND pack_install_id=$2 AND rule_code=$3 AND superseded_at IS NULL ORDER BY CASE WHEN valid_from<=$4 AND (valid_to IS NULL OR valid_to>$4) THEN 0 ELSE 1 END,valid_from DESC LIMIT 1";
const Q_CLOSE: &str = "UPDATE tax_filing_unit SET effective_to=$3,superseded_at_ms=$4,superseded_by_id=$5 WHERE org_id=$1 AND id=$2";
const Q_LOCKS: &str = "SELECT reporting_period,CAST(period_start AS TEXT) AS ps,CAST(period_end AS TEXT) AS pe FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_end>=$3 AND lock_status='OPEN' ORDER BY period_start";
const Q_ILK: &str = "INSERT INTO tax_period_lock (id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES ($1,$2,$3,$4,$5,$6,'OPEN',$7,$8)";
const Q_IST: &str = "INSERT INTO tax_threshold_state (id,org_id,filing_unit_id,jurisdiction_id,rule_id,window_key,gross_amount_minor,tx_count,threshold_minor,status,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,0,$8,$9,$10)";
const Q_OSEL: &str = "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic=$2";
const Q_OINS: &str = "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)";
const Q_DLK: &str = "SELECT id FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_start<=$3 AND period_end>=$3 LIMIT 1";
const Q_PEX: &str = "SELECT id FROM tax_amendment_proposal WHERE org_id=$1 AND event_id=$2 AND proposed_snapshot_hash=$3 LIMIT 1";
const Q_PIN: &str = "INSERT INTO tax_amendment_proposal (id,org_id,event_id,period_lock_id,pack_sha256,rule_snapshot_hash,proposed_snapshot_hash,recorded_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)";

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

fn sv(xs: &[&str]) -> Vec<Param> {
    xs.iter().map(|s| (*s).into()).collect()
}
fn rg<'a>(r: &'a Row, k: &str) -> Option<&'a str> {
    r.get(k).map(String::as_str)
}
async fn qs<D: TaxStorePort>(db: &mut D, q: &str, p: &[&str]) -> Result<Vec<Row>> {
    db.rows(q, sv(p)).await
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
    kind == "cash_refund"
        && gross < 0
        && ok
        && ((cur == "EXEMPT_145" && vat == 0) || (cur != "EXEMPT_145" && vat <= 0))
}
pub(super) fn regime_vat_mode(code: &str) -> Option<&'static str> {
    (code == "ru_osno_vat_22")
        .then_some("OSNO")
        .or_else(|| mode(code))
}

fn walk(rows: &[Row], s: &TaxId) -> Result<Vec<TaxId>> {
    let mut root = s.as_str();
    while let Some(r) = rows
        .iter()
        .find(|r| rg(r, "superseded_by_id") == Some(root))
    {
        let Some(id) = rg(r, "id").filter(|&x| x != root) else {
            break;
        };
        root = id;
    }
    let (mut ids, mut cur) = (vec![TaxId::parse(root).map_err(invalid)?], root);
    while let Some(r) = rows.iter().find(|r| rg(r, "id") == Some(cur)) {
        let Some(n) = rg(r, "superseded_by_id").filter(|x| !x.is_empty()) else {
            break;
        };
        let id = TaxId::parse(n).map_err(invalid)?;
        if ids.contains(&id) {
            break;
        }
        ids.push(id);
        cur = n;
    }
    if !ids.contains(s) {
        ids.push(s.clone());
    }
    Ok(ids)
}
pub(super) async fn lineage<D: TaxStorePort>(
    db: &mut D,
    c: &TenantCtx,
    s: &TaxId,
) -> Result<Vec<TaxId>> {
    walk(
        &qs(db, Q_UNITS, &[c.org_id.as_str(), c.tenant_id.as_str()]).await?,
        s,
    )
}
pub(super) async fn resolve_for_date<D: TaxStorePort>(
    db: &mut D,
    c: &TenantCtx,
    s: &TaxId,
    d: BusinessDate,
) -> Result<TaxId> {
    let rows = qs(db, Q_UNITS, &[c.org_id.as_str(), c.tenant_id.as_str()]).await?;
    let (ds, mut cand) = (d.to_string(), None);
    for id in walk(&rows, s)? {
        let Some(r) = rows.iter().find(|r| rg(r, "id") == Some(id.as_str())) else {
            continue;
        };
        if field(r, "effective_from")? <= ds.as_str()
            && rg(r, "effective_to").is_none_or(|t| ds.as_str() < t)
        {
            if r.get("sup").is_none() {
                return Ok(id);
            }
            cand = Some(id);
        }
    }
    Ok(cand.unwrap_or_else(|| s.clone()))
}
pub(super) async fn resolve_event_unit<D: TaxStorePort>(
    db: &mut D,
    c: &TenantCtx,
    s: &TaxId,
    ev: &TaxId,
) -> Result<(TaxId, Vec<TaxId>)> {
    let ch = lineage(db, c, s).await?;
    let p = [c.org_id.as_str(), c.tenant_id.as_str(), ev.as_str()];
    if let Some(r) = qs(db, Q_EV, &p).await?.first() {
        let id = TaxId::parse(field(r, "filing_unit_id")?).map_err(invalid)?;
        if ch.contains(&id) {
            return Ok((id, ch));
        }
    }
    Ok((s.clone(), ch))
}
pub(super) async fn replay_booked<D: TaxStorePort>(
    db: &mut D,
    c: &TenantCtx,
    req_u: &TaxId,
    src: &Row,
    sel: Option<&SelectedCash>,
    d: BusinessDate,
    now: i64,
) -> Result<Option<String>> {
    let Some(cash) = sel else { return Ok(None) };
    let mut ps = sv(&[c.org_id.as_str(), cash.entry.as_str(), c.tenant_id.as_str()]);
    ps.push(now.into());
    let rows = db
        .rows(include_str!("sql/replay_booked_cash.sql"), ps)
        .await?;
    let Some(r) = rows.first() else {
        return Ok(None);
    };
    let f = |k| field(r, k);
    if f("filing_unit_id")? != req_u.as_str() {
        return Err(conflict("cash already booked by another filing unit"));
    }
    let ok = number(r, "inc")? == cash.income.minor
        && f("operation_date")? == d.to_string()
        && f("currency_code")? == cash.income.currency.as_str()
        && f("primary_doc_ref_text")? == field(src, "number")?
        && f("pack_sha256")? == cash.policy.pack_sha256
        && f("rule_snapshot_hash")? == cash.policy.rule_snapshot_hash
        && f("source_doc_id")? == cash.document.as_str();
    if !ok {
        return Err(invalid("cash receipt differs from committed quote"));
    }
    Ok(Some(f("tax_event_id")?.to_owned()))
}
pub(super) async fn after_commit<D: TaxStorePort>(
    db: &mut D,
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
        apply(db, c.unit, c, dec, tr).await?;
    }
    reassess(db, host, c, dec, tr).await
}

async fn enqueue_isf<D: TaxStorePort>(
    db: &mut D,
    org: &str,
    old_u: &TaxId,
    nu: &TaxId,
    es: &str,
    tr: Tr<'_>,
    now: i64,
) -> Result<()> {
    for row in qs(db, Q_OSEL, &[org, CATCHUP_ISF_TOPIC]).await? {
        let b: Value = parse(field(&row, "payload_jcs")?)?;
        if b["filingUnitId"] == old_u.as_str() && b["effectiveFrom"] == es {
            return Ok(());
        }
    }
    let body = json!({"orgId":org,"filingUnitId":old_u,"supersededByUnitId":nu,"effectiveFrom":es,"triggerEventDate":tr.0,"triggerTaxEventId":tr.1,"sourceEntryId":tr.2,"packSha256":tr.3,"ruleSnapshotHash":tr.4});
    let pay = canonicalize_jcs_string(&body).map_err(invalid)?;
    let eid = TaxId::generate().to_string();
    let mut op = sv(&[&eid, org, CATCHUP_ISF_TOPIC, &pay]);
    op.push(now.into());
    db.execute(Q_OINS, op).await?;
    Ok(())
}

async fn apply<D: TaxStorePort>(
    db: &mut D,
    old_u: &TaxId,
    c: &CommitCtx<'_>,
    dec: &Decision,
    tr: Tr<'_>,
) -> Result<TaxId> {
    let (org, ten) = (c.ctx.org_id.as_str(), c.ctx.tenant_id.as_str());
    let (eff, es) = (dec.effective_from, dec.effective_from.to_string());
    let old = one(db, Q_OLD, sv(&[org, ten, old_u.as_str()])).await?;
    if let Some(ex) = rg(&old, "superseded_by_id").filter(|s| !s.is_empty()) {
        let next = TaxId::parse(ex).map_err(invalid)?;
        if dec.lost_usn {
            enqueue_isf(db, org, old_u, &next, &es, tr, c.now).await?;
        }
        return Ok(next);
    }
    let base = match dec.vat_mode.as_str() {
        "USN_VAT_5" => "ru_usn_vat_5",
        "USN_VAT_7" => "ru_usn_vat_7",
        "GENERAL_22" => "ru_usn_vat_general",
        "EXEMPT_145" => "ru_usn_vat_exempt",
        "OSNO" => "ru_osno_vat_22",
        _ => return Err(invalid("unsupported successor VAT mode")),
    };
    let pref = if eff.inner().year() >= 2027 && base != "ru_osno_vat_22" {
        format!("{base}_2027")
    } else {
        base.into()
    };
    let ps = &c.pack.data.presets;
    let pr = ps
        .iter()
        .find(|x| x.code == pref)
        .or_else(|| ps.iter().find(|x| x.code == base))
        .ok_or_else(|| invalid("missing successor preset in active pack"))?;
    let (jur, pid) = (field(&old, "jurisdiction_id")?, c.pack.id.as_str());
    let rid = field(
        &one(db, Q_RULE, sv(&[org, pid, &pr.threshold_rule, &es])).await?,
        "id",
    )?
    .to_owned();
    let ar = c
        .pack
        .data
        .rules
        .iter()
        .filter(|r| r.valid_from <= eff && r.valid_to.is_none_or(|d| d > eff));
    let hash = rule_hash(ar).unwrap_or_else(|_| tr.4.to_owned());
    let (reg, nu) = (TaxId::generate(), TaxId::generate());
    let cfg = canonicalize_jcs_string(&json!({"openingIncome": dec.ytd_income_ex_vat}))
        .map_err(invalid)?;
    let mut rp: Vec<Param> = vec![reg.as_str().into(), org.into(), c.now.into()];
    rp.extend(sv(&[&pr.code, pid, jur, &pr.name, &pr.tax_family]));
    rp.extend(sv(&[
        &pr.accounting_basis,
        &pr.deduction_mode,
        &pr.filing_cadence,
        &es,
        &cfg,
    ]));
    db.execute(include_str!("sql/insert_successor_regime.sql"), rp)
        .await?;
    let mut up = sv(&[nu.as_str(), reg.as_str(), &es]);
    up.push(c.now.into());
    up.extend(sv(&[org, ten, old_u.as_str()]));
    db.execute(include_str!("sql/insert_successor_unit.sql"), up)
        .await?;
    let mut cp = sv(&[org, old_u.as_str(), &es]);
    cp.extend([c.now.into(), nu.as_str().into()]);
    db.execute(Q_CLOSE, cp).await?;
    let mut periods: Vec<(String, String, String)> = Vec::new();
    for r in &qs(db, Q_LOCKS, &[org, old_u.as_str(), &es]).await? {
        periods.push((
            field(r, "reporting_period")?.to_owned(),
            field(r, "ps")?.max(&es).to_owned(),
            field(r, "pe")?.to_owned(),
        ));
    }
    if periods.is_empty() {
        let d = eff.inner();
        let q = (d.month() - 1) / 3 + 1;
        let md = ["03-31", "06-30", "09-30", "12-31"][(q - 1).clamp(0, 3) as usize];
        periods.push((
            format!("{:04}-Q{q}", d.year()),
            es.clone(),
            format!("{:04}-{md}", d.year()),
        ));
    }
    let (ytd, sha) = (
        dec.ytd_income_ex_vat.minor,
        field(c.pack_row, "content_sha256")?,
    );
    let st = if ytd > pr.threshold.minor {
        "BREACHED"
    } else {
        "BELOW"
    };
    for (w, s0, e0) in periods {
        let (lid, tid) = (TaxId::generate().to_string(), TaxId::generate().to_string());
        db.execute(
            Q_ILK,
            sv(&[&lid, org, nu.as_str(), &w, &s0, &e0, sha, &hash]),
        )
        .await?;
        let mut sp = sv(&[&tid, org, nu.as_str(), jur, &rid, &w]);
        sp.extend([
            ytd.into(),
            pr.threshold.minor.into(),
            st.into(),
            c.now.into(),
        ]);
        db.execute(Q_IST, sp).await?;
    }
    if dec.lost_usn {
        enqueue_isf(db, org, old_u, &nu, &es, tr, c.now).await?;
    }
    Ok(nu)
}

async fn reassess<D: TaxStorePort>(
    db: &mut D,
    host: &impl PackHost,
    c: &CommitCtx<'_>,
    dec: &Decision,
    tr: Tr<'_>,
) -> Result<()> {
    let (org, ch) = (c.ctx.org_id.as_str(), lineage(db, c.ctx, c.unit).await?);
    let mut lp = sv(&[org, c.ctx.tenant_id.as_str()]);
    lp.extend([
        i64::from(tr.0.inner().year()).into(),
        tr.0.to_string().into(),
    ]);
    let rows = db
        .rows(include_str!("sql/later_cash_entries.sql"), lp)
        .await?;
    let (mut ytd, mut m_now) = (dec.ytd_income_ex_vat.minor, dec.vat_mode.clone());
    let (mut pend, mut cur_u) = (None::<(BusinessDate, String)>, c.unit.clone());
    let elected = c.settings["usnVatElection"].as_str();
    for row in &rows {
        let f = |k| field(row, k);
        let row_u = f("filing_unit_id")?;
        if !ch.iter().any(|x| x.as_str() == row_u) {
            continue;
        }
        let (rd, rm) = (
            BusinessDate::parse(f("operation_date")?).map_err(invalid)?,
            f("vat_mode")?,
        );
        ytd = ytd
            .checked_add(number(row, "income")?)
            .ok_or_else(|| invalid("backdated overflow"))?;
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
        let prior = c.prior.map(|v| mk_money(v, c.ccy)).transpose()?;
        let mut batch = json!({"operation":"ASSESS","event_date":rd,"current_vat_mode":m_now,"chosen_vat_mode":ch_m,"cash_receipt":mk_money(0,c.ccy)?,"prior_year_income":prior,"ytd_before_receipt":mk_money(ytd,c.ccy)?});
        assessment_facts(c.settings, &mut batch, c.ccy)?;
        let res: Vec<Decision> = c
            .pack
            .run(db, host, c.ctx, c.now, "RU_USN_THRESHOLD_EVAL", batch)
            .await?;
        let [recalc] = res.as_slice() else {
            return Err(invalid("expected one reassessment"));
        };
        let (ev_id, sha, rh) = (
            f("tax_event_id")?,
            f("pack_sha256")?,
            f("rule_snapshot_hash")?,
        );
        if recalc.vat_mode != m_now {
            cur_u = apply(
                db,
                &cur_u,
                c,
                recalc,
                (rd, ev_id, f("source_entry_id")?, sha, rh),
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
            let ds = rd.to_string();
            if let Some(lock) = qs(db, Q_DLK, &[org, row_u, &ds]).await?.first() {
                let pb = json!({"backdatedTriggerEventId":tr.1,"eventId":ev_id,"priorVatMode":rm,"recalculatedVatMode":recalc.vat_mode,"effectiveFrom":recalc.effective_from,"recalculatedYtdMinor":ytd.to_string()});
                let prop = jcs_sha256_hex(&pb).map_err(invalid)?;
                if qs(db, Q_PEX, &[org, ev_id, &prop]).await?.is_empty() {
                    let pid = TaxId::generate().to_string();
                    let mut pp = sv(&[&pid, org, ev_id, field(lock, "id")?, sha, rh, &prop]);
                    pp.push(c.now.into());
                    db.execute(Q_PIN, pp).await?;
                }
            }
        }
    }
    Ok(())
}
