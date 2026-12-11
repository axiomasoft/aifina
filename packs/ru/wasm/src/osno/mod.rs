//! Pure OSNO profit tax (`25%` / IT `5%`), PBU 18/02 No. 121n, and Appendix 5 branch engines.
//!
//! Zero floats, zero I/O, zero hardcoded statutory tax literals.

#![forbid(unsafe_code)]

/// Appendix 5 Hamilton branch profit-tax allocator (`RU_OSNO_BRANCH_APP5`).
pub mod branch_appendix5_allocator;
/// Stage 8 OSNO FB/RB proportional allocation & close entry planner.
pub mod osno_close_adapter;
/// Corporate profit tax 25% + FIFO loss pool + 3-channel PBU 18/02 No. 121n engines.
pub mod profit_tax_25_and_pbu18;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::json::{JObj, JVal, req_minor_str, req_obj, req_str};
use crate::math::{
    PackErr, RoundingMode, checked_gl_i64, div_rounded_i128, parse_i64_str, parse_rounding_mode,
};
use crate::vat::DeltaOut;

/// Dispatches OSNO period procedures (`RU_OSNO_PROFIT_25`, `RU_OSNO_PBU18_121N`, `RU_OSNO_BRANCH_APP5`).
pub(crate) fn run(code: &str, snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    match code {
        "RU_OSNO_PROFIT_25" => profit_tax_25_and_pbu18::run_profit_tax_25(snapshot),
        "RU_OSNO_PBU18_121N" | "ru.cit.pbu18_balance_method" => {
            profit_tax_25_and_pbu18::run_pbu18_121n(snapshot)
        }
        "RU_OSNO_BRANCH_APP5" => branch_appendix5_allocator::run_branch_appendix5(snapshot),
        _ => Err(PackErr::new(
            "aifina.tax.unknown_procedure",
            format!("unknown OSNO procedure `{code}`"),
            "Use RU_OSNO_PROFIT_25, RU_OSNO_PBU18_121N, or RU_OSNO_BRANCH_APP5",
        )),
    }
}

pub(crate) fn add_i64(a: i64, b: i64, label: &str) -> Result<i64, PackErr> {
    a.checked_add(b)
        .ok_or_else(|| PackErr::invalid(format!("{label} overflow")))
}

pub(crate) fn sub_i64(a: i64, b: i64, label: &str) -> Result<i64, PackErr> {
    a.checked_sub(b)
        .ok_or_else(|| PackErr::invalid(format!("{label} overflow")))
}

pub(crate) fn money_field(obj: &JObj, key: &str, expected_ccy: &str) -> Result<i64, PackErr> {
    let m = req_obj(obj, key)?;
    let ccy = req_str(m, "currency")?;
    if ccy != expected_ccy {
        return Err(PackErr::invalid(format!(
            "currency mismatch in `{key}`: expected `{expected_ccy}`, got `{ccy}`"
        )));
    }
    req_minor_str(m, "minor")
}

pub(crate) fn opt_money_field(obj: &JObj, key: &str, expected_ccy: &str) -> Result<i64, PackErr> {
    match obj.get(key) {
        None | Some(JVal::Null) => Ok(0),
        Some(_) => money_field(obj, key, expected_ccy),
    }
}

pub(crate) fn wire_money(minor: i64, ccy: &str) -> JVal {
    JVal::Object(JObj::from([
        ("currency".into(), JVal::Str(ccy.into())),
        ("minor".into(), JVal::Str(minor.to_string())),
    ]))
}

pub(crate) fn policy_obj<'a>(batch: &'a JObj, section: &str) -> Result<&'a JObj, PackErr> {
    req_obj(
        req_obj(req_obj(batch, "catalog_attrs")?, section)?,
        "policy",
    )
}

pub(crate) fn opt_i64(obj: &JObj, key: &str, fallback: i64) -> Result<i64, PackErr> {
    match obj.get(key) {
        None | Some(JVal::Null) => Ok(fallback),
        Some(JVal::Int(n)) => Ok(*n),
        _ => Err(PackErr::invalid(format!("bad opt int `{key}`"))),
    }
}

pub(crate) fn attr_i64(row: &JObj, key: &str) -> Result<i64, PackErr> {
    let val = parse_i64_str(req_str(row, key)?)?;
    if val < 0 {
        return Err(PackErr::invalid(format!("negative policy `{key}`")));
    }
    Ok(val)
}

pub(crate) fn policy_rm(policy: &JObj, key: &str) -> Result<RoundingMode, PackErr> {
    parse_rounding_mode(req_str(policy, key)?)
}

pub(crate) fn coa_role<'a>(batch: &'a JObj, role: &str) -> Result<&'a str, PackErr> {
    let acc = req_str(req_obj(batch, "coa_profile")?, role)?;
    if acc.is_empty() {
        return Err(PackErr::invalid(format!("empty coa_profile role `{role}`")));
    }
    Ok(acc)
}

pub(crate) fn mul_div(
    amount: i64,
    num: i64,
    den: i64,
    rm: RoundingMode,
    label: &str,
) -> Result<i64, PackErr> {
    mul_div2(amount, num, 1, den, 1, rm, label)
}

pub(crate) fn mul_div2(
    a: i64,
    b: i64,
    c: i64,
    d1: i64,
    d2: i64,
    rm: RoundingMode,
    label: &str,
) -> Result<i64, PackErr> {
    let num = i128::from(a)
        .checked_mul(i128::from(b))
        .and_then(|v| v.checked_mul(i128::from(c)))
        .ok_or_else(|| PackErr::invalid(format!("{label} numerator overflow")))?;
    let den = i128::from(d1)
        .checked_mul(i128::from(d2))
        .ok_or_else(|| PackErr::invalid(format!("{label} denominator overflow")))?;
    checked_gl_i64(div_rounded_i128(num, den, rm)?, label)
}

pub(crate) fn make_delta(
    kind: &str,
    base: i64,
    tax: i64,
    gl: &str,
    tag: Option<&str>,
    meta: String,
) -> DeltaOut {
    DeltaOut {
        entry_kind: kind.into(),
        sign: if tax < 0 || (tax == 0 && base < 0) {
            -1
        } else {
            1
        },
        base_minor: base.abs(),
        tax_minor: tax.abs(),
        gl_account_code: Some(gl.into()),
        tags: tag.map(|t| alloc::vec![(t.into(), 1)]).unwrap_or_default(),
        metadata_json: meta,
    }
}

pub(crate) const fn days_in_year(y: i64) -> i64 {
    if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
        366
    } else {
        365
    }
}

pub(crate) fn parse_iso_date(date: &str) -> Result<(i64, u8, u8), PackErr> {
    crate::usn::date_parts(date)
}

/// Howard Hinnant civil-to-days integer algorithm (days since 1970-01-01).
pub(crate) const fn days_from_civil(y: i64, m: u8, d: u8) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m_i = m as i64;
    let doy = (153 * (m_i + if m_i > 2 { -3 } else { 9 }) + 2) / 5 + (d as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`], formatting `YYYY-MM-DD`.
pub(crate) fn civil_from_days(z: i64) -> String {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod regimes_tests {
    use crate::dispatch_procedure;
    use crate::json::{JVal, as_obj, parse_json, to_jcs_string};
    use crate::math::PackErr;
    use crate::vat::DeltaOut;
    use alloc::vec::Vec;

    const CAT: &str = include_str!("../../../atcp/catalogs/catalog_attributes.json");
    const COA: &str = include_str!("../../../atcp/coa_profile.json");
    const COV: &str = include_str!("../../../atcp/catalogs/coverage_registry.json");

    fn exec(code: &str, body_json: &str) -> Result<Vec<DeltaOut>, PackErr> {
        let mut map = as_obj(&parse_json(body_json)?, "body")?.clone();
        map.insert("catalog_attrs".into(), parse_json(CAT)?);
        map.insert("coa_profile".into(), parse_json(COA)?);
        if body_json.contains("territory_code") {
            map.insert("coverage_registry".into(), parse_json(COV)?);
        }
        dispatch_procedure(code, &to_jcs_string(&JVal::Object(map)))
    }

    fn is_err(code: &str, body: &str, want: &str) -> bool {
        matches!(exec(code, body), Err(e) if e.code == want)
    }

    #[test]
    fn regimes_osno_25_loss_pbu18_and_app5() -> Result<(), PackErr> {
        let base_osno = r#"{"reporting_date":"2026-12-31","ytd_tax_base_before_adjustments":{"currency":"RUB","minor":"1000000000"},"loss_pool_fifo":[{"loss_id":"l25","origin_year":2025,"remaining":{"currency":"RUB","minor":"800000000"}}]}"#;
        let d = exec("RU_OSNO_PROFIT_25", base_osno)?;
        assert_eq!(
            (d.len(), d[0].tax_minor, d[1].tax_minor),
            (3, 40_000_000, 85_000_000)
        );
        assert_eq!((d[2].base_minor, d[2].tax_minor), (500_000_000, 75_000_000));
        assert!(d[2].metadata_json.contains(r#""channel":"PNL""#));

        let it_body = r#"{"reporting_date":"2026-12-31","ytd_tax_base_before_adjustments":{"currency":"RUB","minor":"1000000000"},"loss_pool_fifo":[{"loss_id":"l25","origin_year":2025,"remaining":{"currency":"RUB","minor":"800000000"}}],"is_accredited_it":true,"it_profile_revenue":{"currency":"RUB","minor":"800000000"},"total_revenue":{"currency":"RUB","minor":"1000000000"}}"#;
        let it = exec("RU_OSNO_PROFIT_25", it_body)?;
        assert_eq!((it[0].tax_minor, it[1].tax_minor), (25_000_000, 0));

        let pbu_body = r#"{"reporting_date":"2026-12-31","old_rate_num":20,"old_rate_den":100,"new_rate_num":25,"new_rate_den":100,"accounting_profit_before_tax":{"currency":"RUB","minor":"500000000"},"current_cit_declaration":{"currency":"RUB","minor":"125000000"},"balance_items":[{"item_id":"l","origin_channel":"PNL","kind":"LOSS_CARRYFORWARD","opening_td":{"currency":"RUB","minor":"-800000000"},"carrying_amount":{"currency":"RUB","minor":"0"},"tax_base":{"currency":"RUB","minor":"300000000"},"opening_ona":{"currency":"RUB","minor":"160000000"},"opening_ono":{"currency":"RUB","minor":"0"}},{"item_id":"r","origin_channel":"OCI","kind":"ASSET","opening_td":{"currency":"RUB","minor":"100000000"},"carrying_amount":{"currency":"RUB","minor":"100000000"},"tax_base":{"currency":"RUB","minor":"0"},"opening_ona":{"currency":"RUB","minor":"0"},"opening_ono":{"currency":"RUB","minor":"20000000"}},{"item_id":"e","origin_channel":"EQUITY","kind":"LIABILITY","opening_td":{"currency":"RUB","minor":"-50000000"},"carrying_amount":{"currency":"RUB","minor":"50000000"},"tax_base":{"currency":"RUB","minor":"0"},"opening_ona":{"currency":"RUB","minor":"10000000"},"opening_ono":{"currency":"RUB","minor":"0"}}]}"#;
        let pbu = exec("ru.cit.pbu18_balance_method", pbu_body)?;
        assert_eq!(
            (pbu.len(), pbu[3].entry_kind.as_str()),
            (4, "BOOK_TAX_DIFF_PERM")
        );
        assert!(pbu[1].metadata_json.contains(r#""channel_account":"83""#));
        assert!(pbu[2].metadata_json.contains(r#""channel_account":"84""#));

        let app5_body = r#"{"rb_tax_total":{"currency":"RUB","minor":"85000000"},"branches":[{"kpp":"770101001","oktmo":"45000000","is_head":true,"fot_or_headcount":"300","os_residual":{"currency":"RUB","minor":"500000"}},{"kpp":"780101001","oktmo":"40000000","is_head":false,"fot_or_headcount":"100","os_residual":{"currency":"RUB","minor":"200000"}},{"kpp":"660101001","oktmo":"65000000","is_head":false,"fot_or_headcount":"100","os_residual":{"currency":"RUB","minor":"300000"}}]}"#;
        let app5 = exec("RU_OSNO_BRANCH_APP5", app5_body)?;
        let shares: i64 = app5.iter().map(|x| x.base_minor).sum();
        let rb_sum: i64 = app5.iter().map(|x| x.tax_minor).sum();
        assert_eq!((shares, rb_sum), (10_000_000, 85_000_000));
        Ok(())
    }

    #[test]
    fn regimes_ausn_psn_tourist_and_property() -> Result<(), PackErr> {
        let ausn_body = r#"{"period_month":"2026-03","ausn_object":"INCOME_MINUS_EXP_20","ytd_income_before_month":{"currency":"RUB","minor":"100000000"},"avg_headcount":4,"branches_count":0,"is_ausn_authorized_bank":true,"prior_loss_pool":{"currency":"RUB","minor":"0"},"operations":[{"amount":{"currency":"RUB","minor":"10000000"},"classification":"TAXABLE_INC"},{"amount":{"currency":"RUB","minor":"9500000"},"classification":"TAXABLE_EXP"}]}"#;
        let ausn = exec("RU_AUSN_MONTHLY", ausn_body)?;
        assert_eq!(
            (ausn[0].tax_minor, ausn[1].gl_account_code.as_deref()),
            (300_000, Some("69.11"))
        );
        assert!(ausn[0].metadata_json.contains(r#""min_tax_applied":true"#));
        assert!(
            ausn[0]
                .metadata_json
                .contains(r#""bank_markup_deadline_on":"2026-04-07""#)
        );
        let ex_body = r#"{"period_month":"2026-03","ausn_object":"INCOME_8","ytd_income_before_month":{"currency":"RUB","minor":"0"},"avg_headcount":1,"branches_count":0,"is_ausn_authorized_bank":true,"prior_loss_pool":{"currency":"RUB","minor":"0"},"operations":[],"requested_declaration":"RSV"}"#;
        assert!(is_err(
            "RU_AUSN_MONTHLY",
            ex_body,
            "aifina.tax.declaration_exempt_on_ausn"
        ));

        let psn_blk = r#"{"tax_year":2027,"valid_from":"2027-01-01","valid_to":"2027-12-31","potential_annual_income":{"currency":"RUB","minor":"100000000"},"prior_year_combined_income":{"currency":"RUB","minor":"1650000000"}}"#;
        assert!(is_err(
            "RU_PSN_CROSS_LIMIT",
            psn_blk,
            "aifina.tax.psn_cross_limit_breached"
        ));
        let retro_body = r#"{"tax_year":2027,"valid_from":"2027-01-01","valid_to":"2027-12-31","potential_annual_income":{"currency":"RUB","minor":"100000000"},"usn_cash_ytd":{"currency":"RUB","minor":"1000000000"},"psn_cash_ytd":{"currency":"RUB","minor":"600000000"},"paid_patent":{"currency":"RUB","minor":"2000000"}}"#;
        let retro = exec("RU_PSN_CROSS_LIMIT", retro_body)?;
        assert!(
            retro[0]
                .metadata_json
                .contains(r#""status":"LOST_RIGHT_RETRO_USN""#)
        );
        assert_eq!(retro[0].tax_minor, 2_000_000);

        let tz_b = r#"{"territory_code":"RU-SPE","tax_year":2026,"rate_num":0,"stay_days":3,"stay_net_ex_vat":{"currency":"RUB","minor":"900000"}}"#;
        let lux_b = r#"{"territory_code":"RU-SPE","tax_year":2026,"rate_num":2,"stay_days":1,"stay_gross":{"currency":"RUB","minor":"1220000"},"vat_rate_num":22,"vat_rate_den":100}"#;
        assert_eq!(
            (
                exec("RU_TOURIST_TAX", tz_b)?[0].tax_minor,
                exec("RU_TOURIST_TAX", lux_b)?[0].tax_minor
            ),
            (30_000, 20_000)
        );
        assert!(is_err(
            "RU_TOURIST_TAX",
            r#"{"territory_code":"RU-KDA","tax_year":2026}"#,
            "aifina.tax.exemption_evidence_required"
        ));
        assert!(is_err(
            "RU_TOURIST_TAX",
            r#"{"territory_code":"RU-PRI","tax_year":2026}"#,
            "aifina.tax.territory_unverified_no_pack_coverage"
        ));

        let pr_b = r#"{"tax_kind":"PROPERTY_CADASTRAL","period_date":"2027-03-31","cadastral_or_base":{"currency":"RUB","minor":"1000000000"},"rate_num":2,"rate_den":100,"period_fraction_num":1,"period_fraction_den":4}"#;
        let pr = exec("RU_CORP_PROPERTY_VERIFY", pr_b)?;
        let pm = parse_json(&pr[0].metadata_json)?;
        assert_eq!(
            as_obj(&pm, "m")?.get("suppress_knd_1110355"),
            Some(&JVal::Bool(true))
        );
        assert_eq!(pr[0].tax_minor, 5_000_000);
        Ok(())
    }
}
