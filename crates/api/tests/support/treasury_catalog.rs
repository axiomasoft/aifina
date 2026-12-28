//! Previous treasury deployments have the same columns and keys but no article policies.
use super::{Check, scenario::*};
use aifina_core::{OrgId, TenantId};
pub(super) const TABLES: [(&str, i64); 6] = [
    ("trs_bdds_limit", 3),
    ("trs_budget_scope", 3),
    ("trs_payment_request", 42),
    ("trs_payment_instruction", 42),
    ("trs_financial_contract", 1),
    ("trs_contract_schedule", 1),
];
pub(super) fn keys(table: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut fk = vec!["core_organization:org_id=id"];
    let mut unique = vec!["org_id,id"];
    match table {
        "trs_budget_scope" => {
            fk.extend([
                "trs_bdds_limit:org_id=org_id,id=id",
                "ref_direction:org_id=org_id,direction_id=id",
                "ref_article:org_id=org_id,article_id=id",
            ]);
            unique.push("org_id,direction_id,article_id,period_month");
        }
        "trs_payment_request" => fk.extend([
            "trs_bdds_limit:org_id=org_id,limit_id=id",
            "bnk_account:org_id=org_id,payer_account_id=id",
            "party_party:org_id=org_id,payee_id=id",
        ]),
        "trs_payment_instruction" => fk.push("trs_payment_request:org_id=org_id,id=id"),
        "trs_financial_contract" => fk.push("bnk_account:org_id=org_id,account_id=id"),
        "trs_contract_schedule" => {
            fk.extend([
                "trs_financial_contract:org_id=org_id,contract_id=id",
                "trs_payment_request:org_id=org_id,request_id=id",
            ]);
            unique.push("org_id,contract_id,due_day");
        }
        _ => assert_eq!(table, "trs_bdds_limit"),
    }
    fk.sort_unstable();
    unique.sort_unstable();
    (fk, unique)
}
pub(super) const ORPHAN:&str="INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
    SELECT org_id,'lim_01J00000000000000000000099','RUB',1,0,0,'SIGNAL' FROM trs_bdds_limit WHERE id='lim_01J00000000000000000000003'";
pub(super) fn checks(pg: bool) -> Vec<(&'static str, &'static str)> {
    let scoped = if pg { "42501" } else { "23503" };
    vec![
    ("INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
      SELECT org_id,'lim_01J00000000000000000000098',direction_id,article_id,'2026-07' FROM trs_budget_scope WHERE id='lim_01J00000000000000000000003'","23503"),
    ("INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
      SELECT org_id,'lim_01J00000000000000000000099','dir_01J00000000000000000000099',article_id,'2026-07' FROM trs_budget_scope WHERE id='lim_01J00000000000000000000003'","23503"),
    ("INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
      SELECT org_id,'lim_01J00000000000000000000099',direction_id,'art_01J00000000000000000000099','2026-07' FROM trs_budget_scope WHERE id='lim_01J00000000000000000000003'",scoped),
    ("INSERT INTO trs_payment_instruction(org_id,id,form_jcs)
      SELECT org_id,'pay_01J00000000000000000000099','{}' FROM trs_budget_scope WHERE id='lim_01J00000000000000000000003'",scoped),
    ("UPDATE trs_payment_request SET limit_id='lim_01J00000000000000000000098'",scoped),
    (
        "UPDATE trs_payment_request SET bec_quarantine_hold=1 WHERE state='APPROVED_IN_CALENDAR'",
        "23514",
    ),
    (
        "UPDATE trs_payment_request SET state='BEC_HOLD' WHERE state='APPROVED_IN_CALENDAR'",
        "23514",
    ),
    (
        "UPDATE trs_payment_request SET state='PAID',paid_minor=99 WHERE state='APPROVED_IN_CALENDAR'",
        "23514",
    ),
    (
        "UPDATE trs_payment_request SET paid_minor=100 WHERE state='APPROVED_IN_CALENDAR'",
        "23514",
    ),
    (
        "UPDATE trs_payment_request SET state='PARTIALLY_PAID' WHERE state='APPROVED_IN_CALENDAR'",
        "23514",
    ),
    (
        "UPDATE trs_payment_request SET paid_minor=1 WHERE state='APPROVED_IN_CALENDAR'",
        "23514",
    ),
    (
        "UPDATE trs_payment_request SET payer_account_id='pay_01J00000000000000000000099'",
        "23503",
    ),
    (
        "UPDATE trs_payment_request SET payee_id='pty_01J00000000000000000000099'",
        "23503",
    ),
    (
        "UPDATE trs_financial_contract SET account_id='pay_01J00000000000000000000099'",
        "23503",
    ),
    (
        "UPDATE trs_contract_schedule SET contract_id='ctr_01J00000000000000000000099'",
        "23503",
    ),
    (
        "UPDATE trs_contract_schedule SET request_id='pay_01J00000000000000000000099'",
        "23503",
    ),
]
}
pub(super) fn org_sql(org: &OrgId, tenant: &TenantId) -> String {
    format!("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
    VALUES('{org}','{tenant}',1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}') ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id;")
}
pub(super) fn legacy_rows(org: &OrgId) -> String {
    format!("INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
    VALUES('{org}','{EXTRA}','RUB',1000,100,0,'SIGNAL');
    INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month)
    VALUES('{org}','{EXTRA}','{OTHER}','art_01J00000000000000000000001','2026-04');
    INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state)
    VALUES('{org}','{}','{EXTRA}','pay_01J00000000000000000000051','pty_01J00000000000000000000001','usr_01J00000000000000000000001','03100643000000018500','RUB','2026-04-14',5,0,100,0,'APPROVED_IN_CALENDAR');
    INSERT INTO trs_payment_instruction(org_id,id,form_jcs) VALUES('{org}','{}','{{}}');{}",pay(AUDIT),pay(AUDIT),contract(org))
}
pub(super) fn predecessor(
    baseline: &str,
    pg: bool,
    populated: bool,
    org: &OrgId,
    tenant: &TenantId,
) -> Check<String> {
    let schema = if pg { "public." } else { "" };
    let mut sql = baseline.to_owned();
    if !populated || pg {
        let start = if populated {
            "-- Install after the instruction table.".to_owned()
        } else {
            format!("CREATE TABLE IF NOT EXISTS {schema}trs_bdds_limit (")
        };
        let end = format!("CREATE TABLE IF NOT EXISTS {schema}procurement_contract (");
        sql.replace_range(
            sql.find(&start).ok_or("treasury start")?..sql.find(&end).ok_or("treasury end")?,
            "",
        );
    }
    sql.push_str(&format!("{CURRENCY};{}
    INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{org}','pay_01J00000000000000000000052','bank','local');
    INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{org}','pay_01J00000000000000000000051','pay_01J00000000000000000000052','40702810200000000001','044525225','RUB');
    INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES('{org}','{OTHER}',1,'Main','main',TRUE,'/');
    INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES('{org}','art_01J00000000000000000000001',1,'Rent','rent',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100');
    INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{org}','pty_01J00000000000000000000001',1,'COMPANY','Payee','payee','{{}}',TRUE,FALSE,'/');",org_sql(org,tenant)));
    if populated {
        sql.push_str(&legacy_rows(org));
    }
    Ok(sql)
}
