//! Cabinet reward netting period lock, provisional accumulation, and closing UPD true-up.
use super::*;
use crate::engines::marketplaces::{ProvisionalComp, SellerTaxDelta, WbRewardInput};
use aifina_core::CurrencyCode;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RewardPeriodCommand {
    pub period_key: Option<String>,
    pub netting_period: Option<String>,
    #[serde(default)]
    pub is_closing_upd: bool,
    #[serde(default)]
    pub reward_items: Vec<WireMoney>,
    #[serde(default)]
    pub rate_weights: BTreeMap<String, WireMoney>,
    pub upd_vat_rate_code: Option<String>,
    pub document_ref: Option<String>,
}

pub(super) struct PeriodState {
    pub already_closed_replay: bool,
    pub prior_journal_ids: Vec<JournalEntryId>,
    pub commissions_minor: i64,
    pub supplements_minor: i64,
    pub net_reward_minor: i64,
    pub posted_report_ids: Vec<String>,
    pub prior_by_rate: BTreeMap<String, (i64, i64, i64, i64, Option<String>)>,
    pub wb_input: WbRewardInput,
}

fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or_else(|| invalid("reward period overflow"))
}

fn split_reward(v: i64, comm: &mut i64, supp: &mut i64) -> Result<()> {
    if v >= 0 {
        *comm = add(*comm, v)?;
    } else {
        *supp = add(
            *supp,
            v.checked_neg().ok_or_else(|| invalid("reward overflow"))?,
        )?;
    }
    Ok(())
}

pub(super) async fn prepare(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sel: &Selection,
    h: &Row,
    lines: &[(String, ReportLine)],
    cmd: Option<&RewardPeriodCommand>,
    default_mode: &str,
) -> Result<Option<PeriodState>> {
    let (mut line_rewards, currency): (Vec<i64>, CurrencyCode) =
        (Vec::new(), field(h, "currency")?);
    for (_, line) in lines {
        if let Some(r) = line.reward {
            line_rewards.push(WireMoney::from(r).minor_in(currency).map_err(invalid)?);
        } else if matches!(
            line.operation.as_str(),
            "COMMISSION" | "MP_REWARD_NEGATIVE_COMP"
        ) {
            let m = WireMoney::from(line.net_for_pay)
                .minor_in(currency)
                .map_err(invalid)?
                .checked_abs()
                .ok_or_else(|| invalid("reward magnitude overflow").with_status(422))?;
            line_rewards.push(if line.operation == "COMMISSION" {
                m
            } else {
                -m
            });
        }
    }
    if cmd.is_none() && line_rewards.is_empty() {
        return Ok(None);
    }
    let netting_period = cmd
        .and_then(|c| c.netting_period.as_deref())
        .unwrap_or(default_mode)
        .to_owned();
    let period_key = match cmd.and_then(|c| c.period_key.as_deref()) {
        Some(k) if !k.trim().is_empty() => k.to_owned(),
        _ if netting_period == "MONTHLY_UPD_TRUEUP" => {
            h["period_end"].get(..7).unwrap_or("").into()
        }
        _ => h["id"].clone(),
    };
    require(!period_key.is_empty(), "missing reward period key")?;
    if netting_period == "MONTHLY_UPD_TRUEUP"
        && (Some(period_key.as_str()) != h["period_end"].get(..7)
            || cmd.is_some_and(|c| {
                c.is_closing_upd
                    && c.document_ref
                        .as_deref()
                        .is_none_or(|d| d.trim().is_empty())
            }))
    {
        return Err(invalid("invalid reward month or closing reference").with_status(422));
    }
    if let Some(c) = cmd {
        for weight in c.rate_weights.values() {
            require(
                weight.minor_in(currency).map_err(invalid)? >= 0,
                "negative reward weight",
            )?;
        }
    }
    let (org, cab) = (ctx.org_id.as_str(), sel.cabinet_id.as_str());
    db.lock(org, &format!("mkt_reward:{cab}:{period_key}"))
        .await?;
    let existing = db.rows(
        "SELECT currency,netting_mode,tax_event_id,vat_rate_code,CAST(commissions_minor AS TEXT) AS comm,CAST(supplements_minor AS TEXT) AS supp,
         CAST(comp_gross_minor AS TEXT) AS cg,CAST(comp_vat_minor AS TEXT) AS cv,
         CAST(comp_net_income_minor AS TEXT) AS cn,CAST(upd_expense_minor AS TEXT) AS upd,
         closing_upd_ref,journal_entry_id,posted_report_ids_jcs
         FROM mkt_reward_netting_period WHERE org_id=$1 AND seller_cabinet_id=$2 AND upd_period_key=$3 ORDER BY vat_rate_code",
        bind![org, cab, period_key.as_str()],
    ).await?;
    let (mut posted, mut prior_by_rate, mut provisional, mut prior_js) = (
        BTreeSet::<String>::new(),
        BTreeMap::new(),
        Vec::new(),
        BTreeSet::new(),
    );
    let (mut p_comm, mut p_supp, mut saved_close) = (0i64, 0i64, None::<String>);
    for r in &existing {
        if r["currency"] != h["currency"] || r["netting_mode"] != netting_period {
            return Err(invalid("reward period currency or mode changed").with_status(409));
        }
        if let Some(c) = r.get("closing_upd_ref") {
            saved_close = Some(c.clone());
        }
        (p_comm, p_supp) = (field(r, "comm")?, field(r, "supp")?);
        posted.extend(
            serde_json::from_str::<Vec<String>>(&r["posted_report_ids_jcs"]).map_err(invalid)?,
        );
        let (rc, cg, cv, cn, upd) = (
            r["vat_rate_code"].clone(),
            field::<i64>(r, "cg")?,
            field::<i64>(r, "cv")?,
            field::<i64>(r, "cn")?,
            field::<i64>(r, "upd")?,
        );
        let jid = r.get("journal_entry_id").cloned();
        prior_by_rate.insert(rc.clone(), (cg, cv, cn, upd, jid));
        if cg > 0 || upd > 0 {
            let wm = |n| WireMoney::new(n, currency);
            provisional.push(ProvisionalComp {
                rate_code: rc,
                comp_gross: wm(cg),
                vat: wm(cv),
                net_income: wm(cn),
                upd_expense: wm(upd),
            });
        }
    }
    let is_closing_upd = cmd.map_or(netting_period == "REPORT_WEEKLY", |c| {
        c.is_closing_upd || netting_period == "REPORT_WEEKLY"
    });
    let doc_ref = cmd.and_then(|c| c.document_ref.clone());
    let (mut cur_comm, mut cur_supp, counted) = (0i64, 0i64, posted.contains(&h["id"]));
    if let Some(c) = cmd
        && !c.reward_items.is_empty()
    {
        for item in &c.reward_items {
            split_reward(
                item.minor_in(currency).map_err(invalid)?,
                &mut cur_comm,
                &mut cur_supp,
            )?;
        }
    } else if !counted {
        for v in line_rewards {
            split_reward(v, &mut cur_comm, &mut cur_supp)?;
        }
    }
    let (comm, supp) = if counted && cmd.is_none_or(|c| c.reward_items.is_empty()) {
        (p_comm, p_supp)
    } else if counted && saved_close.is_some() {
        (cur_comm, cur_supp)
    } else {
        (add(p_comm, cur_comm)?, add(p_supp, cur_supp)?)
    };
    let net = comm
        .checked_sub(supp)
        .ok_or_else(|| invalid("net reward underflow"))?;
    if let Some(saved_ref) = &saved_close {
        if is_closing_upd && doc_ref.as_deref() == Some(saved_ref.as_str()) {
            let saved_net = p_comm
                .checked_sub(p_supp)
                .ok_or_else(|| invalid("saved net overflow"))?;
            let event = existing
                .first()
                .and_then(|r| r.get("tax_event_id"))
                .ok_or_else(|| invalid("missing closing evidence"))?;
            let row=one(db,"SELECT context_snapshot_jcs,source_doc_id FROM tax_event WHERE org_id=$1 AND id=$2",bind![org,event.as_str()]).await?;
            let snap: Value =
                serde_json::from_str(&row["context_snapshot_jcs"]).map_err(invalid)?;
            let prior = &snap["wb_reward"];
            let same = counted
                && row["source_doc_id"] == h["document_id"]
                && cmd.is_some_and(|c| {
                    prior["rateWeights"] == json!(c.rate_weights)
                        && prior["updVatRateCode"] == json!(c.upd_vat_rate_code)
                        && (c.reward_items.is_empty() || (cur_comm == p_comm && cur_supp == p_supp))
                });
            if !same {
                return Err(invalid("closing UPD economic content changed").with_status(409));
            }
            return Ok(Some(PeriodState {
                already_closed_replay: true,
                prior_journal_ids: Vec::new(),
                commissions_minor: p_comm,
                supplements_minor: p_supp,
                net_reward_minor: saved_net,
                posted_report_ids: posted.into_iter().collect(),
                prior_by_rate,
                wb_input: WbRewardInput {
                    period_key,
                    netting_period,
                    is_closing_upd,
                    reward_items: Vec::new(),
                    rate_weights: BTreeMap::new(),
                    provisional: Vec::new(),
                    upd_vat_rate_code: None,
                    document_ref: doc_ref,
                },
            }));
        }
        return Err(
            invalid("reward netting period already closed by another UPD").with_status(409),
        );
    }
    // A report may also have an unrelated main journal. Match the reward seal to
    // the exact posting receipt persisted by the tax event, once across all rates.
    if is_closing_upd && !provisional.is_empty() {
        let keys = posted
            .iter()
            .map(|report| Ok([org.into(), cab.into(), report.as_str().into()]));
        for batch in aifina_ports::sql_batch::value_batches(keys) {
            let (values, args) = batch?;
            let sql = format!("WITH batch(org,cab,report) AS (VALUES {values})
              SELECT j.id FROM batch b JOIN mkt_seller_report r
              ON r.org_id=b.org AND r.seller_cabinet_id=b.cab AND r.id=b.report
              JOIN tax_event e ON e.org_id=r.org_id AND e.source_doc_id=r.document_id
              JOIN fin_journal_entry j ON j.org_id=r.org_id AND j.document_id=r.document_id
              WHERE j.book_code='RSBU'
              AND e.source_doc_type='SELLER_REPORT' AND e.event_status='COMMITTED'
              AND 'mkt_seller_tax:'||r.id||':'||coalesce(json(e.context_snapshot_jcs)->'wb_reward'->>'documentRef','post')||':'||j.idempotency_key=e.idempotency_key||':wb'
              AND NOT EXISTS (SELECT 1 FROM fin_journal_entry v WHERE v.org_id=j.org_id AND v.reversal_of_id=j.id)");
            for mut row in db.rows(&sql, args).await? {
                prior_js.insert(
                    row.remove("id")
                        .ok_or_else(|| invalid("missing journal identity"))?,
                );
            }
        }
        require(!prior_js.is_empty(), "missing provisional journals")?;
    }
    posted.insert(h["id"].clone());
    let mut reward_items = Vec::new();
    if comm > 0 {
        reward_items.push(WireMoney::new(comm, currency));
    }
    if supp > 0 {
        reward_items.push(WireMoney::new(-supp, currency));
    }
    if reward_items.is_empty() {
        reward_items.push(WireMoney::new(0, currency));
    }
    let prior_journal_ids = prior_js
        .into_iter()
        .map(|s| JournalEntryId::parse(&s).map_err(invalid))
        .collect::<Result<Vec<_>>>()?;
    let wb_input = WbRewardInput {
        period_key,
        netting_period,
        is_closing_upd,
        reward_items,
        rate_weights: cmd.map(|c| c.rate_weights.clone()).unwrap_or_default(),
        provisional,
        upd_vat_rate_code: cmd.and_then(|c| c.upd_vat_rate_code.clone()),
        document_ref: doc_ref,
    };
    Ok(Some(PeriodState {
        already_closed_replay: false,
        prior_journal_ids,
        commissions_minor: comm,
        supplements_minor: supp,
        net_reward_minor: net,
        posted_report_ids: posted.into_iter().collect(),
        prior_by_rate,
        wb_input,
    }))
}

pub(super) async fn persist(
    db: &mut impl TaxStorePort,
    (org, cab, ccy): (&str, &str, &str),
    st: &PeriodState,
    deltas: &[SellerTaxDelta],
    (pack_sha, rule_hash): (&str, &str),
    (prov_j, trueup_j, evt_id): (Option<&str>, Option<&str>, Option<&str>),
) -> Result<()> {
    let mut rates: BTreeMap<String, (i64, i64, i64, i64)> = st
        .prior_by_rate
        .iter()
        .map(|(k, v)| (k.clone(), (v.0, v.1, v.2, v.3)))
        .collect();
    for d in deltas {
        let m: Value = serde_json::from_str(&d.metadata_json).map_err(invalid)?;
        match m["base_kind"].as_str() {
            Some("WB_NEGATIVE_REWARD_COMP" | "WB_NEGATIVE_REWARD_COMP_REVERSAL") => {
                let rc = m["rate_code"]
                    .as_str()
                    .ok_or_else(|| invalid("rate_code"))?;
                let net_inc: i64 = m["other_income_net_minor"]
                    .as_str()
                    .ok_or_else(|| invalid("net"))?
                    .parse()
                    .map_err(invalid)?;
                let (e, s) = (
                    rates.entry(rc.into()).or_insert((0, 0, 0, 0)),
                    i64::from(d.sign),
                );
                (e.0, e.1, e.2) = (
                    add(e.0, s * d.base_minor)?,
                    add(e.1, s * d.tax_minor)?,
                    add(e.2, s * net_inc)?,
                );
            }
            Some("WB_REWARD_UPD_EXPENSE") => {
                let rc = st
                    .wb_input
                    .upd_vat_rate_code
                    .clone()
                    .or_else(|| rates.keys().next().cloned())
                    .unwrap_or_else(|| "DEFAULT".into());
                let e = rates.entry(rc).or_insert((0, 0, 0, 0));
                e.3 = add(e.3, i64::from(d.sign) * d.base_minor)?;
            }
            _ => {}
        }
    }
    if rates.is_empty() {
        rates.insert("DEFAULT".into(), (0, 0, 0, 0));
    }
    let treat = match st.net_reward_minor.cmp(&0) {
        std::cmp::Ordering::Less
            if st.wb_input.is_closing_upd || st.wb_input.netting_period == "REPORT_WEEKLY" =>
        {
            "SETTLED_COMP"
        }
        std::cmp::Ordering::Less => "PROVISIONAL_COMP",
        std::cmp::Ordering::Greater => "UPD_EXPENSE",
        std::cmp::Ordering::Equal => "SETTLED_ZERO",
    };
    let (reps, cref) = (
        canonicalize_jcs_string(&st.posted_report_ids).map_err(invalid)?,
        st.wb_input.document_ref.as_deref().unwrap_or(""),
    );
    for (rc, (cg, cv, cn, upd)) in rates {
        let jid = st
            .prior_by_rate
            .get(&rc)
            .and_then(|v| v.4.as_deref())
            .or(prov_j)
            .unwrap_or("");
        let id = PrefixedUlid::generate("rwp").map_err(invalid)?.to_string();
        db.execute(
            "INSERT INTO mkt_reward_netting_period(org_id,id,seller_cabinet_id,netting_mode,upd_period_key,
             currency,vat_rate_code,commissions_minor,supplements_minor,net_reward_minor,comp_gross_minor,
             comp_vat_minor,comp_net_income_minor,upd_expense_minor,treatment,closing_upd_ref,journal_entry_id,
             trueup_journal_entry_id,tax_event_id,pack_sha256,rule_snapshot_hash,posted_report_ids_jcs)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,NULLIF($16,''),NULLIF($17,''),NULLIF($18,''),NULLIF($19,''),$20,$21,$22)
             ON CONFLICT(org_id,seller_cabinet_id,upd_period_key,vat_rate_code) DO UPDATE SET
             commissions_minor=excluded.commissions_minor,supplements_minor=excluded.supplements_minor,
             net_reward_minor=excluded.net_reward_minor,comp_gross_minor=excluded.comp_gross_minor,
             comp_vat_minor=excluded.comp_vat_minor,comp_net_income_minor=excluded.comp_net_income_minor,
             upd_expense_minor=excluded.upd_expense_minor,treatment=excluded.treatment,
             closing_upd_ref=COALESCE(excluded.closing_upd_ref,mkt_reward_netting_period.closing_upd_ref),
             journal_entry_id=COALESCE(mkt_reward_netting_period.journal_entry_id,excluded.journal_entry_id),
             trueup_journal_entry_id=COALESCE(excluded.trueup_journal_entry_id,mkt_reward_netting_period.trueup_journal_entry_id),
             tax_event_id=COALESCE(excluded.tax_event_id,mkt_reward_netting_period.tax_event_id),
             pack_sha256=excluded.pack_sha256,rule_snapshot_hash=excluded.rule_snapshot_hash,posted_report_ids_jcs=excluded.posted_report_ids_jcs",
            bind![org, id, cab, st.wb_input.netting_period.as_str(), st.wb_input.period_key.as_str(), ccy, rc,
                st.commissions_minor, st.supplements_minor, st.net_reward_minor, cg, cv, cn, upd, treat, cref, jid,
                trueup_j.unwrap_or(""), evt_id.unwrap_or(""), pack_sha, rule_hash, reps.as_str()],
        ).await?;
    }
    Ok(())
}

pub(super) async fn list(db: &mut impl TaxStorePort, org: &str, cab: &str) -> Result<Value> {
    let rows = db.rows(
        "SELECT upd_period_key,netting_mode,vat_rate_code,currency,CAST(commissions_minor AS TEXT) AS comm,
         CAST(supplements_minor AS TEXT) AS supp,CAST(net_reward_minor AS TEXT) AS net,CAST(comp_gross_minor AS TEXT) AS cg,
         CAST(comp_vat_minor AS TEXT) AS cv,CAST(upd_expense_minor AS TEXT) AS upd,treatment,closing_upd_ref,journal_entry_id,trueup_journal_entry_id
         FROM mkt_reward_netting_period WHERE org_id=$1 AND seller_cabinet_id=$2 ORDER BY upd_period_key,vat_rate_code",
        bind![org, cab],
    ).await?;
    Ok(Value::Array(rows.into_iter().map(|r| json!({"periodKey":r["upd_period_key"],"nettingMode":r["netting_mode"],"vatRateCode":r["vat_rate_code"],
        "currency":r["currency"],"commissionsMinor":r["comm"],"supplementsMinor":r["supp"],"netRewardMinor":r["net"],"compGrossMinor":r["cg"],
        "compVatMinor":r["cv"],"updExpenseMinor":r["upd"],"treatment":r["treatment"],"closingUpdRef":r.get("closing_upd_ref"),
        "journalEntryId":r.get("journal_entry_id"),"trueupJournalEntryId":r.get("trueup_journal_entry_id")})).collect()))
}
