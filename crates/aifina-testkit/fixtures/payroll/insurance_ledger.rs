//! A populated predecessor, posted orders and book/tax controls for both writers.
use super::insurance_case::*;
use aifina_core::{TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_testkit::{document_scenario::Call, month_close_fixtures::*};
use serde_json::json;
use std::fmt::Write;
pub(super) const TABLES: [&str; 5] = [
    "hr_leave_working_year_ledger",
    "pay_earnings_posting",
    "pay_sedo_eln_case",
    "pay_sedo_message_log",
    "pay_vacation_reserve_9601_snap",
];
pub(super) const PEER: &str = "org_01J00000000000000000000004";
const PERSON: &str = "pty_01J00000000000000000000014";
const ART: &str = "art_01J00000000000000000000015";
pub(super) fn baseline(path: &std::path::Path, pg: bool) -> Check<String> {
    let mut selected = String::new();
    for (is_pg, file) in [
        (true, "pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
        (false, "sqlite/0003_sdk_baseline_tables_strict.sql"),
    ] {
        let blob = std::process::Command::new("git")
            .args(["show", &format!("965b9120:migrations/{file}")])
            .output()?;
        assert!(blob.status.success());
        let target = path.join(file.replace('/', "-"));
        std::fs::write(&target, blob.stdout)?;
        let ddl = std::fs::read_to_string(target)?;
        assert!(ddl.contains("hr_employment") && !ddl.contains("pay_sedo_eln_case"));
        if pg == is_pg {
            selected = ddl;
        }
    }
    Ok(selected)
}
fn blob(pg: bool, bytes: &[u8]) -> String {
    let v = hex::encode(bytes);
    if pg {
        format!("decode('{v}','hex')")
    } else {
        format!("X'{v}'")
    }
}
pub(super) fn lite(ctx: &TenantCtx, pg: bool) -> Check<String> {
    let org = &ctx.org_id;
    let tenant = &ctx.tenant_id;
    let other = PEER;
    let blind = "b".repeat(64);
    let encrypted = blob(pg, b"opaque");
    let finalize = if pg {
        "SELECT set_config('axioma.month_close_finalizing','run_01J00000000000000000000012',true);"
    } else {
        ""
    };
    let calendar = seed_weekday_production_calendar_sql("ZZ", 2026)?;
    let mut sql=format!("{calendar}
    INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;
    INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
    VALUES('{org}','{tenant}',1,'Employer','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}'),('{other}','{tenant}',1,'Peer','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');
    INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES('{org}','{DIR}',1,'Personnel','personnel',TRUE,'/');
    INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at)
    VALUES('{org}','pii_01J00000000000000000000011','{PERSON}','{blind}',{encrypted},1);
    INSERT INTO hr_person(org_id,id,hr_pii_vault_id,snils_blind_idx,created_at) VALUES('{org}','{PERSON}','pii_01J00000000000000000000011','{blind}',1);
    INSERT INTO hr_employment(org_id,id,person_id,direction_id,employment_kind,hired_on,created_at) VALUES('{org}','{EMP}','{PERSON}','{DIR}','PRIMARY_TD','2024-12-01',1);
    INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES('{org}','RSBU','2025-11','SOFT_CLOSED',7,'{}',1);
    INSERT INTO fin_month_close_run(id,org_id,book_code,posting_period,input_fingerprint,status,started_at,completed_at) VALUES('run_01J00000000000000000000012','{org}','RSBU','2025-11','{}','RUNNING',1,NULL);
    INSERT INTO tax_deferred_item_snap(id,org_id,close_run_id,pbu18_category,pbu18_origin,profit_tax_rate_num,profit_tax_rate_den,object_kind,balance_nature,object_ulid,carrying_bu_minor,carrying_nu_minor,opening_td_minor,closing_td_minor,deferred_tax_minor,created_at)
    VALUES('tdi_01J00000000000000000000012','{org}','run_01J00000000000000000000012','PRIOR_PROVISION','pnl_99',20,100,'PROVISION_96','LIABILITY','rsv_01J00000000000000000000099',0,10000,10000,10000,2000,1);
    INSERT INTO tax_deferred_balance_snap(id,org_id,close_run_id,posting_period,pbu18_category,pbu18_origin,profit_tax_rate_num,profit_tax_rate_den,carrying_bu_minor,carrying_nu_minor,taxable_td_sum_minor,target_ona_09_minor,target_ono_77_minor,delta_ona_09_minor,delta_ono_77_minor,created_at)
    VALUES('tdb_01J00000000000000000000012','{org}','run_01J00000000000000000000012','2025-11','PRIOR_PROVISION','pnl_99',20,100,0,10000,10000,0,2000,0,0,1);
    {finalize}
    UPDATE fin_month_close_run SET status='SUCCEEDED',completed_at=2,precheck_36_report_jcs='{{\"checksEvaluated\":36,\"passed\":true}}',completed_stages_jcs='[\"STAGE0_PRECHECK\",\"STAGE1A_ASSETS\",\"STAGE1B_PREPAID_DEFERRED\",\"STAGE1C_VACATION_RESERVE\",\"STAGE1D_AVCO_TRUE_UP\",\"STAGE2_FX_REVALUATION\",\"STAGE3_DOUBTFUL_DEBT\",\"STAGE4_NORMATIVE_EXPENSES\",\"STAGE5_COST_POOLS\",\"STAGE6_ADMIN_SELLING\",\"STAGE7_FINANCIAL_RESULT\",\"STAGE8_CURRENT_TAX\",\"STAGE9_DEFERRED_TAX\",\"STAGE10_FINALIZE\"]' WHERE org_id='{org}' AND posting_period='2025-11';",ctx.actor_id,jcs_sha256_hex(&(EMP,"2025-12",293000))?);
    for i in 0..12 {
        let start = jiff::civil::date(2025, 12, 1).checked_add(jiff::Span::new().months(i))?;
        let m = &start.to_string()[..7];
        writeln!(sql,"INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,component_class,created_at)
        VALUES('pcr_{i:026}','{org}','{PERSON}','{EMP}','{DIR}','{m}','{m}','{start}','{}','SALARY',10,'2000','RES_MAIN_5STEP',20000,293000,'TIME_BASED',1);",start.last_of_month())?;
    }
    Ok(sql)
}
pub(super) fn history(ctx: &TenantCtx) -> Check<String> {
    let hash = jcs_sha256_hex(&(EMP, "2025-12", 293000))?;
    Ok(format!("SELECT COUNT(*) FROM pay_calc_register p JOIN hr_employment e ON e.id=p.employment_id AND e.org_id=p.org_id
    JOIN fin_month_close_run r ON r.org_id=e.org_id JOIN fin_period_lock l ON l.org_id=r.org_id AND l.period_id=r.posting_period
    WHERE p.org_id='{}' AND e.id='{EMP}' AND p.amount_minor=293000 AND p.component_code='SALARY' AND p.id LIKE 'pcr_000000000000000000000000%'
    AND r.status='SUCCEEDED' AND r.input_fingerprint='{hash}' AND l.lock_status='SOFT_CLOSED' AND l.lock_epoch=7",ctx.org_id))
}
pub(super) fn setup(ctx: &TenantCtx, pg: bool) -> Check<String> {
    use sha2::{Digest, Sha256};
    let org = &ctx.org_id;
    let tenant = &ctx.tenant_id;
    let release =
        aifina_pack_ru_pack_builder::release_candidate::prepare_release("2026.10.0", vec![])?;
    let (manifest, data) = release.parse()?;
    let pack = manifest.pack_id;
    let digest = hex::encode(Sha256::digest(&release.bytes));
    let bytes = blob(pg, &release.bytes);
    let manifest = std::str::from_utf8(&release.manifest)?.replace('\'', "''");
    let data = canonicalize_jcs_string(&data)?.replace('\'', "''");
    let policy = canonicalize_jcs_string(
        &json!({"payrollAccounts":{"RSBU":{"expense":{"code":"26","articleId":ART},"vacation_reserve":{"code":"96.01"},"payable":{"code":"70.01"},"insurance":{"code":"69.09"},"injury":{"code":"69.11"}}},
    "payrollContributions":{"tariff":"eligible_sme","injury":{"num":1,"den":1000},"tax":[rub_json(10000),{"num":1,"den":10},rub_json(510)]}}),
    )?;
    let ext = canonicalize_jcs_string(
        &json!({"kind":"vacation","employmentId":EMP,"through":"2026-12-01","days":1,"year":{"start":"2026-12-01","annualDays":28,"exclusions":[0,0]}}),
    )?;
    Ok(format!("{}
    INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('pkg_01J00000000000000000000003',0,'1','stable','statutory',2,'{{}}','{digest}','tax_pack');
    INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('jur_01J00000000000000000000001','ZZ','COUNTRY','Test','RUB','2020-01-01');
    INSERT INTO tax_pack_install(org_id,id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
    VALUES('{org}','tax_01J00000000000000000000030','{tenant}','{pack}','jur_01J00000000000000000000001','2026.10.0','{digest}','verified','ACTIVE',1,'pkg_01J00000000000000000000003','{manifest}','{data}',{bytes},'{{}}');
    INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES('{org}','pol_01J00000000000000000000012','2026-01-01',1,'{policy}');
    INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
    VALUES('{ORDER}','{org}',1,'payroll.earnings.order','101',1,'2026-12-01','{DIR}','POSTED','RUB',0,0,'local','{ext}',1,'{}',1);
    INSERT INTO hr_leave_working_year_ledger(org_id,id,employment_id,direction_id,person_id,source_id,year_start,year_end,earned_days_milli,used_days_milli)
    VALUES('{org}','lve_01J00000000000000000000011','{EMP}','{DIR}','{PERSON}','doc_01J00000000000000000000015','2025-12-01','2026-12-01',2000,0);
    INSERT INTO pay_vacation_reserve_9601_snap(org_id,id,employment_id,direction_id,person_id,source_id,period_month,revision,currency,current_bu_minor,current_nu_minor,target_bu_minor,target_nu_minor,pack_sha256)
    VALUES('{org}','rsv_01J00000000000000000000011','{EMP}','{DIR}','{PERSON}','doc_01J00000000000000000000015','2026-12',1,'RUB',5000,0,5000,0,'{digest}');",seed_month_close_tax_pack_sql(),ctx.actor_id))
}
pub(super) async fn bootstrap(send: &impl AsyncFn(Call) -> Outcome) {
    for (tag, profile) in [
        (
            "book",
            include_str!("../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),
        ),
        (
            "mgmt",
            include_str!("../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json"),
        ),
    ] {
        assert_eq!(
            send(Call::new(
                "coa.profile.bootstrap",
                tag,
                json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2024-01-01"})
            ))
            .await,
            Ok(false)
        );
    }
    assert_eq!(send(Call::new("org.article.create","article",json!({"id":ART,"name":"Personnel","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false}))).await,Ok(false));
}
// Keep generated keys tied to their sources and first sealed entry across restarts.
pub(super) const POSTINGS: &str = "SELECT p.result_jcs,p.id,r.id,r.posted_entry_id,t.content_sha256
    FROM pay_earnings_posting p JOIN pay_calc_register r ON r.org_id=p.org_id AND r.employment_id=p.employment_id
    AND r.person_id=p.person_id AND r.direction_id=p.direction_id
    JOIN tax_pack_install t ON t.org_id=p.org_id AND t.status='ACTIVE'
    WHERE (p.id LIKE 'eln_%' AND r.pit_income_code='2300') OR (p.id LIKE 'doc_%' AND r.pit_income_code='2012')
    ORDER BY r.pit_income_code";
// Sickness, then leave covered by the reserve, shortfall, insurance and injury.
pub(super) const ENTRIES: &str = "SELECT p.entry_id FROM fin_journal_corr_pair p
    JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
    JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
    WHERE d.code IN ('26','96.01') AND c.code IN ('70.01','69.09','69.11')
    ORDER BY p.base_amount_minor DESC,d.code DESC";
pub(super) type Posting = (String, String, String, String, String);
pub(super) fn assert_postings(rows: Vec<Posting>, entries: Vec<String>) -> Check {
    assert_eq!(rows.len(), 2);
    assert_eq!(entries.len(), 5);
    for ((raw, source, register, entry, pack), (daily, gross, base, ids)) in rows.into_iter().zip([
        (10000, 10000, 10000, &entries[1..]),
        (682740, 2048220, 0, &entries[..1]),
    ]) {
        assert_eq!(entry, ids[0]);
        let expected = canonicalize_jcs_string(&json!({
            "daily":rub_json(daily),"gross":rub_json(gross),
            "contributionBases":[rub_json(base),rub_json(base)],"registerIds":[register],
            "entryIds":ids,"sourceId":source,"packSha256":pack,"recovery":null
        }))?;
        assert_eq!(raw, expected);
    }
    Ok(())
}
pub(super) fn checks(ctx: &TenantCtx) -> Check<Vec<(String, i64)>> {
    let org = &ctx.org_id;
    let digest = jcs_sha256_hex(&certified().body)?;
    let mut cases = vec![(history(ctx)?, 12)];
    for (select, want) in [
        (
            "COUNT(*) FROM sync_outbox WHERE item_type='payroll.statutory.reply'",
            2,
        ),
        (
            "COUNT(*) FROM sync_inbox WHERE item_type='payroll.statutory.receipt'",
            2,
        ),
        (
            "COUNT(*) FROM tax_deferred_balance_snap WHERE posting_period='2026-12' AND pbu18_category='PRIOR_PROVISION' AND target_ono_77_minor=2500 AND rate_change_remeasure_minor=500",
            2,
        ),
        (
            "CAST(SUM(delta_ono_77_minor) AS BIGINT) FROM tax_deferred_balance_snap WHERE posting_period='2026-12' AND pbu18_category='PRIOR_PROVISION'",
            1000,
        ),
        (
            "COUNT(*) FROM fin_journal_corr_pair WHERE base_amount_minor=-13010 AND nu_amount_minor=-510 AND credit_account_ver_id IN (SELECT id FROM fin_account_version WHERE code='96.01')",
            1,
        ),
        (
            "COUNT(*) FROM fin_month_close_run WHERE posting_period='2026-12' AND status='SUCCEEDED'",
            1,
        ),
        (
            "COUNT(*) FROM fin_month_close_run WHERE posting_period='2026-12' AND status='SUPERSEDED'",
            1,
        ),
        (
            "COUNT(*) FROM tax_deferred_balance_snap WHERE posting_period='2026-12' AND pbu18_category='LIABILITY_PROVISION_96' AND delta_ona_09_minor=3125 AND delta_ono_77_minor=0",
            2,
        ),
        (
            "COUNT(*) FROM pay_sedo_eln_case WHERE status='Accepted' AND revision=10 AND certified AND NOT awaiting_earnings AND deadline='2026-06-17'",
            1,
        ),
        (
            "COUNT(*) FROM pay_sedo_eln_case WHERE status='Cancelled' AND revision=2",
            1,
        ),
        (
            "COUNT(*) FROM pay_sedo_message_log WHERE employment_id IS NOT NULL",
            12,
        ),
        (
            "COUNT(*) FROM sys_outbox WHERE topic='payroll.benefit.deadline'",
            1,
        ),
        (
            "COUNT(*) FROM pay_earnings_posting WHERE employment_id IS NOT NULL",
            2,
        ),
        (
            "COUNT(*) FROM pay_vacation_reserve_9601_snap WHERE revision=2 AND current_bu_minor=0 AND current_nu_minor=0 AND target_bu_minor=13010 AND target_nu_minor=510 AND currency='RUB'",
            1,
        ),
        (
            "COUNT(*) FROM pay_calc_register WHERE pit_income_code='2300' AND amount_minor=2048220 AND worked_days_milli=3000 AND posted_entry_id IS NOT NULL",
            1,
        ),
        (
            "COUNT(*) FROM pay_calc_register WHERE pit_income_code='2012' AND amount_minor=10000 AND worked_days_milli=1000 AND posted_entry_id IS NOT NULL",
            1,
        ),
    ] {
        cases.push((format!("SELECT {select} AND org_id='{org}'"), want));
    }
    cases.push((format!("SELECT COUNT(*) FROM pay_earnings_posting p JOIN pay_sedo_message_log l ON l.org_id=p.org_id AND l.case_id=p.id AND p.source_sha256=l.digest WHERE p.org_id='{org}' AND l.digest='{digest}'"),1));
    cases.push((format!("SELECT COUNT(*) FROM pay_sedo_message_log l
        JOIN sync_outbox o ON o.org_id=l.org_id AND o.id=l.effect_key AND o.aggregate_id=l.case_id
        JOIN sync_inbox i ON i.org_id=l.org_id AND i.id=o.id WHERE o.status='DELIVERED' AND i.status='APPLIED' AND l.message_type='10110'
        AND i.payload='{{\"caseId\":\"'||l.case_id||'\",\"effectKey\":\"'||l.effect_key||'\",\"status\":\"RECEIVED\"}}' AND l.org_id='{org}'"),2));
    for (dr, cr, n) in [
        ("26", "70.01", 2053220),
        ("96.01", "70.01", 5000),
        ("26", "69.09", 3000),
        ("26", "69.11", 10),
        ("26", "96.01", 13010),
    ] {
        cases.push((format!("SELECT CAST(COALESCE(SUM(p.base_amount_minor),0) AS BIGINT) FROM fin_journal_corr_pair p
            JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
            JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
            WHERE p.org_id='{org}' AND d.code='{dr}' AND c.code='{cr}'"),n));
    }
    Ok(cases)
}

pub(super) async fn close(
    send: &impl AsyncFn(Call) -> Outcome,
    query: impl AsyncFn(&str, serde_json::Value) -> Result<serde_json::Value, String>,
) -> Check {
    let party = "pty_01J00000000000000000000080";
    let contract = "cnt_01J00000000000000000000080";
    let mut versions = std::collections::BTreeMap::new();
    for code in ["62.01", "90.01.1", "M.AR", "M.REV"] {
        let book = if code.starts_with('M') {
            "MGMT"
        } else {
            "RSBU"
        };
        let row=query("coa.account.as_of",json!({"code":code,"bookScope":book,"slice":{"validOn":"2026-12-15","knownAtMs":4000000000000_i64}})).await?;
        versions.insert(
            code,
            row["id"].as_str().ok_or("missing account")?.to_owned(),
        );
    }
    let revenue = primary_memo_payload(
        &versions,
        "2026-12-15",
        "2026-Q4",
        DIR,
        ART,
        party,
        contract,
        "62.01",
        "90.01.1",
        "M.AR",
        "M.REV",
        4000000,
        4000000,
        None,
    );
    for (key, tag, body) in [
        (
            "party.create",
            "customer",
            json!({"id":party,"kind":"org","name":"Customer"}),
        ),
        (
            "party.contract.create",
            "invoice",
            json!({"id":contract,"partyId":party,"number":"C-1","signedOn":"2026-01-01","currency":"RUB","contractKind":"SUPPLIER","fxClauseMode":"NONE","fxSpreadBps":0}),
        ),
        ("ledger.post_manual_memo", "income", revenue),
        (
            "ledger.month_close.policy.configure",
            "policy",
            json!({"effectiveOn":"2026-12-31","elections":close_elections_json()}),
        ),
    ] {
        assert_eq!(send(Call::new(key, tag, body)).await, Ok(false), "{key}");
    }
    let mut data = december_stage_data(DIR, ART, &Default::default());
    // An unchanged taxable difference of 10,000 was carried at 20%. At 25% the only change is 500 on 77.
    data["deferredTaxObjects"] = json!([{"pbu18Category":"PRIOR_PROVISION","pbu18Origin":"pnl_99","objectKind":"PROVISION_96","balanceNature":"LIABILITY","objectUlid":"rsv_01J00000000000000000000099",
        "carryingBuMinor":rub_json(0),"carryingNuMinor":rub_json(10000),"openingTdMinor":rub_json(10000),"priorRate":{"num":20,"den":100},"rate":{"num":25,"den":100}}]);
    data["vat170"]["taxableRevenueMinor"] = rub_json(4000000);
    for (tag, cost) in [("inventory", 1000000), ("revision", 1000001)] {
        data["vat170"]["totalAggregateCostMinor"] = rub_json(cost);
        let mut body = json!({"bookCode":"RSBU","postingPeriod":"2026-12"});
        body["stageData"] = data.clone();
        assert_eq!(
            send(Call::new(
                "ledger.month_close.inputs.set",
                &format!("{tag}-inputs"),
                body
            ))
            .await,
            Ok(false)
        );
        let c = Call::new(
            "ledger.month_close.run",
            tag,
            json!({"bookCode":"RSBU","postingPeriod":"2026-12","isYearReformation":true}),
        );
        assert_eq!(send(c.clone()).await, Ok(false));
        assert_eq!(send(c).await, Ok(true));
    }
    Ok(())
}
