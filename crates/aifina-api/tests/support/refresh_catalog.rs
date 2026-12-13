//! Shared catalog, row and constraint expectations for the five bank relations.
use super::bank_lease::{parents, predecessor};

pub(super) const TABLES: [&str; 5] = [
    "bnk_connection",
    "bnk_account",
    "bnk_sbp_qr",
    "bnk_sync_job",
    "bnk_provider_quota",
];

pub(super) fn unique(table: &str) -> Vec<&'static str> {
    let mut keys = vec!["org_id,id"];
    match table {
        "bnk_account" => keys.push("org_id,account_20,bik_9"),
        "bnk_sbp_qr" => keys.push("org_id,qrc_id"),
        "bnk_sync_job" => keys.push("org_id,request_key"),
        "bnk_provider_quota" => keys.push("org_id,provider_code"),
        _ => (),
    }
    keys.sort();
    keys
}
pub(super) fn foreign(table: &str) -> Vec<&'static str> {
    let mut keys = vec!["core_organization:org_id=id"];
    match table {
        "bnk_account" | "bnk_sync_job" => {
            keys.push("bnk_connection:org_id=org_id,connection_id=id")
        }
        "bnk_sbp_qr" => keys.push("bnk_account:org_id=org_id,account_id=id"),
        _ => (),
    }
    keys.sort();
    keys
}

// Bound org is either foreign under RLS, or the current org with a parent only in the first.
pub(super) const INSERTS: [&str; 5] = [
    "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref)
     VALUES($1,'pay_01J00000000000000000000061','tochka','sec_01J00000000000000000000001')",
    "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
     VALUES($1,'pay_01J00000000000000000000062','pay_01J00000000000000000000052','40702810200000000009','044525225','USD')",
    "INSERT INTO bnk_sbp_qr(org_id,id,account_id,qrc_id,payload_url,amount_minor,currency_code,expires_at_ms)
     VALUES($1,'pay_01J00000000000000000000063','pay_01J00000000000000000000053','Q19','https://qr.example/Q19',230,'USD',880000)",
    "INSERT INTO bnk_sync_job(org_id,id,connection_id,job_kind,request_key,request_jcs,state)
     VALUES($1,'pay_01J00000000000000000000064','pay_01J00000000000000000000052','QR','foreign','{}','QUEUED')",
    "INSERT INTO bnk_provider_quota(org_id,id,provider_code,next_ms)
     VALUES($1,'pay_01J00000000000000000000065','other',1200)",
];
pub(super) const CHECKS: [&str; 5] = [
    "UPDATE bnk_connection SET token_generation=-1",
    "UPDATE bnk_account SET bik_9='invalid'",
    "UPDATE bnk_sbp_qr SET amount_minor=0",
    "UPDATE bnk_sync_job SET state='INVALID'",
    "UPDATE bnk_provider_quota SET id='bad'",
];

pub(super) const ORGANIZATION: &str = "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
    VALUES($1,$2,1,'History','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')
    ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id";
pub(super) const USD: &str = "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000001','USD','840',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";

// Oldest shape has the parent rows only. Last deployed shape includes queued work and quota.
pub(super) fn legacy(pg: bool, pending: bool) -> String {
    let mut ddl = predecessor(pg, pending);
    if pending {
        let bank = if pg {
            include_str!("../../../aifina-store-pg/sql/treasury/bank.sql")
        } else {
            include_str!("../../../aifina-store-sqlite/sql/treasury/bank.sql")
        };
        ddl.push('\n');
        ddl.push_str(
            &bank
                .lines()
                .skip_while(|l| !l.contains("bnk_sync_job"))
                .take_while(|l| !l.contains("bnk_statement_import"))
                .filter(|l| !l.trim_start().starts_with("dispatch_"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    ddl
}
pub(super) fn rows(org: &str, pending: bool) -> String {
    let mut sql = parents(org);
    if pending {
        sql.push_str(&format!("UPDATE bnk_connection SET refresh_pending=1,expires_at_ms=700 WHERE org_id='{org}';
          INSERT INTO bnk_sync_job(org_id,id,connection_id,job_kind,request_key,request_jcs,state)
          VALUES('{org}','pay_01J00000000000000000000055','pay_01J00000000000000000000052','QR','prior','{{}}','QUEUED');
          INSERT INTO bnk_provider_quota(org_id,id,provider_code,next_ms)
          VALUES('{org}','pay_01J00000000000000000000056','tochka',1777);"));
    }
    sql
}
pub(super) const PRIOR: &str = "SELECT count(*) FROM bnk_sync_job j JOIN bnk_provider_quota p ON p.org_id=j.org_id
    WHERE j.org_id=$1 AND j.id='pay_01J00000000000000000000055' AND j.connection_id='pay_01J00000000000000000000052'
    AND j.dispatch_fence=0 AND j.dispatch_until_ms=0 AND j.job_kind='QR' AND j.state='QUEUED' AND j.request_key='prior' AND j.request_jcs='{}'
    AND p.id='pay_01J00000000000000000000056' AND p.provider_code='tochka' AND p.next_ms=1777";
