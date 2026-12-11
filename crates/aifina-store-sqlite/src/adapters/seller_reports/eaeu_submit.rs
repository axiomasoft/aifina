//! `HumanActorProof`-verified Outbox submission handlers for FTS StatForm and FNS KND 1151088.
use super::{
    eaeu::{enqueue_outbox, jcs, load_policy, opt_s, req_id},
    *,
};
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_config_marketplaces::compliance::Direction;
use aifina_core::{ActorKind, CurrencyCode, RationalRate, apply_rational_rate};
use aifina_pack_ru_connector::{
    eaeu::{
        statform_xml::{StatFormLineInput, generate_statform_packages},
        submitter::{
            HumanSubmissionApproval, Knd1151088Input, TOPIC_FTS_STATFORM, TOPIC_KND_1151088,
            build_knd1151088_outbox, build_statform_outbox,
        },
    },
    tks::approval::{ABILITY, forbidden},
};
use aifina_ports::HumanActorProof;
use aifina_xml_xsd::Libxml2XsdValidator;

fn epoch_secs(ms: i64) -> i64 {
    if ms > 10_000_000_000 { ms / 1_000 } else { ms }
}
fn verify_human(
    ctx: &TenantCtx,
    p: &Value,
    secs: i64,
) -> Result<(HumanActorProof, TrustedMfaEvidence)> {
    let hp: Option<HumanActorProof> = p
        .get("humanProof")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(invalid)?;
    let ev: Option<TrustedMfaEvidence> = p
        .get("mfaEvidence")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(invalid)?;
    let ai = p
        .get("delegatedByAi")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (Some(proof), Some(evidence)) = (hp, ev) else {
        return Err(forbidden());
    };
    if ai
        || ctx.actor_kind != ActorKind::Human
        || evidence.bound_operation.as_deref() != Some(ABILITY)
    {
        return Err(forbidden());
    }
    let b = OperationProofBinding {
        payment_scope: None,
        ability_key: ABILITY.into(),
        amount_minor: None,
        account: None,
    };
    let (a, s) = (&ctx.actor_id, &ctx.session_id);
    HumanActorProofVerifier::verify(Some(&proof), Some(&evidence), a, s, Some(&b), secs)?;
    Ok((proof, evidence))
}
fn req_s<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    opt_s(v, k).ok_or_else(|| invalid(k))
}

pub(super) async fn submit_statform(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    p: &Value,
    now: i64,
) -> Result<String> {
    let secs = epoch_secs(now);
    let (proof, ev) = verify_human(ctx, p, secs)?;
    let ap = HumanSubmissionApproval {
        proof: &proof,
        evidence: &ev,
        delegated_by_ai: false,
    };
    let qids: Vec<PrefixedUlid> = serde_json::from_value(p["queueIds"].clone()).map_err(invalid)?;
    let (month, inn, name) = (
        req_s(p, "reportingMonth")?,
        req_s(p, "declarantInn")?,
        req_s(p, "declarantName")?,
    );
    let fx_n = p.get("fxToUsdNum").and_then(Value::as_i64).unwrap_or(1);
    let fx_d = p.get("fxToUsdDen").and_then(Value::as_i64).unwrap_or(90);
    let org = ctx.org_id.as_str();
    db.lock(org, "sellers.eaeu.submit_statform").await?;
    require(!qids.is_empty(), "queueIds must not be empty")?;
    let (pol, _) = load_policy(db, ctx, None).await?;
    let fx = RationalRate::new(fx_n, fx_d).map_err(invalid)?;
    let mut items = Vec::with_capacity(qids.len());
    let (mut dir_opt, mut sup) = (None, opt_s(p, "supersedesFtsRegNo").map(str::to_owned));
    let qsql = "SELECT q.eaeu_country_code,q.compliance_track,q.tnved_10_code,CAST(q.gross_weight_mg AS TEXT) AS w,q.status,q.supersedes_fts_reg_no,CAST(COALESCE(l.buyer_paid_minor,l.net_for_pay_minor) AS TEXT) AS inv,CAST(l.qty_micro AS TEXT) AS qty,rp.currency FROM mkt_eaeu_customs_stat_queue q JOIN mkt_seller_report_line l ON l.org_id=q.org_id AND l.id=q.report_line_id JOIN mkt_seller_report rp ON rp.org_id=l.org_id AND rp.id=l.report_id WHERE q.org_id=$1 AND q.id=$2";
    for qid in &qids {
        let r = one(db, qsql, bind![org, qid.as_str()]).await?;
        let tr = r["compliance_track"].as_str();
        if tr == "MP_BUYOUT_DOMESTIC_UPD" {
            return Err(invalid("Track 1 buyout is exempt").with_status(409));
        }
        if !matches!(
            r["status"].as_str(),
            "PENDING" | "PENDING_CANCELLATION_ON_RETURN"
        ) {
            return Err(invalid("queue item not eligible").with_status(409));
        }
        let d = if tr == "EAEU_IMPORT_INDIRECT_TAX_1151088" {
            Direction::Import
        } else {
            Direction::Export
        };
        require(
            dir_opt.replace(d).is_none_or(|prev| prev == d),
            "mixed directions",
        )?;
        sup = sup.or_else(|| r.get("supersedes_fts_reg_no").cloned());
        items.push(StatFormLineInput {
            country_code: r["eaeu_country_code"].clone(),
            currency: field(&r, "currency")?,
            tnved_10: r.get("tnved_10_code").cloned().unwrap_or_default(),
            gross_weight_mg: field(&r, "w")?,
            invoice_minor: field::<i64>(&r, "inv")?.abs(),
            qty_micro: field(&r, "qty")?,
            fx_to_usd: fx,
        });
    }
    let mut val = Libxml2XsdValidator::new();
    let xsd = pol.statform_xsd.as_bytes().to_vec();
    val.register_schema(pol.statform_schema_id.clone(), xsd);
    let fil = (month, dir_opt.unwrap_or(Direction::Export), sup.as_deref());
    let pkgs = generate_statform_packages(&pol, (inn, name), fil, &items, &val)?;
    let mut eids = Vec::with_capacity(pkgs.len());
    for pkg in &pkgs {
        let env = build_statform_outbox(ctx, Some(&ap), secs, (month, &qids, sup.as_deref()), pkg)?;
        let meta = (org, env.envelope_id.as_str(), env.topic);
        enqueue_outbox(db, meta, &env.payload_jcs, now).await?;
        eids.push(env.envelope_id);
    }
    let first = eids.first().ok_or_else(|| invalid("missing package"))?;
    let reg = opt_s(p, "ftsRegNumber")
        .map(str::to_owned)
        .unwrap_or_else(|| first.to_string());
    let usql = "UPDATE mkt_eaeu_customs_stat_queue SET status='SUBMITTED',fts_reg_number=$3 WHERE org_id=$1 AND id=$2";
    for qid in &qids {
        let (q, rg) = (qid.as_str(), reg.as_str());
        db.execute(usql, bind![org, q, rg]).await?;
    }
    jcs(
        &json!({"aggregateId":first,"topic":TOPIC_FTS_STATFORM,"packageCount":pkgs.len(),"outboxEventIds":eids,"ftsRegNumber":reg,"status":"SUBMITTED"}),
    )
}

pub(super) async fn submit_knd1151088(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    p: &Value,
    now: i64,
) -> Result<String> {
    let secs = epoch_secs(now);
    let (proof, ev) = verify_human(ctx, p, secs)?;
    let ap = HumanSubmissionApproval {
        proof: &proof,
        evidence: &ev,
        delegated_by_ai: false,
    };
    let qid = req_id(p, "queueId")?;
    let (month, stmt_ref) = (req_s(p, "reportingMonth")?, req_s(p, "importStatementRef")?);
    let org = ctx.org_id.as_str();
    db.lock(org, qid.as_str()).await?;
    let (pol, _) = load_policy(db, ctx, None).await?;
    let sql = "SELECT q.eaeu_country_code,q.compliance_track,q.knd1151088_due_on,CAST(COALESCE(l.buyer_paid_minor,l.net_for_pay_minor) AS TEXT) AS bm,rp.currency FROM mkt_eaeu_customs_stat_queue q JOIN mkt_seller_report_line l ON l.org_id=q.org_id AND l.id=q.report_line_id JOIN mkt_seller_report rp ON rp.org_id=l.org_id AND rp.id=l.report_id WHERE q.org_id=$1 AND q.id=$2";
    let r = one(db, sql, bind![org, qid.as_str()]).await?;
    if r["compliance_track"] != "EAEU_IMPORT_INDIRECT_TAX_1151088" {
        return Err(invalid("KND 1151088 applies only to import track").with_status(409));
    }
    let ccy: CurrencyCode = field(&r, "currency")?;
    let base: WireMoney = match p.get("indirectTaxBase") {
        Some(v) => serde_json::from_value(v.clone()).map_err(invalid)?,
        None => WireMoney::new(field::<i64>(&r, "bm")?.abs(), ccy),
    };
    let vat: WireMoney = match p.get("indirectVat") {
        Some(v) => serde_json::from_value(v.clone()).map_err(invalid)?,
        None => {
            let rt = pol.fallback_rate(opt_s(p, "fallbackVatRateCode").unwrap_or("OSNO_22"))?;
            let v =
                apply_rational_rate(base.minor, rt, pol.windows.rounding_mode).map_err(invalid)?;
            WireMoney::new(v, base.currency)
        }
    };
    let due_on: BusinessDate = field(&r, "knd1151088_due_on")?;
    let inp = Knd1151088Input {
        reporting_month: month.into(),
        country_code: r["eaeu_country_code"].clone(),
        indirect_tax_base: base,
        indirect_vat: vat,
        due_on,
        import_statement_ref: stmt_ref.into(),
    };
    let env = build_knd1151088_outbox(ctx, Some(&ap), secs, &pol, &inp)?;
    let (eid, q) = (env.envelope_id.as_str(), qid.as_str());
    enqueue_outbox(db, (org, eid, env.topic), &env.payload_jcs, now).await?;
    let usql = "UPDATE mkt_eaeu_customs_stat_queue SET status='SUBMITTED',fts_reg_number=COALESCE(fts_reg_number,$3) WHERE org_id=$1 AND id=$2 AND status='PENDING'";
    db.execute(usql, bind![org, q, eid]).await?;
    jcs(
        &json!({"aggregateId":eid,"topic":TOPIC_KND_1151088,"outboxEventId":eid,"queueId":qid,"formKnd":pol.import_knd,"dueOn":due_on,"status":"SUBMITTED"}),
    )
}
