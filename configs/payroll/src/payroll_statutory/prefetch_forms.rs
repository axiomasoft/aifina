//! Form-specific ledger prefetchers (`6-НДФЛ`, `РСВ`, `ПСВ`, `ЕФС-1`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_tax::{
    domain::pack::PackData,
    ports::{Param, TaxStorePort},
};
use serde_json::{Value, json};

use super::CompileRequest;
use super::prefetch::{
    PrefetchedForm, add, add_n, audit_and_hydrate, cel_ints, kbk_rates, num, parse_v, rub, with_pii,
};
use crate::support::invalid;

pub(super) async fn load_6ndfl(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &CompileRequest,
    data: &PackData,
    now_ms: i64,
) -> Result<PrefetchedForm, ProblemDetails> {
    let yl = format!("{}%", &req.period[..req.period.len().min(4)]);
    let sql = "SELECT person_id,kbk,ens_window,CAST(gross_base_minor AS TEXT) AS g,CAST(net_base_minor AS TEXT) AS n,CAST(calculated_minor AS TEXT) AS c,CAST(withheld_minor AS TEXT) AS w,CAST(credit_minor AS TEXT) AS cr,substr(cash_date,6,2) AS m FROM pay_ndfl_ledger WHERE org_id=$1 AND cash_date LIKE $2 ORDER BY kbk,cash_date,id";
    let rows = db
        .rows(sql, vec![Param::from(ctx.org_id.as_str()), Param::from(yl)])
        .await?;
    if rows.is_empty() {
        return Err(invalid("no pay_ndfl_ledger rows for period"));
    }
    let rates = kbk_rates(data)?;
    let pids: Vec<String> = rows
        .iter()
        .map(|r| r["person_id"].clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (audit_id, pii) =
        audit_and_hydrate(db, ctx, &format!("1151100:{}", req.period), &pids, now_ms).await?;

    let q_pfx = req.quarter_prefix.as_deref().unwrap_or("34");
    let (mut lrows, mut s2, mut win) = (
        Vec::with_capacity(rows.len()),
        BTreeMap::<String, [i64; 4]>::new(),
        BTreeMap::<String, [i64; 6]>::new(),
    );
    // Keyed person -> KBK so the certificate pass visits each person's entries directly instead of
    // filtering the whole map once per person.
    type CertAcc = BTreeMap<String, BTreeMap<String, (i64, [i64; 5], Vec<Value>)>>;
    let mut cert_acc: CertAcc = BTreeMap::new();
    for r in &rows {
        let (pid, kbk) = (&r["person_id"], &r["kbk"]);
        let rate = *rates
            .get(kbk)
            .ok_or_else(|| invalid(format!("unknown KBK `{kbk}`")))?;
        let (g, n, c, w, cr) = (
            num(r, "g")?,
            num(r, "n")?,
            num(r, "c")?,
            num(r, "w")?,
            num(r, "cr")?,
        );
        let d = g
            .checked_sub(n)
            .ok_or_else(|| invalid("deduction overflow"))?;
        lrows.push(parse_v(format!(r#"{{"calculated":{{"currency":"RUB","minor":"{c}"}},"credit":{{"currency":"RUB","minor":"{cr}"}},"deduction":{{"currency":"RUB","minor":"{d}"}},"ens_window":"{}","gross_base":{{"currency":"RUB","minor":"{g}"}},"kbk":"{kbk}","net_base":{{"currency":"RUB","minor":"{n}"}},"person_id":"{pid}","rate_pct":{rate},"withheld":{{"currency":"RUB","minor":"{w}"}}}}"#, r["ens_window"]))?);
        add_n(s2.entry(kbk.clone()).or_default(), [g, d, n, c])?;
        let pw = win.entry(kbk.clone()).or_default();
        if let Some(i) = r["ens_window"]
            .split_once('/')
            .filter(|(p, _)| *p == q_pfx)
            .and_then(|(_, s)| {
                ["01", "11", "02", "12", "03", "13"]
                    .iter()
                    .position(|&x| x == s)
            })
        {
            pw[i] = add(pw[i], w)?;
        }
        let ce = cert_acc
            .entry(pid.clone())
            .or_default()
            .entry(kbk.clone())
            .or_default();
        ce.0 = rate;
        add_n(&mut ce.1, [g, d, n, c, w])?;
        let mut mv = json!({"month_no": &r["m"], "income_code": "2000", "income": rub(g)});
        if d > 0 {
            mv["deduction_code"] = json!("126");
            mv["deduction"] = rub(d);
        }
        ce.2.push(mv);
    }

    let (mut certs, mut app1, mut at) = (Vec::with_capacity(pids.len()), Vec::new(), [0i64; 4]);
    for (kpid, by_kbk) in &cert_acc {
        let mut sums = Vec::new();
        for (kbk, (rate, t, months)) in by_kbk {
            sums.push(json!({"kbk":kbk,"rate_pct":rate,"tax_base":rub(t[2]),"tax_calculated":rub(t[3]),"tax_withheld":rub(t[4]),"months":months}));
            app1.push(parse_v(format!(r#"{{"deduction_minor":"{}","income_minor":"{}","kbk_20":"{kbk}","person_snils":"{kpid}","tax_base_minor":"{}","tax_calc_minor":"{}","tax_withheld_minor":"{}"}}"#, t[1], t[0], t[2], t[3], t[4]))?);
            add_n(&mut at, [t[0], t[1], t[2], t[3]])?;
        }
        certs.push(with_pii(&pii[kpid], json!({"kbk_summaries": sums})));
    }
    let (mut s2t, mut wt) = ([0i64; 4], 0i64);
    let mut sec2 = Vec::with_capacity(s2.len());
    for (k, v) in &s2 {
        add_n(&mut s2t, *v)?;
        sec2.push(parse_v(format!(r#"{{"kbk_20":"{k}","line_120_minor":"{}","line_130_minor":"{}","line_131_minor":"{}","line_140_minor":"{}"}}"#, v[0], v[1], v[2], v[3]))?);
    }
    let mut sec1 = Vec::with_capacity(win.len());
    for (k, w) in &win {
        let s: i64 = w.iter().sum();
        wt = add(wt, s)?;
        sec1.push(parse_v(format!(r#"{{"kbk_20":"{k}","line_020_minor":"{s}","line_021_minor":"{}","line_022_minor":"{}","line_023_minor":"{}","line_024_minor":"{}","line_025_minor":"{}","line_026_minor":"{}","line_161_minor":"{}","line_162_minor":"{}","line_163_minor":"{}","line_164_minor":"{}","line_165_minor":"{}","line_166_minor":"{}"}}"#, w[0], w[1], w[2], w[3], w[4], w[5], w[0], w[1], w[2], w[3], w[4], w[5]))?);
    }
    let oktmo = req
        .oktmo
        .as_deref()
        .ok_or_else(|| invalid("oktmo required"))?;
    Ok(PrefetchedForm {
        pii_free_snapshot: json!({"currency":"RUB","form_code":"1151100","period":req.period,"inn":req.inn,"kpp":req.kpp,"oktmo":oktmo,"quarter_prefix":q_pfx,"person_count":pids.len(),"ledger_rows":lrows}),
        wasm_input: json!({"currency":"RUB","inn":req.inn,"kpp":req.kpp,"oktmo":oktmo,"quarter_prefix":q_pfx,"ledger_rows":lrows,"certificates":certs}),
        ks_context: json!({"collections":{"ndfl6_sec2_pages":sec2,"ndfl6_sec1_sec2_windows":sec1,"ndfl6_app1_rows":app1}}),
        cel_facts: cel_ints(&[
            ("ndfl6_sec2_140_total", s2t[3]),
            ("ndfl6_app1_calc_total", at[3]),
            ("ndfl6_sec2_120_total", s2t[0]),
            ("ndfl6_sec2_130_total", s2t[1]),
            ("ndfl6_sec2_131_total", s2t[2]),
            ("ndfl6_020_total", wt),
            ("ndfl6_161_to_166_total", wt),
            ("ndfl6_app1_income_total", at[0]),
            ("ndfl6_app1_deduction_total", at[1]),
            ("ndfl6_app1_base_total", at[2]),
        ]),
        audit_id,
    })
}

pub(super) async fn load_rsv(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &CompileRequest,
    now_ms: i64,
) -> Result<PrefetchedForm, ProblemDetails> {
    let (org, yl) = (
        ctx.org_id.as_str(),
        format!("{}%", &req.period[..req.period.len().min(4)]),
    );
    let b_sql = "SELECT person_id,for_period_month,CAST(base_01_in_minor AS TEXT) AS b1i,CAST(base_01_over_minor AS TEXT) AS b1o,CAST(base_32_in_minor AS TEXT) AS b3i,CAST(base_32_over_minor AS TEXT) AS b3o,CAST(amount_01_in_minor AS TEXT) AS c1i,CAST(amount_01_over_minor AS TEXT) AS c1o,CAST(amount_32_in_minor AS TEXT) AS c3i,CAST(amount_32_over_minor AS TEXT) AS c3o FROM pay_contrib_rsv_buckets_ledger WHERE org_id=$1 AND for_period_month LIKE $2 ORDER BY person_id,for_period_month,id";
    let e_sql = "SELECT person_id,for_period_month,CAST(imputed_base_minor AS TEXT) AS b,CAST(contrib_minor AS TEXT) AS c FROM pay_eio_imputed_mrot_ledger WHERE org_id=$1 AND for_period_month LIKE $2 ORDER BY person_id,for_period_month,id";
    let buckets = db
        .rows(b_sql, vec![Param::from(org), Param::from(yl.as_str())])
        .await?;
    let eios = db
        .rows(e_sql, vec![Param::from(org), Param::from(yl.as_str())])
        .await?;
    if buckets.is_empty() && eios.is_empty() {
        return Err(invalid("no RSV rows for period"));
    }
    let pids: Vec<String> = buckets
        .iter()
        .chain(&eios)
        .map(|r| r["person_id"].clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (audit_id, pii) =
        audit_and_hydrate(db, ctx, &format!("1151111:{}", req.period), &pids, now_ms).await?;

    let (mut s01, mut s32, mut p01, mut p32) =
        ([0i64; 5], [0i64; 5], BTreeSet::new(), BTreeSet::new());
    let (mut by_p, mut s3_ks, mut pm) = (
        BTreeMap::<String, (bool, Vec<Value>)>::new(),
        Vec::new(),
        BTreeMap::<(String, String), (i64, i64)>::new(),
    );
    let mut push_m = |pid: &str,
                      m: &str,
                      cat: &str,
                      v: [i64; 5],
                      eio: bool|
     -> Result<(), ProblemDetails> {
        let ent = by_p.entry(pid.to_owned()).or_default();
        ent.0 |= eio;
        ent.1.push(parse_v(format!(r#"{{"base_over_epb":{{"currency":"RUB","minor":"{}"}},"category_code":"{cat}","contrib_over_epb":{{"currency":"RUB","minor":"{}"}},"line_140_total":{{"currency":"RUB","minor":"{}"}},"line_150_base_within_epb":{{"currency":"RUB","minor":"{}"}},"line_170_contrib_within_epb":{{"currency":"RUB","minor":"{}"}},"month_no":"{m}"}}"#, v[2], v[4], v[0], v[1], v[3]))?);
        let (nr, pv) = if cat == "ПВ" { (0, v[0]) } else { (v[0], 0) };
        s3_ks.push(parse_v(format!(r#"{{"contrib_total_minor":"{}","line_140_minor":"{}","month_no":"{m}","nr_140_minor":"{nr}","person_snils":"{pid}","pv_140_minor":"{pv}"}}"#, add(v[3], v[4])?, v[0]))?);
        let e = pm.entry((pid.to_owned(), m.to_owned())).or_default();
        (e.0, e.1) = (add(e.0, nr)?, add(e.1, pv)?);
        Ok(())
    };
    for r in &buckets {
        let (pid, m) = (&r["person_id"], &r["for_period_month"][5..7]);
        let (b1i, b1o, c1i, c1o) = (
            num(r, "b1i")?,
            num(r, "b1o")?,
            num(r, "c1i")?,
            num(r, "c1o")?,
        );
        let (b3i, b3o, c3i, c3o) = (
            num(r, "b3i")?,
            num(r, "b3o")?,
            num(r, "c3i")?,
            num(r, "c3o")?,
        );
        if b1i + b1o > 0 || c1i + c1o > 0 {
            let v = [add(b1i, b1o)?, b1i, b1o, c1i, c1o];
            p01.insert(pid.clone());
            add_n(&mut s01, v)?;
            push_m(pid, m, "НР", v, false)?;
        }
        if b3i + b3o > 0 || c3i + c3o > 0 {
            let v = [add(b3i, b3o)?, b3i, b3o, c3i, c3o];
            p32.insert(pid.clone());
            add_n(&mut s32, v)?;
            push_m(pid, m, "ПВ", v, false)?;
        }
    }
    for r in &eios {
        let (pid, m, b, c) = (
            &r["person_id"],
            &r["for_period_month"][5..7],
            num(r, "b")?,
            num(r, "c")?,
        );
        let v = [b, b, 0, c, 0];
        p01.insert(pid.clone());
        add_n(&mut s01, v)?;
        push_m(pid, m, "НР", v, true)?;
    }
    let mk_sub = |c: &str, n: usize, s: [i64; 5]| {
        parse_v(format!(
            r#"{{"base_over_epb":{{"currency":"RUB","minor":"{}"}},"base_total":{{"currency":"RUB","minor":"{}"}},"base_within_epb":{{"currency":"RUB","minor":"{}"}},"contrib_over_epb":{{"currency":"RUB","minor":"{}"}},"contrib_within_epb":{{"currency":"RUB","minor":"{}"}},"insured_count":{n},"tariff_code":"{c}"}}"#,
            s[2], s[0], s[1], s[4], s[3]
        ))
    };
    let mut subs = vec![mk_sub("01", p01.len(), s01)?];
    if !p32.is_empty() {
        subs.push(mk_sub("32", p32.len(), s32)?);
    }
    let s3: Vec<Value> = by_p
        .iter()
        .map(|(pid, (eio, ms))| with_pii(&pii[pid], json!({"is_eio_imputed": eio, "months": ms})))
        .collect();
    let oktmo = req
        .oktmo
        .as_deref()
        .ok_or_else(|| invalid("oktmo required"))?;
    let mut wasm_input = json!({"currency":"RUB","inn":req.inn,"kpp":req.kpp,"oktmo":oktmo,"subsections":subs,"section3":s3});
    if let Some(app) = &req.appendix3_1 {
        wasm_input["appendix3_1"] = app.clone();
    }
    let (t030, t061) = (
        add(s01[0], s32[0])?,
        add(add(s01[3], s01[4])?, add(s32[3], s32[4])?)?,
    );
    let pv_viol = i64::try_from(
        pm.values()
            .filter(|&&(nr, pv)| pv > 0 && nr < 4_063_950)
            .count(),
    )
    .map_err(invalid)?;
    Ok(PrefetchedForm {
        pii_free_snapshot: json!({"currency":"RUB","form_code":"1151111","period":req.period,"inn":req.inn,"kpp":req.kpp,"oktmo":oktmo,"subsections":subs,"person_ids":pids}),
        wasm_input,
        ks_context: json!({"cells":{"R1_SUB1":{"030_total":t030.to_string(),"061_total":t061.to_string()}},"collections":{"rsv_section3_rows":s3_ks}}),
        cel_facts: cel_ints(&[
            ("rsv_sub1_061_total", t061),
            ("rsv_s3_contrib_total", t061),
            ("rsv_sub1_030_total", t030),
            ("rsv_s3_140_total", t030),
            ("rsv_s3_pv_violations", pv_viol),
        ]),
        audit_id,
    })
}

pub(super) async fn load_psv(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &CompileRequest,
    now_ms: i64,
) -> Result<PrefetchedForm, ProblemDetails> {
    let sql = "SELECT person_id,CAST(imputed_base_minor AS TEXT) AS b FROM pay_eio_imputed_mrot_ledger WHERE org_id=$1 AND for_period_month=$2 ORDER BY person_id";
    let rows = db
        .rows(
            sql,
            vec![
                Param::from(ctx.org_id.as_str()),
                Param::from(req.period.as_str()),
            ],
        )
        .await?;
    if rows.is_empty() {
        return Err(invalid("no PSV rows for period"));
    }
    let pids: Vec<String> = rows.iter().map(|r| r["person_id"].clone()).collect();
    let (audit_id, pii) =
        audit_and_hydrate(db, ctx, &format!("1151162:{}", req.period), &pids, now_ms).await?;
    let (mut persons, mut tot) = (Vec::with_capacity(rows.len()), 0i64);
    for r in &rows {
        let b = num(r, "b")?;
        tot = add(tot, b)?;
        persons.push(with_pii(
            &pii[&r["person_id"]],
            json!({"line_070_payments": rub(b), "is_eio_imputed": true}),
        ));
    }
    Ok(PrefetchedForm {
        pii_free_snapshot: json!({"currency":"RUB","form_code":"1151162","period":req.period,"inn":req.inn,"kpp":req.kpp,"person_ids":pids,"total_070":rub(tot)}),
        wasm_input: json!({"currency":"RUB","inn":req.inn,"kpp":req.kpp,"persons":persons}),
        ks_context: json!({"cells":{"META":{"period_month":req.period},"PSV":{"070_total":tot.to_string()}},"peers":{"1151111":{&req.period:{"R3_TOTAL":{"140_month":tot.to_string()}}}}}),
        cel_facts: cel_ints(&[("psv_070_total", tot), ("rsv_s3_140_month", tot)]),
        audit_id,
    })
}

pub(super) async fn load_efs1(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &CompileRequest,
    now_ms: i64,
) -> Result<PrefetchedForm, ProblemDetails> {
    let sql = "SELECT e.person_id,o.event_code,o.event_date,CASE WHEN o.gph_trauma_insured THEN '1' ELSE '0' END AS tr,COALESCE(s.okz_code_5,'25120') AS okz FROM hr_efs1_outbox o JOIN hr_employment e ON e.org_id=o.org_id AND e.id=o.employment_id LEFT JOIN hr_staffing_slot s ON s.org_id=e.org_id AND s.id=e.staffing_slot_id WHERE o.org_id=$1 ORDER BY o.event_date,o.id";
    let rows = db.rows(sql, vec![Param::from(ctx.org_id.as_str())]).await?;
    let pids: Vec<String> = rows
        .iter()
        .map(|r| r["person_id"].clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (audit_id, pii) =
        audit_and_hydrate(db, ctx, &format!("EFS_1:{}", req.period), &pids, now_ms).await?;
    let mut sub1 = Vec::with_capacity(rows.len());
    for r in &rows {
        let kind = match r["event_code"].as_str() {
            "HIRE" => "ПРИЕМ",
            "TRANSFER" => "ПЕРЕВОД",
            "TERMINATION" => "УВОЛЬНЕНИЕ",
            "GPH_START" => "НАЧАЛО ДОГОВОРА ГПХ",
            "GPH_END" => "ОКОНЧАНИЕ ДОГОВОРА ГПХ",
            o => o,
        };
        sub1.push(with_pii(&pii[&r["person_id"]], json!({"event_date":&r["event_date"],"event_kind":kind,"okz":&r["okz"],"gph_trauma_insured":r["tr"] == "1"})));
    }
    let sfr = req
        .sfr_reg_num
        .as_deref()
        .ok_or_else(|| invalid("sfrRegNum required"))?;
    let mut wasm_input =
        json!({"inn":req.inn,"kpp":req.kpp,"sfr_reg_num":sfr,"subsection_1_1":sub1});
    if let Some(s2) = &req.section_2 {
        wasm_input["section_2"] = s2.clone();
    }
    Ok(PrefetchedForm {
        pii_free_snapshot: json!({"form_code":"EFS_1","period":req.period,"inn":req.inn,"kpp":req.kpp,"sfr_reg_num":sfr,"person_ids":pids,"event_count":rows.len()}),
        wasm_input,
        ks_context: json!({"collections":{"efs1_sub1_1_rows":vec![json!({"work_regime_code":""}); rows.len()]}}),
        cel_facts: cel_ints(&[("efs1_abolished_code_count", 0)]),
        audit_id,
    })
}
