//! Dual-track EAEU compliance routing, 180-day 0% VAT lifecycle, and report projection.
mod expiry;
use super::*;
use crate::engines::eaeu::{EaeuCompliancePolicy, classify_line, queue_status_code};
use aifina_config_marketplaces::compliance::{
    DayKind, QueueStatus, ZeroRateTracker, cancel_on_return, verify_track_disjointness,
};
use aifina_core::{CurrencyCode, Money};
use aifina_partners::radar_projector::{OrgRadarSignalV1, PrecloseLight};
use aifina_tax::domain::pack::PackData;

pub(super) const CONFIRM_0VAT: &str = "sellers.eaeu.confirm_0vat";
pub(super) const SWEEP_180D: &str = "sellers.eaeu.sweep_180d";
pub(super) const RETURN_CANCEL: &str = "sellers.eaeu.return_cancel";
pub(super) const SUBMIT_STATFORM: &str = "sellers.eaeu.submit_statform";
pub(super) const SUBMIT_KND1151088: &str = "sellers.eaeu.submit_knd1151088";

// Studio actions use two segments. Resolve only the declared filing actions.
fn canonical_command(key: &str) -> &str {
    match key {
        "sellers_eaeu.submit_statform" => SUBMIT_STATFORM,
        "sellers_eaeu.submit_knd1151088" => SUBMIT_KND1151088,
        _ => key,
    }
}

pub(super) fn ability(key: &str) -> Option<&'static str> {
    match canonical_command(key) {
        CONFIRM_0VAT | SWEEP_180D | RETURN_CANCEL => Some("sellers.report.post"),
        SUBMIT_STATFORM | SUBMIT_KND1151088 => Some(crate::engines::tks::approval::ABILITY),
        _ => None,
    }
}
pub(super) async fn dispatch(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    key: &str,
    p: &Value,
    now: i64,
) -> Result<String> {
    if p.get("orgId").is_some_and(|id| id != ctx.org_id.as_str()) {
        return Err(invalid("foreign organization").with_status(403));
    }
    match canonical_command(key) {
        CONFIRM_0VAT => confirm_0vat(db, ctx, p).await,
        SWEEP_180D => sweep_180d(db, ctx, p, now).await,
        RETURN_CANCEL => return_cancel(db, ctx, p).await,
        SUBMIT_STATFORM => super::eaeu_submit::submit_statform(db, ctx, p, now).await,
        SUBMIT_KND1151088 => super::eaeu_submit::submit_knd1151088(db, ctx, p, now).await,
        _ => Err(invalid("unknown EAEU seller command")),
    }
}
pub(super) async fn enqueue_outbox(
    db: &mut impl TaxStorePort,
    meta: (&str, &str, &str),
    jcs: &str,
    now: i64,
) -> Result<()> {
    let (org, id, topic) = meta;
    let s = "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,$3,$4,'PENDING',$5,$5)";
    db.execute(s, bind![id, org, topic, jcs, now]).await?;
    Ok(())
}
pub(super) fn jcs(v: &Value) -> Result<String> {
    canonicalize_jcs_string(v).map_err(invalid)
}
pub(super) async fn load_policy(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    unit: Option<&str>,
) -> Result<(EaeuCompliancePolicy, PrefixedUlid)> {
    let (org, ten) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
    let s1 = "SELECT i.pack_data_jcs,i.jurisdiction_id FROM tax_filing_unit u JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id JOIN tax_pack_install i ON i.org_id=u.org_id AND i.tenant_id=u.tenant_id AND i.id=r.pack_install_id WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3 ORDER BY u.recorded_at_ms DESC LIMIT 1";
    let s2 = "SELECT pack_data_jcs,jurisdiction_id FROM tax_pack_install WHERE org_id=$1 AND tenant_id=$2 AND status='ACTIVE' ORDER BY activated_at_ms DESC,id DESC LIMIT 1";
    let row = match unit {
        Some(u) => one(db, s1, bind![org, ten, u]).await?,
        None => one(db, s2, bind![org, ten]).await?,
    };
    let data: PackData = serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?;
    let pol = EaeuCompliancePolicy::from_pack_data(&data)?;
    Ok((pol, field(&row, "jurisdiction_id")?))
}
async fn load_calendar(
    db: &mut impl TaxStorePort,
    jur: &PrefixedUlid,
    now: i64,
) -> Result<BTreeMap<BusinessDate, DayKind>> {
    let s = "SELECT cal_date,day_kind FROM ref_production_calendar WHERE jurisdiction_id=$1 AND valid_from<=cal_date AND (valid_to IS NULL OR valid_to>cal_date) AND recorded_at<=$2 AND (superseded_at IS NULL OR superseded_at>$2) ORDER BY cal_date";
    let mut cal = BTreeMap::new();
    for r in db.rows(s, bind![jur.as_str(), now]).await? {
        let k = match r["day_kind"].as_str() {
            "WORKING" => DayKind::Working,
            "SHORTENED" => DayKind::Shortened,
            "HOLIDAY" | "WEEKEND" | "NON_WORKING" => DayKind::NonWorking,
            _ => return Err(invalid("unknown calendar day")),
        };
        cal.insert(field(&r, "cal_date")?, k);
    }
    Ok(cal)
}
fn parse_status(raw: &str) -> Result<QueueStatus> {
    match raw {
        "PENDING" | "PENDING_180D" => Ok(QueueStatus::Pending),
        "EXEMPT_FILED_BY_MP" => Ok(QueueStatus::ExemptFiledByMarketplace),
        "SUBMITTED" => Ok(QueueStatus::Submitted),
        "CONFIRMED_0VAT" => Ok(QueueStatus::ConfirmedZeroRate),
        "PENDING_CANCELLATION_ON_RETURN" => Ok(QueueStatus::PendingCancellationOnReturn),
        "EXPIRED_RECALC_22VAT" => Ok(QueueStatus::ExpiredRecalcTax),
        _ => Err(invalid("unknown EAEU queue status")),
    }
}
fn fallback_code(
    p: &EaeuCompliancePolicy,
    l: &ReportLine,
    reg: &str,
    d: Option<&str>,
) -> Result<String> {
    let c = l
        .vat_rate_code
        .as_deref()
        .filter(|x| p.fallback_rate(x).is_ok())
        .or(d)
        .unwrap_or(match reg {
            "USN_5" => "USN_5",
            "USN_7" => "USN_7",
            "OSNO_10" => "OSNO_10",
            _ => "OSNO_22",
        });
    p.fallback_rate(c)?;
    Ok(c.to_owned())
}
pub(super) fn opt_s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
pub(super) fn req_id(v: &Value, k: &str) -> Result<PrefixedUlid> {
    PrefixedUlid::parse(opt_s(v, k).ok_or_else(|| invalid(k))?).map_err(invalid)
}
fn opt_de<T: serde::de::DeserializeOwned>(v: &Value, k: &str) -> Result<Option<T>> {
    v.get(k)
        .map(|x| serde_json::from_value(x.clone()))
        .transpose()
        .map_err(invalid)
}
fn parse_date(v: &Value, k: &str) -> Result<BusinessDate> {
    serde_json::from_value(v[k].clone()).map_err(invalid)
}
fn tracker_from_row(r: &Row, p: &EaeuCompliancePolicy) -> Result<ZeroRateTracker> {
    let base = Money::new(field(r, "base")?, field(r, "currency")?).map_err(invalid)?;
    let rate = p.fallback_rate(&r["fallback_vat_rate_code"])?;
    ZeroRateTracker::new(field(r, "shipment_date")?, base, rate, &p.windows)
}

/// Classifies cross-border EAEU report lines on `sellers.report.post` and upserts queue/165NK rows.
pub(super) async fn route_report_lines(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    h: &Row,
    p: &Value,
    now: i64,
) -> Result<()> {
    let (wb_rt, cal_id): (Option<u8>, Option<PrefixedUlid>) = (
        opt_de(p, "wbReportType")?,
        opt_de(p, "calendarJurisdictionId")?,
    );
    let org = ctx.org_id.as_str();
    let staged = rows::staged_lines(db, org, &h["id"]).await?;
    let eaeu: Vec<_> = staged
        .into_iter()
        .filter(|(_, l)| {
            l.destination_country.is_some()
                || wb_rt == Some(2)
                || l.buyer_segment.starts_with("EAEU_")
        })
        .collect();
    if eaeu.is_empty() {
        return Ok(());
    }
    let (pol, jur) = load_policy(db, ctx, opt_s(p, "filingUnitId")).await?;
    let cal = load_calendar(db, cal_id.as_ref().unwrap_or(&jur), now).await?;
    let mut cls = Vec::with_capacity(eaeu.len());
    for (id, l) in &eaeu {
        cls.push((id.as_str(), l, classify_line(&pol, l, wb_rt, &cal)?));
    }
    verify_track_disjointness(cls.iter().map(|(id, _, c)| (*id, &c.routed)))?;
    for (id, _, _) in &cls {
        db.lock(org, id).await?;
    }
    let ccy: CurrencyCode = field(h, "currency")?;
    let def_reg = opt_s(p, "sellerTaxRegime").unwrap_or("OSNO");
    let def_rc = opt_s(p, "fallbackVatRateCode");
    let od = |d: Option<BusinessDate>| d.map(|v| v.to_string()).unwrap_or_default();
    // One read of the report's already-routed lines instead of a lookup per line (one round trip
    // per EAEU line on PG); served by `mkt_line_report_idx` and `mkt_eaeu_queue_line_uq`.
    let routed = "SELECT q.report_line_id,q.compliance_track FROM mkt_eaeu_customs_stat_queue q JOIN mkt_seller_report_line l ON l.org_id=q.org_id AND l.id=q.report_line_id WHERE q.org_id=$1 AND l.report_id=$2";
    let prev_tracks: BTreeMap<String, String> = db
        .rows(routed, bind![org, h["id"].as_str()])
        .await?
        .iter()
        .map(|r| Ok((field(r, "report_line_id")?, field(r, "compliance_track")?)))
        .collect::<Result<_>>()?;
    let qsql = "INSERT INTO mkt_eaeu_customs_stat_queue(org_id,id,report_line_id,eaeu_country_code,compliance_track,tnved_10_code,gross_weight_mg,notification_date,upd_7d_due_on,fts_statform_10wd_due_on,knd1151088_due_on,sla_due_on,vat_0pct_180d_confirm_due,status,created_at) VALUES($1,$2,$3,$4,$5,NULLIF($6,''),CASE WHEN $7 THEN $8 ELSE NULL END,NULLIF($9,''),NULLIF($10,''),NULLIF($11,''),NULLIF($12,''),$13,NULLIF($14,''),$15,$16) ON CONFLICT (org_id,report_line_id) DO NOTHING";
    let ssql = "INSERT INTO mkt_eaeu_import_statement_165nk(org_id,id,queue_id,report_line_id,shipment_date,confirm_due_on,seller_tax_regime,fallback_vat_rate_code,export_base_minor,currency,status,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'PENDING_180D',$11) ON CONFLICT (org_id,report_line_id) DO NOTHING";
    for (lid, l, c) in cls {
        let tr = c.track_code();
        if let Some(prev) = prev_tracks.get(lid) {
            if prev != tr {
                return Err(invalid("incompatible compliance track change").with_status(409));
            }
            continue;
        }
        let qid = PrefixedUlid::generate("eae").map_err(invalid)?;
        let hw = Param::Bool(l.gross_weight_mg.is_some());
        let wv = Param::Int(l.gross_weight_mg.unwrap_or(0));
        let (cc, tn, r) = (
            c.country.iso2.as_str(),
            l.commodity_code.as_deref().unwrap_or(""),
            &c.routed,
        );
        let (nd, bd) = (od(l.notification_date), od(r.buyout_due_on));
        let (sd, id_) = (od(r.customs_stat_due_on), od(r.import_declaration_due_on));
        let (sla, vd, st) = (
            r.sla_due_on.to_string(),
            od(r.zero_rate_confirm_due_on),
            c.status_code(),
        );
        let mut qa = bind![org, qid.as_str(), lid, cc, tr, tn, hw, wv];
        qa.extend(bind![nd, bd, sd, id_, sla, vd, st, now]);
        if db.execute(qsql, qa).await? == 0 {
            let winner = one(db, "SELECT compliance_track FROM mkt_eaeu_customs_stat_queue WHERE org_id=$1 AND report_line_id=$2", bind![org, lid]).await?;
            if winner["compliance_track"] != tr {
                return Err(invalid("incompatible compliance track change").with_status(409));
            }
            continue;
        }
        if c.requires_165nk_tracker {
            let ship = l
                .economic_date
                .or(l.sale_economic_date)
                .ok_or_else(|| invalid("date"))?;
            l.check_currency(ccy)?;
            let bm = l.buyer_paid.unwrap_or(l.net_for_pay).minor;
            let reg = l.tax_regime_at_sale.as_deref().unwrap_or(def_reg);
            let rc = fallback_code(&pol, l, reg, def_rc)?;
            let base = Money::new(bm, ccy).map_err(invalid)?;
            let zt = ZeroRateTracker::new(ship, base, pol.fallback_rate(&rc)?, &pol.windows)?;
            let sid = PrefixedUlid::generate("imp").map_err(invalid)?;
            let (s1, s2) = (ship.to_string(), zt.confirm_due_on.to_string());
            let mut sa = bind![org, sid.as_str(), qid.as_str(), lid, s1, s2];
            sa.extend(bind![reg, rc, bm, ccy.as_str(), now]);
            changed(db.execute(ssql, sa).await?)?;
        }
    }
    Ok(())
}

fn changed(rows: u64) -> Result<()> {
    require(rows == 1, "compliance state changed").map_err(|e| e.with_status(409))
}

fn cabinet(p: &Value, row: &Row) -> Result<()> {
    if p.get("cabinetId")
        .is_some_and(|id| id != row["seller_cabinet_id"].as_str())
    {
        return Err(invalid("foreign cabinet").with_status(403));
    }
    Ok(())
}

async fn return_cancel(db: &mut impl SellerWriter, ctx: &TenantCtx, p: &Value) -> Result<String> {
    let (org, qid) = (ctx.org_id.as_str(), req_id(p, "queueId")?);
    db.lock(org, qid.as_str()).await?;
    let s = "SELECT q.status,q.fts_reg_number,l.seller_cabinet_id FROM mkt_eaeu_customs_stat_queue q JOIN mkt_seller_report_line l ON l.org_id=q.org_id AND l.id=q.report_line_id WHERE q.org_id=$1 AND q.id=$2";
    let q = one(db, s, bind![org, qid.as_str()]).await?;
    cabinet(p, &q)?;
    let prev = q.get("fts_reg_number").map(String::as_str);
    if opt_s(p, "previousFtsRegNo").is_some_and(|v| Some(v) != prev) {
        return Err(invalid("registration mismatch").with_status(409));
    }
    let (ns, sup) = cancel_on_return(parse_status(&q["status"])?, prev)?;
    let nc = queue_status_code(ns);
    let u = "UPDATE mkt_eaeu_customs_stat_queue SET status=$3,supersedes_fts_reg_no=$4 WHERE org_id=$1 AND id=$2 AND status=$5";
    changed(
        db.execute(
            u,
            bind![org, qid.as_str(), nc, sup.as_str(), q["status"].as_str()],
        )
        .await?,
    )?;
    jcs(&json!({"aggregateId":qid,"queueId":qid,"status":nc,"supersedesFtsRegNo":sup}))
}

async fn locked(db: &mut impl SellerWriter, org: &str, id: &str) -> Result<Row> {
    db.lock(org, id).await?;
    one(db,"SELECT s.id,s.queue_id,s.shipment_date,s.confirm_due_on,s.seller_tax_regime,s.fallback_vat_rate_code,CAST(s.export_base_minor AS TEXT) AS base,s.currency,s.status,l.seller_cabinet_id,q.status AS queue_status
        FROM mkt_eaeu_import_statement_165nk s JOIN mkt_eaeu_customs_stat_queue q ON q.org_id=s.org_id AND q.id=s.queue_id AND q.report_line_id=s.report_line_id
        JOIN mkt_seller_report_line l ON l.org_id=s.org_id AND l.id=s.report_line_id
        WHERE s.org_id=$1 AND s.id=$2",bind![org,id]).await
}

async fn confirm_0vat(db: &mut impl SellerWriter, ctx: &TenantCtx, p: &Value) -> Result<String> {
    let org = ctx.org_id.as_str();
    let id = if p.get("statementId").is_some() {
        req_id(p, "statementId")?
    } else {
        let qid = req_id(p, "queueId")?;
        field(
            &one(
                db,
                "SELECT id FROM mkt_eaeu_import_statement_165nk WHERE org_id=$1 AND queue_id=$2",
                bind![org, qid.as_str()],
            )
            .await?,
            "id",
        )?
    };
    let r = locked(db, org, id.as_str()).await?;
    cabinet(p, &r)?;
    if p.get("queueId")
        .is_some_and(|id| id != r["queue_id"].as_str())
        || r["status"] != "PENDING_180D"
        || !matches!(r["queue_status"].as_str(), "PENDING" | "SUBMITTED")
    {
        return Err(invalid("statement mismatch or already decided").with_status(409));
    }
    let on = parse_date(p, "confirmedOn")?;
    let lref = opt_s(p, "fnsStatementListRef").ok_or_else(|| invalid("fnsStatementListRef"))?;
    let (pol, _) = load_policy(db, ctx, None).await?;
    let mut tr = tracker_from_row(&r, &pol)?;
    require(
        tr.confirm_due_on.to_string() == r["confirm_due_on"],
        "changed confirmation window",
    )?;
    tr.confirm(on, lref)?;
    let d = on.inner();
    let qtr = format!("{}-Q{}", d.year(), (d.month() - 1) / 3 + 1);
    require(
        p.get("vatSection4Quarter")
            .is_none_or(|v| v == qtr.as_str()),
        "wrong VAT quarter",
    )
    .map_err(|e| e.with_status(422))?;
    let u1 = "UPDATE mkt_eaeu_import_statement_165nk SET status='CONFIRMED_0VAT',fns_statement_list_ref=$3,confirmed_on=$4,vat_section4_quarter=$5 WHERE org_id=$1 AND id=$2 AND status='PENDING_180D'";
    let (rid, qid_s, on_s) = (r["id"].as_str(), r["queue_id"].as_str(), on.to_string());
    changed(
        db.execute(u1, bind![org, rid, lref, on_s, qtr.as_str()])
            .await?,
    )?;
    let u2 = "UPDATE mkt_eaeu_customs_stat_queue SET status='CONFIRMED_0VAT' WHERE org_id=$1 AND id=$2 AND status IN ('PENDING','SUBMITTED')";
    changed(db.execute(u2, bind![org, qid_s]).await?)?;
    jcs(
        &json!({"aggregateId":rid,"statementId":rid,"queueId":qid_s,"status":"CONFIRMED_0VAT","fnsStatementListRef":lref,"confirmedOn":on,"vatSection4Quarter":qtr}),
    )
}

async fn sweep_180d(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    p: &Value,
    now: i64,
) -> Result<String> {
    let as_of = parse_date(p, "asOf")?;
    let org = ctx.org_id.as_str();
    db.lock(org, SWEEP_180D).await?;
    let mut calculator = None;
    let q_org = "SELECT name FROM core_organization WHERE id=$1";
    let name = one(db, q_org, bind![org]).await?["name"].clone();
    let s = "SELECT id FROM mkt_eaeu_import_statement_165nk WHERE org_id=$1 AND status='PENDING_180D' AND confirm_due_on<$2 ORDER BY id";
    let firm = opt_s(p, "partnerFirmId")
        .map(str::to_owned)
        .unwrap_or_else(|| ctx.tenant_id.to_string());
    let mut decisions = Vec::new();
    let u1 = "UPDATE mkt_eaeu_import_statement_165nk SET status='EXPIRED_RECALC_22VAT',recalc_vat_minor=$3,recalc_penalty_minor=$6,recalc_account_code=$4,radar_signal_event_id=$5 WHERE org_id=$1 AND id=$2 AND status='PENDING_180D'";
    let u2 = "UPDATE mkt_eaeu_customs_stat_queue SET status='EXPIRED_RECALC_22VAT' WHERE org_id=$1 AND id=$2 AND status IN ('PENDING','SUBMITTED')";
    for candidate in db.rows(s, bind![org, as_of.to_string()]).await? {
        let r = locked(db, org, &candidate["id"]).await?;
        if r["status"] != "PENDING_180D"
            || !matches!(r["queue_status"].as_str(), "PENDING" | "SUBMITTED")
        {
            continue;
        }
        cabinet(p, &r)?;
        let calc = match &mut calculator {
            Some(c) => c,
            None => calculator.insert(expiry::Calculator::load(db, ctx, now).await?),
        };
        let pol = &calc.policy;
        let mut tr = tracker_from_row(&r, pol)?;
        require(
            tr.confirm_due_on.to_string() == r["confirm_due_on"],
            "changed confirmation window",
        )?;
        let Some((_, tax, role)) = tr.evaluate_expiry(as_of, &pol.windows)? else {
            continue;
        };
        let (penalty, digest, segments) = calc.calculate(&r["shipment_date"], as_of, tax)?;
        decisions.push((r, tax, role, penalty, digest, segments));
    }
    // Validate every snapshot before writing. Transaction locks cover both passes.
    let mut exp = Vec::with_capacity(decisions.len());
    for (r, tax, role, penalty, digest, segments) in decisions {
        let eid = PrefixedUlid::generate("evt").map_err(invalid)?;
        let sig: OrgRadarSignalV1 = serde_json::from_value(json!({"partnerFirmId":firm,"orgId":org,"orgDisplayName":name,"taxRegimeCode":r["seller_tax_regime"],"sourceHlc":format!("{now:020}:{eid}"),"signalSeq":now.max(0),"ensFreeSaldoMinor":0,"authorityDemandMinWorkdays":null,"bankStatementLagDays":0,"unpostedEdoOcrCount":0,"payrollNextEnsDueOn":null,"turnoverThresholdBps":0,"monthCloseStep":11,"precloseLight":PrecloseLight::Red,"mtdUhoCount":0,"urgencyScore":100})).map_err(invalid)?;
        sig.validate().map_err(invalid)?;
        let body = canonicalize_jcs_string(&sig).map_err(invalid)?;
        let (rid, qid_s, es, rl) = (
            r["id"].as_str(),
            r["queue_id"].as_str(),
            eid.as_str(),
            role.as_str(),
        );
        changed(
            db.execute(u1, bind![org, rid, tax.minor, rl, es, penalty.minor])
                .await?,
        )?;
        changed(db.execute(u2, bind![org, qid_s]).await?)?;
        enqueue_outbox(db, (org, es, "org.radar.signal.v1"), &body, now).await?;
        exp.push(json!({"statementId":rid,"queueId":qid_s,"status":"EXPIRED_RECALC_22VAT","recalcVat":WireMoney::from(tax),"recalcPenalty":WireMoney::from(penalty),"ruleDigest":digest,"segmentTotals":segments,"recalcAccountCode":role,"radarSignalEventId":eid}));
    }
    jcs(&json!({"aggregateId":ctx.org_id,"asOf":as_of,"expiredCount":exp.len(),"expired":exp}))
}

// Studio grids require snake_case keys. Reuse the serialized report values, including nulls.
fn add_studio_columns(rows: &mut [Value], columns: &[(&str, &str)]) {
    for row in rows {
        for &(alias, field) in columns {
            row[alias] = row[field].clone();
        }
    }
}

/// Returns `(eaeuQueue, vatZeroTracker)` arrays projected for `sellers.report.get`.
pub(super) async fn report_projection(
    db: &mut impl TaxStorePort,
    org: &str,
    report: &str,
) -> Result<(Value, Value)> {
    let qsql = "SELECT q.id,q.report_line_id,q.eaeu_country_code,q.compliance_track,q.tnved_10_code,CAST(q.gross_weight_mg AS TEXT) AS w,q.notification_date,q.upd_7d_due_on,q.fts_statform_10wd_due_on,q.knd1151088_due_on,q.sla_due_on,q.vat_0pct_180d_confirm_due,q.fts_reg_number,q.supersedes_fts_reg_no,q.status FROM mkt_eaeu_customs_stat_queue q JOIN mkt_seller_report_line l ON l.org_id=q.org_id AND l.id=q.report_line_id WHERE q.org_id=$1 AND l.report_id=$2 ORDER BY q.id";
    let mut q: Vec<Value> = db.rows(qsql, bind![org, report]).await?.iter().map(|r| {
        json!({"id":r["id"],"reportLineId":r["report_line_id"],"countryCode":r["eaeu_country_code"],"complianceTrack":r["compliance_track"],"tnved10Code":r.get("tnved_10_code"),"grossWeightMg":r.get("w").and_then(|s|s.parse::<i64>().ok()),"notificationDate":r.get("notification_date"),"upd7dDueOn":r.get("upd_7d_due_on"),"ftsStatform10wdDueOn":r.get("fts_statform_10wd_due_on"),"knd1151088DueOn":r.get("knd1151088_due_on"),"slaDueOn":r["sla_due_on"],"vat0pct180dConfirmDue":r.get("vat_0pct_180d_confirm_due"),"ftsRegNumber":r.get("fts_reg_number"),"supersedesFtsRegNo":r.get("supersedes_fts_reg_no"),"status":r["status"]})
    }).collect();
    let ssql = "SELECT s.id,s.queue_id,s.report_line_id,s.shipment_date,s.confirm_due_on,s.seller_tax_regime,s.fallback_vat_rate_code,CAST(s.export_base_minor AS TEXT) AS b,s.currency,s.status,s.fns_statement_list_ref,s.confirmed_on,s.vat_section4_quarter,CAST(s.recalc_vat_minor AS TEXT) AS rv,CAST(s.recalc_penalty_minor AS TEXT) AS rp,s.recalc_account_code,s.radar_signal_event_id FROM mkt_eaeu_import_statement_165nk s JOIN mkt_seller_report_line l ON l.org_id=s.org_id AND l.id=s.report_line_id WHERE s.org_id=$1 AND l.report_id=$2 ORDER BY s.id";
    let mut t = Vec::new();
    for r in db.rows(ssql, bind![org, report]).await? {
        let ccy: CurrencyCode = field(&r, "currency")?;
        let wm = |k: &str| {
            r.get(k)
                .map(|s| Ok(WireMoney::new(s.parse().map_err(invalid)?, ccy)))
                .transpose()
        };
        t.push(json!({"id":r["id"],"queueId":r["queue_id"],"reportLineId":r["report_line_id"],"shipmentDate":r["shipment_date"],"confirmDueOn":r["confirm_due_on"],"sellerTaxRegime":r["seller_tax_regime"],"fallbackVatRateCode":r["fallback_vat_rate_code"],"exportBase":WireMoney::new(field(&r,"b")?,ccy),"status":r["status"],"fnsStatementListRef":r.get("fns_statement_list_ref"),"confirmedOn":r.get("confirmed_on"),"vatSection4Quarter":r.get("vat_section4_quarter"),"recalcVat":wm("rv")?,"recalcPenalty":wm("rp")?,"recalcAccountCode":r.get("recalc_account_code"),"radarSignalEventId":r.get("radar_signal_event_id")}));
    }
    add_studio_columns(
        &mut q,
        &[
            ("country_code", "countryCode"),
            ("compliance_track", "complianceTrack"),
            ("sla_due_on", "slaDueOn"),
            ("upd7d_due_on", "upd7dDueOn"),
            ("fts_statform10wd_due_on", "ftsStatform10wdDueOn"),
            ("knd1151088_due_on", "knd1151088DueOn"),
            ("vat0pct180d_confirm_due", "vat0pct180dConfirmDue"),
            ("fts_reg_number", "ftsRegNumber"),
            ("supersedes_fts_reg_no", "supersedesFtsRegNo"),
        ],
    );
    add_studio_columns(
        &mut t,
        &[
            ("queue_id", "queueId"),
            ("confirm_due_on", "confirmDueOn"),
            ("fns_statement_list_ref", "fnsStatementListRef"),
            ("recalc_vat", "recalcVat"),
            ("recalc_penalty", "recalcPenalty"),
        ],
    );
    Ok((Value::Array(q), Value::Array(t)))
}
