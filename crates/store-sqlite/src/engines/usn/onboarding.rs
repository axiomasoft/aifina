use super::*;
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, Money};
use aifina_tax::{
    domain::{cel::Predicate, pack::Coverage, quote::rule_hash},
    ports::contracts::ProvisionRequest,
};

#[derive(Deserialize)]
pub(super) struct Decision {
    pub vat_mode: String,
    pub effective_from: BusinessDate,
    pub net_receipt: Money,
    pub ytd_income_ex_vat: Money,
    pub lost_usn: bool,
}

pub(super) async fn provision(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    req: &ProvisionRequest,
    now: i64,
) -> Result<Option<String>> {
    let org = ctx.org_id.as_str();
    let registration=one(db,"SELECT country_jurisdiction_id,CAST(settings AS TEXT) AS settings FROM core_organization WHERE id=$1",vec![org.into()]).await?;
    let settings: Value = parse(field(&registration, "settings")?)?;
    let registered = settings["taxRegimeCode"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let Some(choice) = mode(&req.preset) else {
        if registered.starts_with("USN") || registered.starts_with("RU_USN") || (req.preset=="ru_osno_vat_22" && !db.rows("SELECT u.id FROM tax_filing_unit u JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.effective_from<=$3 AND (u.effective_to IS NULL OR u.effective_to>$3) AND u.superseded_at_ms IS NULL AND substr(r.code,1,7)='ru_usn_' LIMIT 1",vec![org.into(),ctx.tenant_id.as_str().into(),req.start.to_string().into()]).await?.is_empty()) {
            return Err(invalid("preset outside the registered simplified regime"));
        }
        return Ok(None);
    };
    if req.start > req.end || req.period.is_empty() {
        return Err(invalid("invalid filing period"));
    }
    db.lock(org, "tax.install").await?;
    let row=one(db,"SELECT id AS pack_id,jurisdiction_id,content_sha256,manifest_jcs,pack_data_jcs FROM tax_pack_install WHERE tenant_id=$1 AND org_id=$2 AND pack_code=$3 AND status='ACTIVE' AND activated_at_ms<=$4",
        vec![ctx.tenant_id.as_str().into(),org.into(),req.pack_code.as_str().into(),now.into()]).await?;
    let pack = Installed::read(&row)?;
    let jurisdiction = field(&registration, "country_jurisdiction_id")?;
    let territory = pack
        .manifest
        .target_region_code
        .as_deref()
        .unwrap_or(jurisdiction);
    if jurisdiction != "RU"
        || pack.manifest.jurisdiction != jurisdiction
        || (pack.manifest.target_region_code.is_some()
            && settings["taxRegionCode"].as_str() != Some(territory))
        || !matches!(
            pack.data.coverage.get(territory),
            Some(Coverage::VerifiedRateActive | Coverage::ConditionalExemption)
        )
    {
        return Err(invalid("registration outside signed territory"));
    }
    let preset = pack
        .data
        .presets
        .iter()
        .find(|p| p.code == req.preset)
        .ok_or_else(|| invalid("missing signed preset"))?;
    let date = req.start;
    let year = i64::from(date.inner().year());
    let currency = preset.currency.as_str();
    let windows = income_windows(db, org, date, currency, now, "", None).await?;
    let prior = windows
        .get("prior")
        .map(|v| v.parse::<i64>())
        .transpose()
        .map_err(invalid)?;
    let current = windows
        .get("opening")
        .map(|v| v.parse::<i64>())
        .transpose()
        .map_err(invalid)?;
    let facts = BTreeMap::from([
        ("tax_year".into(), cel::Value::Int(year)),
        ("has_prior".into(), prior.is_some().into()),
        ("has_current".into(), current.is_some().into()),
        (
            "prior_income_minor".into(),
            cel::Value::Int(prior.unwrap_or_default()),
        ),
        (
            "current_income_minor".into(),
            cel::Value::Int(current.unwrap_or_default()),
        ),
    ]);
    let eligible = Predicate::compile(&preset.eligibility)
        .map_err(|e| e.problem())?
        .evaluate(&facts, Default::default(), preset.exponent, || {
            let end = std::time::Instant::now() + std::time::Duration::from_micros(100);
            move || std::time::Instant::now() >= end
        })
        .map_err(|e| e.problem())?;
    if !eligible {
        let cap = pack
            .data
            .catalog_attrs
            .get("usn_year")
            .and_then(|v| v.get(&year.to_string()))
            .ok_or_else(|| invalid("missing signed annual limits"))?;
        if choice != "EXEMPT_145"
            && prior.unwrap_or_default() <= number(cap, "prior_exemption_minor")?
            && current.unwrap_or_default() <= number(cap, "exemption_minor")?
        {
            return Err(ProblemDetails::from_code(
                "aifina.tax.usn_vat_exemption_automatic_below_threshold",
                "confirmed cash income does not exceed the exemption",
            )
            .with_status(422));
        }
        return Err(invalid("income outside signed preset band"));
    }
    let zero = mk_money(0, currency)?;
    let mut batch = json!({"operation":"ONBOARD","event_date":date,"current_vat_mode":"EXEMPT_145","chosen_vat_mode":choice,
        "prior_year_income":prior.map(|n|mk_money(n,currency)).transpose()?,"ytd_before_receipt":current.map(|n|mk_money(n,currency)).transpose()?,
        "cash_receipt":zero});
    assessment_facts(&settings, &mut batch, currency)?;
    let decisions: Vec<Decision> = pack
        .run(db, host, ctx, now, "RU_USN_THRESHOLD_EVAL", batch)
        .await?;
    if !matches!(decisions.as_slice(),[d] if !d.lost_usn && d.vat_mode==choice) {
        return Err(invalid("pack declined simplified regime"));
    }
    let unit = TaxId::generate();
    let regime = TaxId::generate();
    let jur = field(&row, "jurisdiction_id")?;
    let rule=one(db,"SELECT id FROM tax_rule WHERE org_id=$1 AND pack_install_id=$2 AND rule_code=$3 AND valid_from<=$4 AND (valid_to IS NULL OR valid_to>$4) AND superseded_at IS NULL",vec![org.into(),pack.id.as_str().into(),preset.threshold_rule.as_str().into(),date.to_string().into()]).await?;
    let hash = rule_hash(
        pack.data
            .rules
            .iter()
            .filter(|r| r.valid_from <= date && r.valid_to.is_none_or(|d| d > date)),
    )?;
    db.execute("INSERT INTO tax_regime (id,org_id,created_at,code,name_i18n,payer_kinds,compatible_with,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES ($1,$2,$3,$4,'{}','[]','[]',$5,$6,$7,$8,$9,$10,$11,$12,$3,json(CAST($13 AS TEXT)))",
        vec![regime.as_str().into(),org.into(),now.into(),preset.code.as_str().into(),pack.id.as_str().into(),jur.into(),preset.name.as_str().into(),preset.tax_family.as_str().into(),preset.accounting_basis.as_str().into(),preset.deduction_mode.as_str().into(),preset.filing_cadence.as_str().into(),date.to_string().into(),canonicalize_jcs_string(&json!({"openingIncome":mk_money(current.unwrap_or_default(),currency)?,"openingStart":date})).map_err(invalid)?.into()]).await?;
    db.execute("INSERT INTO tax_filing_unit (id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,coa_profile_ref,effective_from,recorded_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        vec![unit.as_str().into(),ctx.tenant_id.as_str().into(),org.into(),jur.into(),regime.as_str().into(),currency.into(),i64::from(preset.exponent).into(),preset.coa_profile.as_str().into(),date.to_string().into(),now.into()]).await?;
    db.execute("INSERT INTO tax_threshold_state (id,org_id,filing_unit_id,jurisdiction_id,rule_id,window_key,gross_amount_minor,tx_count,threshold_minor,status,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,0,$8,'BELOW',$9)",
        vec![TaxId::generate().to_string().into(),org.into(),unit.as_str().into(),jur.into(),field(&rule,"id")?.into(),req.period.as_str().into(),current.unwrap_or_default().into(),preset.threshold.minor.into(),now.into()]).await?;
    db.execute("INSERT INTO tax_period_lock (id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES ($1,$2,$3,$4,$5,$6,'OPEN',$7,$8)",
        vec![TaxId::generate().to_string().into(),org.into(),unit.as_str().into(),req.period.as_str().into(),date.to_string().into(),req.end.to_string().into(),field(&row,"content_sha256")?.into(),hash.into()]).await?;
    receipt(unit.as_str()).map(Some)
}

// Only posted cash documents backed by a sealed statutory journal qualify.
// A missing window stays NULL. Orders, invoices and unposted receipts never qualify.
pub(super) async fn income_windows(
    db: &mut impl TaxStorePort,
    org: &str,
    date: BusinessDate,
    ccy: &str,
    now: i64,
    exclude: &str,
    period_end: Option<&str>,
) -> Result<Row> {
    let year = date.inner().year();
    let bank_date = date.to_string();
    let sql = format!(
        "SELECT CAST(SUM(CASE WHEN d.economic_date<$3 THEN d.total_minor-d.total_tax_minor END) AS TEXT) AS prior,
            CAST(SUM(CASE WHEN d.economic_date>=$3 AND d.economic_date<$5 THEN d.total_minor-d.total_tax_minor END) AS TEXT) AS opening,
            CAST(SUM(CASE WHEN d.economic_date BETWEEN $3 AND $5 THEN d.total_minor-d.total_tax_minor END) AS TEXT) AS current,
            CAST(SUM(CASE WHEN d.economic_date>=$3 THEN d.total_minor-d.total_tax_minor END) AS TEXT) AS live
         FROM doc_header d WHERE d.org_id=$1 AND d.currency=$2 AND d.economic_date BETWEEN $4 AND $8
           AND d.posted_at<=$6 AND d.id<>$7 AND d.status='POSTED' AND d.doc_type IN ({})
           AND EXISTS (SELECT 1 FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
                       WHERE j.org_id=d.org_id AND j.document_id=d.id AND j.book_code='RSBU' AND s.sealed_at<=$6)",
        super::cash::CASH_TYPES
    );
    one(
        db,
        &sql,
        vec![
            org.into(),
            ccy.into(),
            format!("{year:04}-01-01").into(),
            format!("{:04}-01-01", year - 1).into(),
            bank_date.as_str().into(),
            now.into(),
            exclude.into(),
            period_end.unwrap_or(&bank_date).into(),
        ],
    )
    .await
}
pub(super) fn assessment_facts(settings: &Value, batch: &mut Value, currency: &str) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Facts {
        headcount: i64,
        residual_assets: Money,
        completed_special_quarters: Option<i64>,
        first_special_election: Option<bool>,
        exit_window_used: Option<bool>,
    }
    let facts: Facts = serde_json::from_value(settings.clone()).map_err(invalid)?;
    batch["headcount"] = json!(facts.headcount);
    if facts.residual_assets.currency.as_str() != currency {
        return Err(invalid("asset valuation outside filing currency"));
    }
    batch["residual_assets"] = json!(facts.residual_assets);
    if let Some(q) = facts.completed_special_quarters {
        batch["completed_special_quarters"] = json!(q);
    }
    if let Some(first) = facts.first_special_election {
        batch["first_special_election"] = json!(first);
    }
    if let Some(used) = facts.exit_window_used {
        batch["exit_window_used"] = json!(used);
    }
    Ok(())
}
