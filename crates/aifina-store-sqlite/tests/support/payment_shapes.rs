//! Shared literal database probes for the installed payment table.
use std::io::{Cursor, Read};
pub(super) type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const ORG: &str = "org_01J00000000000000000000001";
pub(super) const TENANT: &str = "ten_01J00000000000000000000001";
pub(super) const INSERT:&str="INSERT INTO bnk_payment_order_58n
 (id,org_id,account_id,payee_party_id,order_kind,document_number,document_date,amount_minor,
 currency_code,state,purpose_24,payee_account,payee_bic,payer_status_101,payer_kpp_102,
 payee_kpp_103,kbk_104,municipality_105,uin_22,order_jcs) VALUES
 ('pay_01J00000000000000000000042','org_01J00000000000000000000001','pay_01J00000000000000000000051',
 'pty_01J00000000000000000000001','BUDGET_ENP_58N','42','2026-04-14',1250050,
 'RUB','DRAFT','ЕНП','03100643000000018500','017003983','01','0','770701001','18201061201010000510','0','0','{\"24\":\"ЕНП\"}')";
pub(super) const PRESERVED: &str =
    "SELECT count(*) FROM bnk_payment_order_58n WHERE id='pay_01J00000000000000000000042'
 AND amount_minor=1250050 AND currency_code='RUB' AND order_jcs='{\"24\":\"ЕНП\"}' AND state='DRAFT'
 AND account_id='pay_01J00000000000000000000051'";
pub(super) const LEGACY_BAD: &str = "UPDATE bnk_payment_order_58n SET payee_bic='A17003983'";
pub(super) const REPAIR: &str = "UPDATE bnk_payment_order_58n SET payee_bic='017003983'";
pub(super) const WRONG_ACCOUNT: &str =
    "UPDATE bnk_payment_order_58n SET account_id='pay_01J00000000000000000000099'";
pub(super) const VALID: &[&str] = &[
    r#"order_kind='BUDGET_OTHER_UIN',municipality_105='45382000',order_jcs='{"primaryCourtOrderId":"pay_01J00000000000000000000042"}'"#,
    "order_kind='BUDGET_THIRD_PARTY_ENP'",
    "order_kind='BUDGET_SFR_TRAUMA_6911',payer_status_101='08',payer_kpp_102='770501001',municipality_105='45382000',kbk_104='79710212000061000160'",
    "order_kind='BUDGET_OTHER_UIN',municipality_105='45382000',uin_22='10000000000000000001'",
    "order_kind='FSSP_GARNISHMENT',payer_status_101='19',municipality_105='45382000',uin_22='2810000000000000000000000'",
    "payee_account='40702T10200000000001',payer_status_101=NULL,payer_kpp_102=NULL,payee_kpp_103=NULL,kbk_104=NULL,municipality_105=NULL,uin_22=NULL,order_kind='COMMERCIAL'",
    "purpose_24='ИГК 00000000000000000001 ЕНП',uin_22='00000000000000000001'",
];
pub(super) const INVALID: &[&str] = &[
    "order_kind='BUDGET_OTHER_UIN',municipality_105='45382000'",
    "order_kind='OTHER'",
    "order_kind='COMMERCIAL'",
    "document_number='000'",
    "document_number='12.4'",
    "document_number='1234567'",
    "payee_account='A3100643000000018500'",
    "payee_account='03100D43000000018500'",
    "payee_account='0310064300000001850Т'",
    "payee_bic='０17003983'",
    "payee_bic='12345678'",
    "payer_status_101=NULL",
    "payer_kpp_102=NULL",
    "payee_kpp_103=NULL",
    "kbk_104=NULL",
    "municipality_105=NULL",
    "uin_22=NULL",
    "uin_22='10000000000000000001'",
    "payer_status_101='02'",
    "payee_kpp_103='12345678A'",
    "payee_kpp_103='12345678'",
    "kbk_104='1820106120101000051４'",
    "kbk_104='1820106120101000051'",
    "uin_22=''",
    "order_kind='BUDGET_SFR_TRAUMA_6911',municipality_105='45382000'",
    "order_kind='BUDGET_SFR_TRAUMA_6911',payer_status_101='08',municipality_105='4538200A'",
    "order_kind='BUDGET_SFR_TRAUMA_6911',payer_status_101='08',municipality_105='45382000',payer_kpp_102='770５０1001'",
    "order_kind='BUDGET_OTHER_UIN',municipality_105='45382000',uin_22='1000000000000000000'",
    "order_kind='BUDGET_OTHER_UIN',municipality_105='45382000',uin_22='1000000000000000000X'",
    "order_kind='FSSP_GARNISHMENT',municipality_105='45382000',payer_status_101='31'",
    "order_kind='FSSP_GARNISHMENT',municipality_105='45382000',uin_22='00000000000000000000'",
];

pub(super) fn predecessor(zip: &[u8]) -> Test<String> {
    let mut ddl = String::new();
    zip::ZipArchive::new(Cursor::new(zip))?
        .by_name("baseline.sql")?
        .read_to_string(&mut ddl)?;
    let start = ddl
        .find("bnk_payment_order_58n (")
        .ok_or("missing predecessor")?;
    let table = &ddl[ddl[..start].rfind("CREATE TABLE").ok_or("start")?..];
    Ok(table[..=table.find(';').ok_or("end")?].to_string())
}
