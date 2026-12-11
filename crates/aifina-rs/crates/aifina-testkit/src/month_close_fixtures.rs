//! Verified tax-pack seed, P3.6 predecessor schema + FX history builder, org policy elections,
//! live GL posting helpers, and stage schedule fixtures for `month_close_scenario`.

use std::collections::BTreeMap;

use aifina_core::PrefixedUlid;
use aifina_schema_gen::{
    DualDbDdlCompiler, month_close_tables, payroll_tables, rls_manifest::pre_tax_table_specs,
};
use serde_json::{Value, json};

use crate::period_scenario::tax_pack_seed::TEST_PACK_SHA256;

/// Value strictly above IEEE-754 `2^53` (`9007199254740992`) for L0 string-wire precision tests.
pub const ABOVE_2_POW_53_MINOR: i64 = 9_007_199_254_740_993;

pub(crate) fn new_id(prefix: &str) -> Result<String, String> {
    PrefixedUlid::generate(prefix)
        .map(|u| u.to_string())
        .map_err(|e| e.to_string())
}

/// Idempotent SQL seeding the verified `regc_package` and all 8 `tax_rule` entries required by
/// `MonthCloseDAG` policy resolution (compatible with both PG 19 and SQLite 3.54+ STRICT).
#[must_use]
pub fn seed_month_close_tax_pack_sql() -> String {
    format!(
        "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
         VALUES('pkg_01J00000000000000000000001',1700000000000,'2026.1','stable','statutory',2,'{{\"alg\":\"Ed25519\"}}','{TEST_PACK_SHA256}','tax_pack')
         ON CONFLICT(id) DO NOTHING;
         INSERT INTO tax_rule(id,created_at,valid_from,valid_to,recorded_at,superseded_by_id,superseded_at,rule_key,tax_code,regime_code,rule_kind,jurisdiction_id,applicability,date_basis,rate_num,rate_den,schedule_id,formula,rounding_mode,priority,legal_source_id,freeze_until,content_package_id)
         VALUES
           ('tax_01J00000000000000000000011',1700000000000,'2020-01-01','2025-01-01',1700000000000,NULL,NULL,'profit.rate.base','PROFIT_TAX','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',20,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000001',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000012',1700000000000,'2025-01-01',NULL,1700000000000,NULL,NULL,'profit.rate.base','PROFIT_TAX','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',25,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000002',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000013',1700000000000,'2025-01-01',NULL,1700000000000,NULL,NULL,'profit.rate.fb','PROFIT_TAX_FB','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',8,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000005',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000014',1700000000000,'2025-01-01',NULL,1700000000000,NULL,NULL,'profit.rate.rb','PROFIT_TAX_RB','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',17,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000006',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000015',1700000000000,'2020-01-01',NULL,1700000000000,NULL,NULL,'vat.170.barrier','VAT_170_BARRIER','OSNO','threshold','jur_01J00000000000000000000001','all','economic_date',5,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000007',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000016',1700000000000,'2020-01-01',NULL,1700000000000,NULL,NULL,'profit.loss.cap','LOSS_CARRYFORWARD_CAP','OSNO','cap','jur_01J00000000000000000000001','all','economic_date',50,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000008',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000017',1700000000000,'2026-01-01',NULL,1700000000000,NULL,NULL,'fsbu10.period.cost','FSBU10_FORCE_PERIOD_COST','OSNO','cutover','jur_01J00000000000000000000001','all','economic_date',1,1,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000009',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000018',1700000000000,'2020-01-01',NULL,1700000000000,NULL,NULL,'norm.fot.4pct','NORMATIVE_4PCT_FOT','OSNO','cap','jur_01J00000000000000000000001','all','economic_date',4,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000010',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000019',1700000000000,'2020-01-01',NULL,1700000000000,NULL,NULL,'norm.rev.1pct','NORMATIVE_1PCT_REV','OSNO','cap','jur_01J00000000000000000000001','all','economic_date',1,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000011',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000021',1700000000000,'2020-01-01','2026-01-01',1700000000000,NULL,NULL,'vat.rate.standard','VAT','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',20,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000003',NULL,'pkg_01J00000000000000000000001'),
           ('tax_01J00000000000000000000022',1700000000000,'2026-01-01',NULL,1700000000000,NULL,NULL,'vat.rate.standard','VAT','OSNO','rate','jur_01J00000000000000000000001','all','economic_date',22,100,NULL,NULL,'HALF_UP',100,'src_01J00000000000000000000004',NULL,'pkg_01J00000000000000000000001')
         ON CONFLICT(id) DO NOTHING;"
    )
}

/// SQL seeding a `COUNTRY` jurisdiction with the given code and a production calendar for
/// `year` in which Saturdays and Sundays are `WEEKEND` and every other day is `WORKING`.
///
/// The month-close scenario hires staff, and P11.1b resolves each signed-order deadline from the
/// production calendar (fail-closed when a day is missing). Statutory holidays come from the
/// signed RU pack; the scenario only needs every date to resolve, so weekdays are enough here.
pub fn seed_weekday_production_calendar_sql(
    country_code: &str,
    year: i16,
) -> Result<String, String> {
    let jur = new_id("jur")?;
    let mut rows = Vec::new();
    let mut day = jiff::civil::date(year, 1, 1);
    while day.year() == year {
        let kind = match day.weekday() {
            jiff::civil::Weekday::Saturday | jiff::civil::Weekday::Sunday => "WEEKEND",
            _ => "WORKING",
        };
        rows.push(format!(
            "('{}','{jur}',1,'{year}-01-01',1,'{day}','{kind}',{year},'{}')",
            new_id("cal")?,
            new_id("src")?
        ));
        day = day.tomorrow().map_err(|e| e.to_string())?;
    }
    Ok(format!(
        "INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
         VALUES('{jur}',1,'{year}-01-01',1,'COUNTRY','{country_code}','/{country_code}','{{}}');
         INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
         VALUES {};",
        rows.join(",")
    ))
}

/// Compiles the actual P3.6 accepted predecessor schema (including Universal Journal, Settlement,
/// Periods, and FX Revaluation tables, excluding ONLY the 10 new P3.7 MonthClose + HR/Payroll tables).
pub fn predecessor_p36_schema(postgres: bool) -> Result<String, String> {
    let mut ddl = String::new();
    for table in pre_tax_table_specs() {
        if month_close_tables::is_month_close_table(table.name)
            || payroll_tables::is_payroll_table(table.name)
        {
            continue;
        }
        let sql = if postgres {
            DualDbDdlCompiler::compile_pg19(&table)
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&table)
        }
        .map_err(|e| e.to_string())?;
        ddl.push_str(&sql);
    }
    Ok(ddl)
}

/// Seeds realistic P3.6 predecessor history: sealed `fin_journal_entry` + `fin_entry_seal` AND
/// an accepted `fin_fx_revaluation` row (compatible with PG 19 and SQLite 3.54+ STRICT).
#[must_use]
pub fn seed_p36_journal_and_fx_history_sql(postgres: bool) -> String {
    let org = "org_01J00000000000000000000001";
    let acc = "acc_01J00000000000000000000001";
    let acv = "acv_01J00000000000000000000001";
    let grp = "jrn_01J00000000000000000000002";
    let hdr = "jrn_01J00000000000000000000001";
    let fxr = "fxr_01J00000000000000000000001";
    let dig = "a".repeat(64);
    let (b_t, b_f) = if postgres {
        ("TRUE", "FALSE")
    } else {
        ("1", "0")
    };
    format!(
        "INSERT INTO fin_account(id,org_id,code,book_scope,created_at,kind,currency,opened_on)
           VALUES('{acc}','{org}','62.01','RSBU',1000,'active','USD','2025-01-01');
         INSERT INTO fin_account_version(id,org_id,account_id,code,created_at,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu)
           VALUES('{acv}','{org}','{acc}','62.01',1000,'balance','active',{b_t},'{{}}','/','2025-01-01',1000,{b_t});
         INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,recon_bridge_code,is_sensitive_entry)
           VALUES('{grp}','{org}',2000,'{hdr}',37,'2026-02-28','{{}}','IDENTICAL',{b_f});
         INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,book_code,occurred_on,posting_period,sequence,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code,is_sensitive_entry)
           VALUES('{hdr}','{org}',2000,'{hdr}','{grp}','RSBU','2026-02-28','2026-02',37,2000,'p36 fx reval','fx_revaluation',{b_f},'operator','RUB','IDENTICAL',{b_f});
         INSERT INTO fin_journal_line(id,org_id,entry_id,created_at,book_code,line_no,account_version_id,side,amount_minor,base_amount_minor,nu_amount_minor,qty_micro,currency,is_red_storno,is_sensitive_entry)
           VALUES
             ('jln_01J00000000000000000000001','{org}','{hdr}',2000,'RSBU',1,'{acv}','debit',10000,900000,900000,0,'USD',{b_f},{b_f}),
             ('jln_01J00000000000000000000002','{org}','{hdr}',2000,'RSBU',2,'{acv}','credit',10000,900000,900000,0,'USD',{b_f},{b_f});
         INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry)
           VALUES('jcp_01J00000000000000000000001','{org}','{hdr}','RSBU',1,2,'{acv}','{acv}',900000,900000,{b_f});
         INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by)
           VALUES('{org}','{hdr}',2000,'operator');
         INSERT INTO fin_fx_revaluation(id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,bu_entry_id,pack_sha256,rule_snapshot_hash,created_at_ms)
           VALUES('{fxr}','{org}','RSBU','MONTH_END_STAGE2','2026-02-28','p36-seed-fx','{acv}','CBR:USD:2026-02-28','2026-02-28','USD','RUB',10000,88000000000,90000000000,1,880000,900000,20000,880000,880000,0,0,0,'{hdr}','{dig}','{dig}',2000);"
    )
}

/// Organization-level close elections ONLY (no caller-supplied rates, CoA bindings, or digests).
#[must_use]
pub fn close_elections_json() -> Value {
    json!({
        "directCostingEnabled": false,
        "transitMaxBusinessDays": 3,
        "specialTaxRegime": false
    })
}

/// Money wire JSON helper (`{"currency":"RUB","minor":"..."}`).
#[must_use]
pub fn rub_json(minor: i64) -> Value {
    json!({"currency": "RUB", "minor": minor.to_string()})
}

/// Generates a valid 11-digit Russian SNILS (`mod 101` checksum verified) from a 9-digit base `> 1_001_998`.
#[must_use]
pub fn valid_snils(base9: u32) -> String {
    let mut digits = [0u32; 9];
    let mut n = base9;
    for i in (0..9).rev() {
        digits[i] = n % 10;
        n /= 10;
    }
    let sum: u32 = digits
        .iter()
        .enumerate()
        .map(|(i, &d)| d * (9 - i as u32))
        .sum();
    let chk = if sum < 100 {
        sum
    } else if sum == 100 || sum == 101 {
        0
    } else {
        let r = sum % 101;
        if r == 100 { 0 } else { r }
    };
    format!(
        "{:03}-{:03}-{:03} {:02}",
        base9 / 1_000_000,
        (base9 / 1_000) % 1_000,
        base9 % 1_000,
        chk
    )
}

/// Generates a valid 12-digit Russian individual FL INN (dual checksum verified) from 10 leading digits.
#[must_use]
pub fn valid_inn12(d10: [u8; 10]) -> String {
    const W1: [u32; 10] = [7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    const W2: [u32; 11] = [3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    let c1 = (W1
        .iter()
        .zip(&d10)
        .map(|(w, &x)| w * u32::from(x))
        .sum::<u32>()
        % 11)
        % 10;
    let mut d11 = [0u8; 11];
    d11[..10].copy_from_slice(&d10);
    d11[10] = c1 as u8;
    let c2 = (W2
        .iter()
        .zip(&d11)
        .map(|(w, &x)| w * u32::from(x))
        .sum::<u32>()
        % 11)
        % 10;
    let mut out = String::with_capacity(12);
    for x in d11 {
        out.push(char::from(b'0' + x));
    }
    out.push(char::from(b'0' + c2 as u8));
    out
}

/// Builds a valid dual-book manual posting (`ledger.post_manual_memo`) for seeding live GL balances.
#[expect(
    clippy::too_many_arguments,
    reason = "compact test fixture builder for dual-book RSBU + MGMT primary journal entries"
)]
#[must_use]
pub fn primary_memo_payload(
    versions: &BTreeMap<&'static str, String>,
    date: &str,
    quarter: &str,
    dir: &str,
    art: &str,
    party: &str,
    contract: &str,
    rsbu_dr: &str,
    rsbu_cr: &str,
    mgmt_dr: &str,
    mgmt_cr: &str,
    bu: i64,
    nu: i64,
    tax_diff_code: Option<&str>,
) -> Value {
    let slots = |code: &str| match code {
        "60.01" | "62.01" | "76.АВ" | "M.AP" | "M.AR" => {
            json!({"partyId": party, "contractId": contract})
        }
        "19.02" | "19.04" | "68.02" | "M.VAT_REC" | "M.VAT_PAY" => json!({}),
        _ => json!({"directionId": dir, "articleId": art}),
    };
    let line = |code: &str, side: &str, amt: i64, l_nu: i64, tdc: Option<&str>| {
        let mut v = json!({
            "leg": {
                "accountVersionId": versions[code],
                "side": side,
                "amount": rub_json(amt),
                "baseAmount": rub_json(amt),
                "hotSlots": slots(code),
            },
            "nuAmount": rub_json(l_nu),
            "qtyMicro": "0",
            "pbu18Origin": "pnl_99",
        });
        if let Some(c) = tdc {
            v["taxDiffCode"] = json!(c);
        }
        v
    };
    let dr_nu = if matches!(rsbu_dr, "60.01" | "62.01" | "19.04") {
        0
    } else {
        nu
    };
    let cr_nu = if matches!(rsbu_cr, "60.01" | "62.01" | "19.04") {
        0
    } else {
        nu
    };
    let pair_nu = if dr_nu != 0 { dr_nu } else { cr_nu };
    let mut body = json!({
        "economicDate": date,
        "docSignedOn": date,
        "occurredOn": date,
        "functionalCurrency": "RUB",
        "reconBridgeCode": "VALUATION_POLICY_DIFF",
        "entries": [
            {
                "bookCode": "RSBU",
                "lines": [
                    line(rsbu_dr, "debit", bu, dr_nu, tax_diff_code),
                    line(rsbu_cr, "credit", bu, cr_nu, None),
                ],
                "pairs": [{"debitLineNo": 1, "creditLineNo": 2, "baseAmount": rub_json(bu), "nuAmount": rub_json(pair_nu)}],
            },
            {
                "bookCode": "MGMT",
                "lines": [
                    line(mgmt_dr, "debit", bu, 0, None),
                    line(mgmt_cr, "credit", bu, 0, None),
                ],
                "pairs": [{"debitLineNo": 1, "creditLineNo": 2, "baseAmount": rub_json(bu), "nuAmount": rub_json(0)}],
            },
        ],
    });
    if dr_nu != 0 || cr_nu != 0 {
        body["taxPeriodNu"] = json!(quarter);
    }
    body
}

/// March (`2026-03`) stage schedules (L0 currency-tagged monetary inputs; live GL drives Stages 5..9).
pub fn march_stage_data(dir: &str, art: &str, obj_ids: &[String; 3]) -> Result<Value, String> {
    let asset_id = new_id("ast")?;
    Ok(json!({
        "assets": [{
            "objectId": asset_id,
            "kind": "FA_DEPR",
            "buMinor": rub_json(0),
            "nuMinor": rub_json(2500000),
            "schedulePresent": true
        }],
        "normativeExpenses": [{
            "normCode": "NORMATIVE_4PCT_FOT",
            "ytdActualBuMinor": rub_json(100000),
            "ytdBaseMinor": rub_json(1000000),
            "alreadyAdmittedNuMinor": rub_json(0),
            "periodBookedNuMinor": rub_json(0)
        }],
        "vat170": {
            "taxableOnlyVatMinor": rub_json(10000),
            "exemptOnlyVatMinor": rub_json(5000),
            "mixedPoolVatMinor": rub_json(100000),
            "taxableRevenueMinor": rub_json(800000),
            "exemptRevenueMinor": rub_json(200000),
            "directExemptCostMinor": rub_json(60000),
            "allocatedOhrExemptMinor": rub_json(0),
            "totalAggregateCostMinor": rub_json(1000000)
        },
        "costAllocation": {
            "unsoldInventoryMinor": rub_json(0),
            "totalMerchandiseBaseMinor": rub_json(0),
            "targets": [
                {"targetKey": "ord_1", "revenueWeight": "1", "directLaborWeight": "1", "directMaterialWeight": "1"},
                {"targetKey": "ord_2", "revenueWeight": "1", "directLaborWeight": "1", "directMaterialWeight": "1"},
                {"targetKey": "ord_3", "revenueWeight": "1", "directLaborWeight": "1", "directMaterialWeight": "1"}
            ]
        },
        "deferredTaxObjects": [
            {
                "pbu18Category": "FA_DEPR", "pbu18Origin": "pnl_99",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": obj_ids[0],
                "carryingBuMinor": rub_json(2500000), "carryingNuMinor": rub_json(0), "openingTdMinor": rub_json(0),
                "rate": {"num": 25, "den": 100}
            },
            {
                "pbu18Category": "FA_REVAL", "pbu18Origin": "oci_83",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": obj_ids[1],
                "carryingBuMinor": rub_json(10000400), "carryingNuMinor": rub_json(0), "openingTdMinor": rub_json(0),
                "rate": {"num": 25, "den": 100}
            },
            {
                "pbu18Category": "FA_REVAL", "pbu18Origin": "oci_83",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": asset_id,
                "carryingBuMinor": rub_json(0), "carryingNuMinor": rub_json(400), "openingTdMinor": rub_json(0),
                "rate": {"num": 25, "den": 100}
            },
            {
                "pbu18Category": "RETRO_PBU22", "pbu18Origin": "equity_84",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": obj_ids[2],
                "carryingBuMinor": rub_json(4000000), "carryingNuMinor": rub_json(0), "openingTdMinor": rub_json(0),
                "rate": {"num": 25, "den": 100}
            }
        ],
        "defaultDirectionId": dir,
        "defaultArticleId": art
    }))
}

/// December (`2026-12`) stage schedules carrying forward the 3 PBU 18 objects and a `> 2^53`
/// `taxableRevenueMinor` to prove the full-i64 aggregate round trip.
pub fn december_stage_data(dir: &str, art: &str, obj_ids: &[String; 3]) -> Value {
    json!({
        "vat170": {
            "taxableOnlyVatMinor": rub_json(0),
            "exemptOnlyVatMinor": rub_json(0),
            "mixedPoolVatMinor": rub_json(0),
            "taxableRevenueMinor": rub_json(ABOVE_2_POW_53_MINOR),
            "exemptRevenueMinor": rub_json(0),
            "directExemptCostMinor": rub_json(0),
            "allocatedOhrExemptMinor": rub_json(0),
            "totalAggregateCostMinor": rub_json(1000000)
        },
        "costAllocation": {
            "unsoldInventoryMinor": rub_json(0),
            "totalMerchandiseBaseMinor": rub_json(0),
            "targets": []
        },
        "deferredTaxObjects": [
            {
                "pbu18Category": "FA_DEPR", "pbu18Origin": "pnl_99",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": obj_ids[0],
                "carryingBuMinor": rub_json(2500000), "carryingNuMinor": rub_json(0), "openingTdMinor": rub_json(2500000),
                "rate": {"num": 25, "den": 100}
            },
            {
                "pbu18Category": "FA_REVAL", "pbu18Origin": "oci_83",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": obj_ids[1],
                "carryingBuMinor": rub_json(10000000), "carryingNuMinor": rub_json(0), "openingTdMinor": rub_json(10000000),
                "rate": {"num": 25, "den": 100}
            },
            {
                "pbu18Category": "RETRO_PBU22", "pbu18Origin": "equity_84",
                "objectKind": "FA_ASSET", "balanceNature": "ASSET", "objectUlid": obj_ids[2],
                "carryingBuMinor": rub_json(4000000), "carryingNuMinor": rub_json(0), "openingTdMinor": rub_json(4000000),
                "rate": {"num": 25, "den": 100}
            }
        ],
        "defaultDirectionId": dir,
        "defaultArticleId": art
    })
}
