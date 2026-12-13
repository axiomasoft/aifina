use super::*;
use aifina_core::{PrefixedUlid, jcs_sha256_hex};
use aifina_testkit::month_close_fixtures::seed_weekday_production_calendar_sql;
use ed25519_dalek::Signer;
use std::fmt::Write;

const EXPECT: [(&str, &str, &str); 24] = [
    ("01-22", "21/01", "01-28"),
    ("01-23", "21/11", "02-05"),
    ("02-22", "21/02", "03-02"),
    ("02-23", "21/12", "03-05"),
    ("03-22", "21/03", "03-30"),
    ("03-23", "21/13", "04-06"),
    ("04-22", "31/01", "04-28"),
    ("04-23", "31/11", "05-05"),
    ("05-22", "31/02", "05-28"),
    ("05-23", "31/12", "06-05"),
    ("06-22", "31/03", "06-29"),
    ("06-23", "31/13", "07-06"),
    ("07-22", "33/01", "07-28"),
    ("07-23", "33/11", "08-05"),
    ("08-22", "33/02", "08-28"),
    ("08-23", "33/12", "09-07"),
    ("09-22", "33/03", "09-28"),
    ("09-23", "33/13", "10-05"),
    ("10-22", "34/01", "10-28"),
    ("10-23", "34/11", "11-05"),
    ("11-22", "34/02", "11-30"),
    ("11-23", "34/12", "12-07"),
    ("12-22", "34/03", "12-28"),
    ("12-31", "34/13", "12-30"),
];
pub(super) fn summary(rev: i64, tax: i64) -> Value {
    let mut body = batch(10000 + rev);
    let money = |n: i64| json!({"currency":"RUB","minor":n.to_string()});
    body["revisionNo"] = json!(rev);
    body["mode"] = json!("SUMMARY_GL_POSTINGS");
    body["periodMonth"] = json!("2026-01");
    body["employeeShifts"] = json!([]);
    body["summaryLines"] = json!([{"headcount":5,"directionExtRef":"private-cohort","containsExecutiveSecret":true,
        "grossMinor":money(10000),"ndflMinor":money(tax),"insUnifiedMinor":money(0),"insTraumaMinor":money(0)}]);
    body
}
fn accounts() -> Check<String> {
    let article = PrefixedUlid::generate("art")?;
    let roles = json!({"26":{"code":"26","articleId":article},"70.01":{"code":"70.01"},"68.01":{"code":"68.01"}});
    let policy = canonicalize_jcs_string(&json!({"payrollAccounts":{"RSBU":roles,"MGMT":roles}}))?;
    let mut sql=format!("INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
        VALUES('{ORG}','{article}',1,'Payroll','payroll',TRUE,'/',FALSE,'PNL_EXP','DEDUCTIBLE_100');
        INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES('{ORG}','{}','2026-01-01',1,'{policy}');
        INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('jur_00000000000000000000000001','ZZ','COUNTRY','Payroll','RUB','2020-01-01');",PrefixedUlid::generate("pol")?);
    for book in ["RSBU", "MGMT"] {
        for code in ["26", "70.01", "68.01"] {
            let acc = PrefixedUlid::generate("acc")?;
            writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES('{ORG}','{acc}',1,'{code}','{book}','active_passive','RUB','2026-01-01');
             INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES('{ORG}','{}',1,'{acc}','{code}','balance','active_passive',TRUE,'{{}}','/','2026-01-01',1);",PrefixedUlid::generate("acv")?)?;
        }
    }
    Ok(sql)
}
fn catalog() -> Check<Value> {
    let mut release: Value = serde_json::from_str(include_str!(
        "../../../../packs/ru/release/payroll_components.json"
    ))?;
    let mut rules = json!({});
    let windows = release["payroll_ens_windows"]
        .as_object()
        .ok_or("missing release schedule")?;
    assert_eq!(windows.len(), 24);
    for (n, schedule) in windows.values().enumerate() {
        let key = schedule["code"].as_str().ok_or("missing code")?;
        rules[format!("2026-{key}")] =
            json!({"due_on":schedule["payment_due"],"rule_version_id":format!("tax_{n:026}")});
    }
    Ok(
        json!({"catalog_attrs":{"payroll_ens_windows":release["payroll_ens_windows"].take(),"payroll_deadlines":rules}}),
    )
}
// Sign test catalog bytes separately from the service's HTTP signature.
async fn install(host: &Host, pack: &Value, n: usize, status: &str) -> Check {
    let key = ed25519_dalek::SigningKey::from_bytes(&[39; 32]);
    let raw = canonicalize_jcs_string(pack)?;
    let signature = key.sign(raw.as_bytes());
    key.verifying_key()
        .verify_strict(raw.as_bytes(), &signature)?;
    let sig = hex::encode(signature.to_bytes());
    let digest = jcs_sha256_hex(pack)?;
    let data = hex::encode(raw.as_bytes());
    let blob = if host.server.is_some() {
        format!("decode('{data}','hex')")
    } else {
        format!("X'{data}'")
    };
    let pkg = PrefixedUlid::generate("pkg")?;
    host.fixture(&format!("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('{pkg}',1,'1.0.{n}','stable','statutory',2,'{{}}','{digest}','tax_pack');
    INSERT INTO tax_pack_install(org_id,id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
    VALUES('{ORG}','{}','{}','pack.ru.payroll{n}','jur_00000000000000000000000001','1.0.{n}','{digest}','{sig}','{status}',1,'{pkg}','{{}}','{raw}',{blob},'{{}}');",PrefixedUlid::generate("tax")?,context()?.tenant_id)).await
}
async fn negatives(host: &Host, app: &Router) -> Check {
    let mut body = summary(1, 111);
    body["payoutDate"] = json!("2026-01-01");
    post(app, &body, 422, INVALID).await?;
    install(host, &catalog()?, 0, "STAGED").await?;
    post(app, &body, 422, INVALID).await?;
    let supersede = "UPDATE tax_pack_install SET status='SUPERSEDED' WHERE status='ACTIVE'";
    install(host, &catalog()?, 4, "ACTIVE").await?;
    post(app, &body, 422, INVALID).await?;
    let calendar = seed_weekday_production_calendar_sql("RU", 2026)?
        .replace("2026-12-31','WORKING", "2026-12-31','HOLIDAY")
        .replace("2026-12-30','WORKING", "2026-12-30','SHORTENED")
        .replace("2026-01-24','WEEKEND", "2026-01-24','WORKDAY")
        .replace("2026-01-26','WORKING", "2026-01-26','NON_WORKING")
        .replace("2026-01-27','WORKING", "2026-01-27','UNKNOWN");
    host.fixture(&calendar).await?;
    install(host, &catalog()?, 5, "ACTIVE").await?;
    post(app, &body, 422, INVALID).await?;
    host.fixture(supersede).await?;
    for (n, (field, bad)) in [
        ("due_on", "2027-01-28"),
        ("rule_version_id", "bad"),
        ("due_on", "2026-01-29"),
    ]
    .iter()
    .enumerate()
    {
        let mut pack = catalog()?;
        pack["catalog_attrs"]["payroll_deadlines"]["2026-21/01"][*field] = json!(bad);
        install(host, &pack, n + 1, "ACTIVE").await?;
        post(app, &body, 422, INVALID).await?;
        host.fixture(supersede).await?;
    }
    host.fixture("INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
        VALUES('jur_00000000000000000000000009',1,'2026-01-01',1,'COUNTRY','RU','/duplicate','{}');
        INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
        VALUES('cal_00000000000000000000000009','jur_00000000000000000000000009',1,'2026-01-01',1,'2026-01-29','WORKING',2026,'src_00000000000000000000000009');").await?;
    for (n, day) in [
        "2026-01-29",
        "2026-01-27",
        "2026-01-26",
        "2026-01-25",
        "2026-01-24",
    ]
    .iter()
    .enumerate()
    {
        let mut pack = catalog()?;
        pack["catalog_attrs"]["payroll_deadlines"]["2026-21/01"]["due_on"] = json!(day);
        pack["catalog_attrs"]["payroll_ens_windows"]["2026-01-early"]["payment_due"] = json!(day);
        install(host, &pack, n + 6, "ACTIVE").await?;
        post(app, &body, if n == 4 { 200 } else { 422 }, INVALID).await?;
        host.fixture(supersede).await?;
    }
    host.expect("SELECT count(*) FROM tax_obligation", 1)
        .await?;
    install(host, &catalog()?, 11, "ACTIVE").await
}
pub(super) async fn exercise(host: &Host, app: &Router) -> Check {
    host.fixture(&accounts()?).await?;
    negatives(host, app).await?;
    post(app, &summary(2, 500), 200, "").await?;
    let mut zero = summary(3, 0);
    zero["payoutDate"] = json!("2026-01-01");
    post(app, &zero, 200, "").await?;
    host.expect("SELECT count(*) FROM tax_obligation", 1)
        .await?;
    host.expect("SELECT count(*) FROM tax_obligation WHERE status='CANCELLED' AND amount_minor=111 AND due_on='2026-01-24'",1).await?;
    host.expect("SELECT count(*) FROM fin_journal_line l JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id WHERE a.code='68.01' AND NOT l.is_red_storno",2).await?;
    for (n, (day, key, due)) in EXPECT.iter().enumerate() {
        let amount = 1300 + i64::try_from(n)?;
        let mut body = summary(amount, amount);
        body["payoutDate"] = json!(format!("2026-{day}"));
        body["halfMonthScope"] = json!("FIRST_HALF_1_15");
        post(app, &body, 200, "").await?;
        host.expect(&format!("SELECT count(DISTINCT e.book_code) FROM seam_attendance_inbox i JOIN tax_obligation d ON d.org_id=i.org_id AND d.id=i.obligation_id
            JOIN fin_journal_entry first_entry ON first_entry.org_id=i.org_id AND first_entry.id=i.posting_entry_id
            JOIN fin_journal_entry e ON e.org_id=i.org_id AND e.posting_group_id=first_entry.posting_group_id
            JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
            WHERE i.revision_no={amount} AND d.tax_code='68.90' AND d.status='DRAFT' AND d.period_key='2026-{key}' AND d.due_on='2026-{due}' AND d.deadline_rule_version_id='tax_{n:026}'
            AND d.amount_minor={amount} AND l.amount_minor={amount} AND l.currency='RUB' AND e.book_code IN ('RSBU','MGMT') AND a.code='68.01' AND l.side='credit'
            AND EXISTS (SELECT 1 FROM fin_journal_line dr JOIN fin_account_version debit ON debit.org_id=dr.org_id AND debit.id=dr.account_version_id WHERE dr.org_id=e.org_id AND dr.entry_id=e.id AND debit.code='70.01' AND dr.side='debit' AND dr.amount_minor={amount} AND dr.currency='RUB')"),2).await?;
    }
    for (date, book) in [
        ("2026-01-31", "RSBU"),
        ("2026-01-31", "MGMT"),
        ("2026-02-28", "MGMT"),
    ] {
        host.close(date, book).await?;
    }
    let mut replacement = summary(1400, 2100);
    replacement["payoutDate"] = json!("2026-12-23");
    replacement["halfMonthScope"] = json!("FIRST_HALF_1_15");
    post(app, &replacement, 200, "").await?;
    post(app, &replacement, 200, "").await?;
    host.expect(
        "SELECT count(*) FROM tax_obligation WHERE status='CANCELLED'",
        25,
    )
    .await?;
    host.expect("SELECT count(*) FROM fin_journal_entry WHERE economic_date='2026-01-15' AND occurred_on='2026-03-01'",4).await?;
    host.fixture("UPDATE tax_obligation SET status='SETTLED' WHERE status='DRAFT'")
        .await?;
    replacement["batchId"] = batch(9999)["batchId"].take();
    replacement["revisionNo"] = json!(1401);
    post(app, &replacement, 422, INVALID).await?;
    host.expect(
        "SELECT count(*) FROM tax_obligation WHERE status='SETTLED' AND amount_minor=2100",
        1,
    )
    .await?;
    host.expect(
        "SELECT count(*) FROM fin_journal_entry WHERE is_red_storno",
        52,
    )
    .await?;
    host.expect(
        "SELECT count(*) FROM seam_attendance_inbox WHERE mode='SUMMARY_GL_POSTINGS'",
        28,
    )
    .await?;
    host.expect("SELECT count(*) FROM tax_obligation", 26)
        .await?;
    host.expect("SELECT count(*) FROM fin_journal_line l JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id WHERE l.is_red_storno AND l.amount_minor=-1323 AND a.code='68.01' AND l.side='credit'",2).await
}
