//! Settlement credits, matching fiscal evidence and both books.
use super::Test;
use aifina_core::{AccountId, DocumentId, OrgId, PaymentId, PrefixedUlid};
use serde_json::{Value, json};
pub(super) const RUBLE: &str = "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";
pub(super) const ACCOUNT: &str = "pay_01J00000000000000000000011";
pub(super) fn money(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"RUB"})
}
pub(super) fn statement(n: u64) -> PaymentId {
    PaymentId::from_parts(1, 0, n)
}
pub(super) fn seed(org: &OrgId) -> Test<String> {
    use std::fmt::Write;
    let mut sql=format!("INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{org}','pay_01J00000000000000000000012','bank','local');
    INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{org}','{ACCOUNT}','pay_01J00000000000000000000012','12345678901234567890','123456789','RUB');
    INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{org}','pay_01J00000000000000000000013','{ACCOUNT}','{}','2026-04-13','2026-04-13');","a".repeat(64));
    for (n, net) in [(1, 29_390_000), (2, 7_968_000), (3, 87_800), (4, 87_800)] {
        write!(sql,"INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
        VALUES('{org}','{}','{ACCOUNT}','pay_01J00000000000000000000013','2026-04-13',{net},'RUB',TRUE,FALSE,'{n:064}',0,'s{n}','POSTED_SETTLED','Bank','','Settlement');",statement(n))?;
    }
    for book in ["RSBU", "MGMT"] {
        for code in [
            "51",
            "57.03",
            "76.09",
            "60.01",
            "91.02",
            "19.03",
            "19.04",
            "68.02",
            "M.VAT_REC",
            "M.VAT_PAY",
        ] {
            let id = AccountId::generate();
            let version = PrefixedUlid::generate("acv")?;
            write!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES('{org}','{id}',1,'{code}','{book}','active','RUB','2026-01-01');
            INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES('{org}','{version}',1,'{id}','{code}','balance','active',TRUE,'{{}}','/','2026-01-01',1);")?;
        }
    }
    Ok(sql)
}
pub(super) fn receipt(n: u64, day: &str, gross: i64, net: i64, network: &str) -> Value {
    json!({"id":DocumentId::from_parts(2,0,n),"shiftId":DocumentId::from_parts(3,0,n),"closedOn":day,"gross":money(gross),"expectedNet":money(net),"networkId":network})
}
