use super::*;

/// Applies a signed KS-2/KS-3 stage acceptance package with idempotent `cmd_receipt` replay.
#[expect(
    clippy::too_many_arguments,
    reason = "Dual-DB transaction entry point carries explicit clock and pack digest"
)]
pub async fn apply_ks_package(
    db: &mut impl TaxStorePort,
    pol: &RuConstructionPolicy<'_>,
    ctx: &TenantCtx,
    sys: &str,
    key: &str,
    raw: &[u8],
    period_cost: i64,
    pack_sha: &str,
    now: i64,
) -> Result<CommandReceipt> {
    let (org, dig) = (ctx.org_id.as_str(), jcs_digest(raw)?);
    if let Some(rep) = check_receipt(db, org, CMD_KS_PACKAGE, key, &dig).await? {
        return Ok(rep);
    }
    let env = KsPackageEnvelope::parse(raw)?;
    let row = resolve_pbu2(db, org, sys, &env.contract_uuid).await?;
    let (pid, cid) = (
        row["id"].clone(),
        PrefixedUlid::parse(&row["contract_id"]).map_err(invalid)?,
    );
    let (tot, cb, ua, un, dv, open_wip) = (
        col(&row, "total_rev")?,
        col(&row, "cum_billed")?,
        col(&row, "unbilled_asset")?,
        col(&row, "unbilled_net")?,
        col(&row, "def_vat")?,
        col(&row, "tax_wip")?,
    );
    let wip = open_wip + period_cost;
    let kind = match env.acceptance_kind.as_str() {
        "PARTIAL_WITH_PROTOCOL" => AcceptanceKind::PartialWithProtocol,
        "UNILATERAL_753_4" => AcceptanceKind::UnilateralStatutory,
        _ => AcceptanceKind::Bilateral,
    };
    let net_fee = env
        .gen_contractor_fee_netted
        .map_or(Ok(0), |m| m.minor_in(CurrencyCode::RUB).map_err(invalid))?;
    let ret_m = env
        .retainage_guarantee
        .minor_in(CurrencyCode::RUB)
        .map_err(invalid)?;
    let inp = AcceptanceInput {
        kind,
        claimed_and_accepted: (env.claimed_net_money()?, env.accepted_net()?),
        vat: (pol.vat_rate, pol.rounding),
        retainage_and_gen_fee: (rub(ret_m), rub(net_fee)),
        prior: PriorUnbilled {
            asset: rub(ua),
            net: rub(un),
            deferred_vat: rub(dv),
        },
        tax_wip: (rub(wip), rub((tot - cb).max(0))),
    };
    let open_ono = apply_rational_rate(un, pol.profit_tax_rate, pol.rounding).map_err(invalid)?;
    let open_ona =
        apply_rational_rate(open_wip, pol.profit_tax_rate, pol.rounding).map_err(invalid)?;
    let priors = [
        pdt("PBU2_CONTRACT", pol, 0, open_ono),
        pdt("PBU2_TAX_WIP", pol, open_ona, 0),
    ];
    let ebt = (inp.claimed_and_accepted.1.minor - un) - period_cost;
    let cur_tax = apply_rational_rate(
        (inp.claimed_and_accepted.1.minor - wip).max(0),
        pol.profit_tax_rate,
        pol.rounding,
    )
    .map_err(invalid)?;
    let pbu18 = Pbu18CloseCtx {
        contract_ulid: &cid,
        period_amounts: (ebt, cur_tax, 0),
        opening_tds: (un, -open_wip, 0),
        prior_pbu18: &priors,
        pack_sha256: pack_sha,
    };
    let act_no = format!("KS2-{}", env.stage_number);
    let b = plan_ru_acceptance(pol, &inp, rub(period_cost), &act_no, &pbu18)?;
    let (act_id, p) = (uid("doc")?, &b.plan);
    db.execute(
        "INSERT INTO cns_ks2_act(id,org_id,pbu2_contract_id,stage_number,act_number,signed_on,acceptance_mode,claimed_net_minor,accepted_net_minor,disputed_net_minor,works_net_minor,vat_full_minor,works_gross_minor,released_nu_wip_minor,withheld_retainage_minor,payable_ks3_minor,smeta421_digest,edo_envelope_ref,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
        bind! { act_id.as_str(), org, pid.as_str(), i64::from(env.stage_number), act_no.as_str(), env.accepted_on.to_string(), env.acceptance_kind.as_str(), inp.claimed_and_accepted.0.minor, p.works_net.minor, p.disputed_net.minor, p.works_net.minor, p.vat_full.minor, p.works_gross.minor, p.tax_wip_split.0.minor, p.retainage_and_payable.0.minor, p.retainage_and_payable.1.minor, env.smeta421_digest.as_str(), env.edo_envelope_ref.as_str(), now },
    ).await?;
    let mut ret_id_out = Value::Null;
    if p.retainage_and_payable.0.minor > 0 {
        let rid = uid("ret")?;
        let side = if matches!(env.role, ConstructionRoleWire::Developer) {
            "CUSTOMER_LIABILITY"
        } else {
            "CONTRACTOR_ASSET"
        };
        let rdate = env
            .retainage_release_date
            .ok_or_else(|| invalid("retainageReleaseDate required"))?
            .to_string();
        db.execute(
            "INSERT INTO cns_retentions(id,org_id,ks2_act_id,retention_side,retained_amount_minor,open_retained_minor,retainage_release_date,status,created_at) VALUES($1,$2,$3,$4,$5,$5,$6,'HELD_WARRANTY',$7)",
            bind! { rid.as_str(), org, act_id.as_str(), side, p.retainage_and_payable.0.minor, rdate, now },
        ).await?;
        ret_id_out = json!(rid.as_str());
    }
    let (nb, nu, nun, ndv) = (
        cb + p.works_net.minor,
        ua - p.closed_unbilled.0.minor,
        un - p.closed_unbilled.1.minor,
        dv - p.closed_unbilled.2.minor,
    );
    let status = if nb >= tot && nu == 0 && ndv == 0 {
        "COMPLETED_CLOSED"
    } else {
        "ACTIVE"
    };
    db.execute(
        "UPDATE cns_contract_pbu2 SET cum_billed_net_minor=$3,unbilled_asset_minor=$4,unbilled_net_minor=$5,deferred_vat_minor=$6,tax_wip_minor=$7,loss_provision_minor=0,status=$8 WHERE org_id=$1 AND id=$2",
        bind! { org, pid.as_str(), nb, nu, nun, ndv, p.tax_wip_split.1.minor, status },
    ).await?;
    let data = json!({"ks2ActId": act_id.as_str(), "retentionId": ret_id_out, "status": status, "vatFull": {"currency": "RUB", "minor": p.vat_full.minor.to_string()}, "payableKs3": {"currency": "RUB", "minor": p.retainage_and_payable.1.minor.to_string()}, "kvo": b.sales_book.first().map(|s| s.kvo.as_str())});
    store_receipt(db, (org, CMD_KS_PACKAGE, key, &dig, now), data).await
}
