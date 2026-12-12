//! `HumanActorProof`-verified Outbox submission handlers for FTS StatForm and FNS KND 1151088.
use super::{
    eaeu::{enqueue_outbox, jcs, load_policy, opt_s, req_id},
    *,
};
use crate::engines::{
    eaeu::{
        EaeuCompliancePolicy,
        statform_xml::{StatFormLineInput, generate_statform_packages},
        submitter::{
            HumanSubmissionApproval, Knd1151088Input, TOPIC_FTS_STATFORM, TOPIC_KND_1151088,
            build_knd1151088_outbox, build_statform_outbox,
        },
    },
    tks::approval::{ABILITY, forbidden},
};
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_config_marketplaces::compliance::Direction;
use aifina_core::{ActorKind, CurrencyCode, RationalRate, apply_rational_rate};
use aifina_parser_sandbox::resolve_parser_worker_binary;
use aifina_ports::HumanActorProof;
mod validation;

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
        .map_err(|_| forbidden())?;
    let ev: Option<TrustedMfaEvidence> = p
        .get("mfaEvidence")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|_| forbidden())?;
    let ai = p
        .get("delegatedByAi")
        .is_some_and(|v| v.as_bool() != Some(false));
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

fn cabinet_scope(ctx: &TenantCtx, p: &Value) -> Result<Option<PrefixedUlid>> {
    if p.get("orgId").is_some_and(|id| id != ctx.org_id.as_str()) {
        return Err(invalid("foreign organization").with_status(403));
    }
    p.get("cabinetId")
        .map(|_| req_id(p, "cabinetId"))
        .transpose()
}

fn check_cabinet(scope: &mut Option<PrefixedUlid>, actual: &str) -> Result<()> {
    if scope.as_ref().is_some_and(|id| id.as_str() != actual) {
        return Err(invalid("foreign cabinet").with_status(403));
    }
    if scope.is_none() {
        *scope = Some(PrefixedUlid::parse(actual).map_err(invalid)?);
    }
    Ok(())
}

fn magnitude(row: &Row, key: &str) -> Result<i64> {
    field::<i64>(row, key)?
        .checked_abs()
        .ok_or_else(|| invalid("amount overflow").with_status(422))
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
    let mut cabinet = cabinet_scope(ctx, p)?;
    let mut seen = std::collections::BTreeSet::new();
    if qids.iter().any(|id| !seen.insert(id.as_str())) {
        return Err(invalid("duplicate queue ID").with_status(409));
    }
    let (month, inn, name) = (
        req_s(p, "reportingMonth")?,
        req_s(p, "declarantInn")?,
        req_s(p, "declarantName")?,
    );
    let fx_n = p.get("fxToUsdNum").and_then(Value::as_i64).unwrap_or(1);
    let fx_d = p.get("fxToUsdDen").and_then(Value::as_i64).unwrap_or(90);
    let org = ctx.org_id.as_str();
    db.lock(org, "sellers.eaeu.submit_statform").await?;
    require(!qids.is_empty(), "queueIds must not be empty").map_err(|e| e.with_status(422))?;
    let (pol, _) = load_policy(db, ctx, None).await?;
    require(fx_n > 0 && fx_d > 0, "positive FX rate required").map_err(|e| e.with_status(422))?;
    let fx = RationalRate::new(fx_n, fx_d).map_err(invalid)?;
    let mut items = Vec::with_capacity(qids.len());
    let (mut dir_opt, mut sup) = (None, None);
    let qsql = "SELECT rp.seller_cabinet_id,q.eaeu_country_code,q.compliance_track,q.tnved_10_code,CAST(q.gross_weight_mg AS TEXT) AS w,q.status,q.fts_reg_number,q.supersedes_fts_reg_no,CAST(COALESCE(l.buyer_paid_minor,l.net_for_pay_minor) AS TEXT) AS inv,CAST(l.qty_micro AS TEXT) AS qty,rp.currency FROM mkt_eaeu_customs_stat_queue q JOIN mkt_seller_report_line l ON l.org_id=q.org_id AND l.id=q.report_line_id JOIN mkt_seller_report rp ON rp.org_id=l.org_id AND rp.id=l.report_id AND rp.seller_cabinet_id=l.seller_cabinet_id WHERE q.org_id=$1 AND q.id=$2";
    for qid in &qids {
        let r = one(db, qsql, bind![org, qid.as_str()]).await?;
        check_cabinet(&mut cabinet, &r["seller_cabinet_id"])?;
        let tr = r["compliance_track"].as_str();
        if tr == "MP_BUYOUT_DOMESTIC_UPD" {
            return Err(invalid("Track 1 buyout is exempt").with_status(409));
        }
        let import_without_customs = tr == "EAEU_IMPORT_INDIRECT_TAX_1151088"
            && r["status"] == "SUBMITTED"
            && !r.contains_key("fts_reg_number");
        if !import_without_customs
            && !matches!(
                r["status"].as_str(),
                "PENDING" | "PENDING_CANCELLATION_ON_RETURN"
            )
        {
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
        )
        .map_err(|e| e.with_status(422))?;
        let previous = r.get("supersedes_fts_reg_no").cloned();
        if (!items.is_empty() && sup != previous)
            || opt_s(p, "supersedesFtsRegNo").is_some_and(|s| Some(s) != previous.as_deref())
        {
            return Err(invalid("conflicting registration reference").with_status(409));
        }
        sup = previous;
        items.push(StatFormLineInput {
            country_code: r["eaeu_country_code"].clone(),
            currency: field(&r, "currency")?,
            tnved_10: r.get("tnved_10_code").cloned().unwrap_or_default(),
            gross_weight_mg: field(&r, "w")?,
            invoice_minor: magnitude(&r, "inv")?,
            qty_micro: field(&r, "qty")?,
            fx_to_usd: fx,
        });
    }
    let val = validation::FilingValidator::new(&pol, resolve_parser_worker_binary())?;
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
    let usql = "UPDATE mkt_eaeu_customs_stat_queue SET status='SUBMITTED',fts_reg_number=$3 WHERE org_id=$1 AND id=$2 AND (status IN ('PENDING','PENDING_CANCELLATION_ON_RETURN') OR (status='SUBMITTED' AND compliance_track='EAEU_IMPORT_INDIRECT_TAX_1151088' AND fts_reg_number IS NULL))";
    for qid in &qids {
        let (q, rg) = (qid.as_str(), reg.as_str());
        if db.execute(usql, bind![org, q, rg]).await? != 1 {
            return Err(invalid("queue state changed").with_status(409));
        }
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
    let sql = "SELECT rp.seller_cabinet_id,q.eaeu_country_code,q.compliance_track,q.status,q.knd1151088_due_on,CAST(COALESCE(l.buyer_paid_minor,l.net_for_pay_minor) AS TEXT) AS bm,rp.currency FROM mkt_eaeu_customs_stat_queue q JOIN mkt_seller_report_line l ON l.org_id=q.org_id AND l.id=q.report_line_id JOIN mkt_seller_report rp ON rp.org_id=l.org_id AND rp.id=l.report_id AND rp.seller_cabinet_id=l.seller_cabinet_id WHERE q.org_id=$1 AND q.id=$2";
    let r = one(db, sql, bind![org, qid.as_str()]).await?;
    check_cabinet(&mut cabinet_scope(ctx, p)?, &r["seller_cabinet_id"])?;
    if !matches!(r["status"].as_str(), "PENDING" | "SUBMITTED") {
        return Err(invalid("queue item not eligible").with_status(409));
    }
    if r["compliance_track"] != "EAEU_IMPORT_INDIRECT_TAX_1151088" {
        return Err(invalid("KND 1151088 applies only to import track").with_status(409));
    }
    let ccy: CurrencyCode = field(&r, "currency")?;
    let base: WireMoney = match p.get("indirectTaxBase") {
        Some(v) => serde_json::from_value(v.clone()).map_err(invalid)?,
        None => WireMoney::new(magnitude(&r, "bm")?, ccy),
    };
    base.minor_in(ccy)
        .map_err(|e| invalid(e).with_status(422))?;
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
    // A KND filing must never stand in for an FTS registration. Use the queue ULID
    // under the import prefix so the outbox PK also rejects new-key replays.
    let eid = PrefixedUlid::parse(&format!("imp_{}", qid.ulid_body())).map_err(invalid)?;
    enqueue_outbox(db, (org, eid.as_str(), env.topic), &env.payload_jcs, now).await?;
    if r["status"] == "PENDING" {
        let sql = "UPDATE mkt_eaeu_customs_stat_queue SET status='SUBMITTED' WHERE org_id=$1 AND id=$2 AND status='PENDING'";
        if db.execute(sql, bind![org, qid.as_str()]).await? != 1 {
            return Err(invalid("queue state changed").with_status(409));
        }
    }
    jcs(
        &json!({"aggregateId":eid,"topic":TOPIC_KND_1151088,"outboxEventId":eid,"queueId":qid,"formKnd":pol.import_knd,"dueOn":due_on,"status":"SUBMITTED"}),
    )
}
