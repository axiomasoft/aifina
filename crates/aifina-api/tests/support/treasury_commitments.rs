//! Identical inputs and literal persisted oracles for the two transaction hosts.
#[expect(dead_code, reason = "The delivery fixture uses the bank catalog")]
#[path = "bank_catalog.rs"]
mod bank_catalog;
#[expect(
    dead_code,
    reason = "Reuse the installed bank and the validated unsigned form"
)]
#[path = "bank_day.rs"]
mod bank_day;
#[expect(dead_code, reason = "Reuse the scoped beneficiary registry")]
#[path = "payment_delivery.rs"]
mod delivery;

use aifina_authz::SodGovernanceMode;
use aifina_core::{ActorId, OrgId, PaymentId, canonicalize_jcs_bytes};
use aifina_store_sqlite::engines::bank::treasury_requests::*;
use aifina_testkit::{document_scenario::Call, vat_scenario::fixtures::BUYER_PARTY};
use bank_day::{BANK, Check};
use serde_json::{Value, json};
use std::path::Path;

pub(super) const MAIN: &str = "dir_01J00000000000000000000001";
pub(super) const OTHER: &str = "dir_01J00000000000000000000002";
pub(super) const NORMAL: &str = "lim_01J00000000000000000000001";
pub(super) const PRIVATE: &str = "lim_01J00000000000000000000002";
pub(super) const EXTRA: &str = "lim_01J00000000000000000000003";
pub(super) const CURRENCY:&str="INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
    VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING";
pub(super) const INVALID: &str = "aifina.validation.invalid_payload";
pub(super) const DENIED: &str = "aifina.auth.permission_denied";
pub(super) const BEC: &str = "aifina.bank.bec_account_quarantined";
pub(super) const AUDIT: u64 = 41;
pub(super) const HELD: u64 = 42;

pub(super) fn seed(org: &OrgId, pg: bool) -> Check<(String, Call)> {
    let (mut sql, install, _) = bank_day::seed(org, pg)?;
    sql.push_str(&format!("
    UPDATE core_organization SET self_party_id='{BUYER_PARTY}' WHERE id='{org}';
    INSERT INTO party_identifier_scheme(id,created_at,scheme_key,validation)
      VALUES('sch_01J00000000000000000000042',1,'ru.inn','') ON CONFLICT(scheme_key) DO NOTHING;
    INSERT INTO party_identifier(id,org_id,created_at,party_id,scheme_id,value,source,valid_from,recorded_at)
      SELECT 'pid_01J00000000000000000000042','{org}',1,'{BUYER_PARTY}',id,'7727406020','registry',1,1 FROM party_identifier_scheme WHERE scheme_key='ru.inn';
    INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
    VALUES('{org}','{MAIN}',1,'Main','main',TRUE,'/'),('{org}','{OTHER}',1,'Other','other',TRUE,'/');
    INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
    VALUES('{org}','art_01J00000000000000000000001',1,'Rent','rent',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100'),
    ('{org}','art_01J00000000000000000000002',1,'Salary','salary',TRUE,'/',TRUE,'CF_OP','DEDUCTIBLE_100');"));
    Ok((sql, install))
}
pub(super) fn evidence(root: &Path, org: &OrgId, verified: bool) -> Check {
    let (path, mut facts) = delivery::registry(root, org)?;
    if !verified {
        facts["registered"] = Value::Null;
    }
    std::fs::write(path, canonicalize_jcs_bytes(&facts)?)?;
    Ok(())
}
pub(super) fn money(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"RUB"})
}
pub(super) fn limits() -> [Call; 3] {
    [(NORMAL,MAIN,1,"BLOCKING_ESCALATE"),(PRIVATE,MAIN,2,"SIGNAL"),(EXTRA,OTHER,1,"SIGNAL")].map(|(id,dir,a,policy)|
        Call::new(MANAGE,id,json!({"id":id,"limit":money(1000),"directionId":dir,
        "articleId":format!("art_01J0000000000000000000000{a}"),"periodMonth":"2026-04","policy":policy})))
}
pub(super) fn pay(n: u64) -> String {
    PaymentId::from_parts(7, 0, n).to_string()
}
pub(super) fn auth(n: u64) -> ApprovalContext {
    ApprovalContext {
        principal: ActorId::from_parts(8, 0, n),
        mode: if n == AUDIT {
            SodGovernanceMode::SoloFasttrack
        } else {
            SodGovernanceMode::ControlledMatrix
        },
        engine: Default::default(),
        prior_step: None,
        payroll_preparers: Default::default(),
        mfa_verified: true,
        match_threshold: None,
    }
}
fn form(n: u64) -> Value {
    let mut f = bank_day::order(true).body["form"].take();
    f["amount"] = money(100);
    f["orderId"] = json!(pay(n));
    f["documentNumber"] = json!(n.to_string());
    f
}
pub(super) fn create(n: u64) -> Call {
    let line = match n {
        1..=20 => NORMAL,
        21..=40 => PRIVATE,
        _ => EXTRA,
    };
    let mut body = json!({"id":pay(n),"limitId":line,"payerAccountId":BANK,"payeeId":BUYER_PARTY,
        "payeeAccount":delivery::DEST,"plannedDay":"2026-04-14","statutoryPriority21":5,"priorityBucket":2,"amount":money(100)});
    // The audit failure must also roll back materializing the deferred instruction.
    if n != AUDIT {
        body["form"] = form(n);
    }
    Call::new(CREATE, &format!("create-{n}"), body)
}
pub(super) fn approve(n: u64) -> Call {
    let mut body =
        json!({"id":pay(n),"resourceId":pay(n),"bankAccount":delivery::DEST,"amount":money(100)});
    if n == AUDIT {
        body["form"] = form(n);
    }
    Call::new(APPROVE, &format!("approve-{n}"), body)
}
pub(super) fn batch(first: u64, second: u64) -> Call {
    Call::new(
        BATCH,
        &format!("batch-{first}"),
        json!({"operation":"batch_build_payment_orders","requestIds":[pay(first),pay(second)]}),
    )
}
pub(super) fn settle(n: u64, row: u64, tag: &str) -> Call {
    Call::new(
        SETTLE,
        tag,
        json!({"operation":"settle","id":pay(n),"statementId":pay(row)}),
    )
}
pub(super) fn debit(org: &OrgId, n: u64, row: u64) -> String {
    let id = pay(n);
    let (amount, provider, status) = match row {
        40 => (40, id.as_str(), "POSTED_SETTLED"),
        60 => (60, "external-41", "POSTED_SETTLED"),
        _ => (25, "pending", "PENDING_HOLD"),
    };
    let export = if row == 40 {
        format!(
            "UPDATE bnk_payment_order_58n SET state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK',external_draft_id='external-41',bank_signoff_url='https://bank.test/41' WHERE org_id='{org}' AND id='{id}';"
        )
    } else {
        String::new()
    };
    format!("{export} INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
        VALUES('{org}','{}','{BANK}','pay_01J00000000000000000000002','2026-04-14',{amount},'RUB',FALSE,'{provider}',FALSE,'{row:064}',0,'s{row}','{status}','Treasury','7727406020','ЕНП');",pay(100+row))
}
pub(super) fn contract(org: &OrgId) -> String {
    format!("INSERT INTO trs_financial_contract(org_id,id,account_id,contract_kind,side,currency_code,principal_minor,start_day,maturity_day,rate_nano,day_basis,rounding_mode)
    VALUES('{org}','ctr_01J00000000000000000000001','{BANK}','TERM_LOAN','BORROWER','RUB',95,'2025-04-14','2026-04-14',50000000,365,'HALF_EVEN');
    INSERT INTO trs_contract_schedule(org_id,id,contract_id,due_day,currency_code,principal_minor,interest_minor,request_id)
    VALUES('{org}','sch_01J00000000000000000000001','ctr_01J00000000000000000000001','2026-04-14','RUB',95,5,'{}');",pay(AUDIT))
}
pub(super) const LINK:&str="SELECT count(*) FROM trs_contract_schedule s JOIN trs_financial_contract c ON c.org_id=s.org_id AND c.id=s.contract_id
    JOIN trs_payment_request r ON r.org_id=s.org_id AND r.id=s.request_id AND r.payer_account_id=c.account_id
    JOIN trs_payment_instruction i ON i.org_id=r.org_id AND i.id=r.id
    JOIN trs_budget_scope b ON b.org_id=r.org_id AND b.id=r.limit_id
    JOIN trs_bdds_limit l ON l.org_id=b.org_id AND l.id=b.id
    WHERE c.principal_minor=95 AND s.principal_minor=95 AND s.interest_minor=5 AND r.amount_minor=100 AND l.limit_minor=1000
    AND c.currency_code='RUB' AND s.currency_code='RUB' AND r.currency_code='RUB' AND l.currency_code='RUB'
    AND s.id='sch_01J00000000000000000000001' AND c.id='ctr_01J00000000000000000000001' AND b.id='lim_01J00000000000000000000003'";
pub(super) fn rolled_back() -> Vec<(String, i64)> {
    vec![
        (
            format!(
                "SELECT count(*) FROM trs_payment_request WHERE id='{}' AND state='BEC_HOLD' AND bec_quarantine_hold=1 AND paid_minor=0",
                pay(AUDIT)
            ),
            1,
        ),
        (
            format!(
                "SELECT count(*) FROM trs_bdds_limit WHERE id='{EXTRA}' AND reserved_minor=0 AND consumed_minor=0"
            ),
            1,
        ),
        (
            format!(
                "SELECT count(*) FROM sys_audit_record WHERE object_id='{}'",
                pay(AUDIT)
            ),
            0,
        ),
        ("SELECT count(*) FROM trs_payment_instruction".into(), 0),
        ("SELECT count(*) FROM bnk_payment_order_58n".into(), 0),
    ]
}
pub(super) fn effects(winner: u64, paid: i64) -> Check<Vec<(String, i64)>> {
    let mut rows = json!({});
    if paid > 0 {
        rows[pay(140)] = money(40);
    }
    if paid == 100 {
        rows[pay(160)] = money(60);
    }
    let state = match paid {
        0 => "APPROVED_IN_CALENDAR",
        40 => "PARTIALLY_PAID",
        _ => "PAID",
    };
    let (reserved, approved) = match paid {
        0 => (1000, 10),
        40 => (960, 9),
        _ => (900, 9),
    };
    Ok(vec![
        (LINK.into(),1),
        (format!("SELECT count(*) FROM trs_contract_schedule WHERE request_id='{}'",pay(AUDIT)),1),
        ("SELECT count(*) FROM trs_payment_instruction i JOIN bnk_payment_order_58n o ON o.org_id=i.org_id AND o.id=i.id WHERE i.form_jcs=o.order_jcs AND o.state='DRAFT'".into(),if paid==0 {31}else{30}),
        (format!("SELECT count(*) FROM trs_bdds_limit WHERE id='{NORMAL}' AND reserved_minor={reserved} AND consumed_minor={paid}"),1),
        (format!("SELECT count(*) FROM trs_bdds_limit WHERE id='{PRIVATE}' AND reserved_minor=2000 AND consumed_minor=0"),1),
        (format!("SELECT count(*) FROM trs_bdds_limit WHERE id='{EXTRA}' AND reserved_minor=100 AND consumed_minor=0"),1),
        (format!("SELECT count(*) FROM trs_payment_request WHERE limit_id='{NORMAL}' AND state='APPROVED_IN_CALENDAR'"),approved),
        (format!("SELECT count(*) FROM trs_payment_request WHERE limit_id='{NORMAL}' AND state='ESCALATED_CFO' AND paid_minor=0"),10),
        (format!("SELECT count(*) FROM trs_payment_request WHERE limit_id='{PRIVATE}' AND state='APPROVED_IN_CALENDAR'"),20),
        (format!("SELECT count(*) FROM trs_payment_request WHERE id='{}' AND state='BEC_HOLD' AND bec_quarantine_hold=1",pay(HELD)),1),
        (format!("SELECT count(*) FROM trs_payment_request WHERE id='{}' AND state='{state}' AND paid_minor={paid} AND settled_rows_jcs='{}'",pay(winner),aifina_core::canonicalize_jcs_string(&rows)?),1),
        ("SELECT count(*) FROM trs_payment_instruction".into(),42),
        ("SELECT count(*) FROM bnk_payment_order_58n".into(),31),
        ("SELECT count(*) FROM bnk_payment_order_58n o JOIN trs_payment_request p ON p.org_id=o.org_id AND p.id=o.id WHERE p.state IN ('APPROVED_IN_CALENDAR','PARTIALLY_PAID','PAID') AND o.amount_minor=100 AND o.currency_code='RUB'".into(),31),
        ("SELECT count(*) FROM sys_audit_record WHERE action='authz.sod.advisory_bypass' AND object_type='trs_payment_request'".into(),1),
        ("SELECT count(*) FROM bnk_sync_job WHERE job_kind='DRAFT'".into(),0),
    ])
}

pub(super) const READERS: [(&str, &str, bool, i64); 5] = [
    ("full", "*", true, 3000),
    ("public", "*", false, 1000),
    ("main", MAIN, false, 900),
    ("private", MAIN, true, 2900),
    ("other", OTHER, true, 100),
];
pub(super) fn views(lines: &Value, calendar: &Value, total: i64) -> Check {
    let expected: &[(&str, i64, i64)] = match total {
        3000 => &[(NORMAL, 900, 100), (PRIVATE, 2000, 0), (EXTRA, 100, 0)],
        1000 => &[(NORMAL, 900, 100), (EXTRA, 100, 0)],
        900 => &[(NORMAL, 900, 100)],
        2900 => &[(NORMAL, 900, 100), (PRIVATE, 2000, 0)],
        100 => &[(EXTRA, 100, 0)],
        _ => return Err("unknown reader".into()),
    };
    let lines = lines.as_array().ok_or("limits")?;
    assert_eq!(lines.len(), expected.len());
    for (line, &(id, reserved, consumed)) in lines.iter().zip(expected) {
        assert_eq!(line["id"], id);
        assert_eq!(line["reserved"], money(reserved));
        assert_eq!(line["consumed"], money(consumed));
        assert_eq!(line["limit"], money(1000));
    }
    assert_eq!(calendar.as_array().ok_or("calendar")?.len(), 1);
    let cell = &calendar[0];
    assert_eq!(cell["outflow"], money(total));
    let requests = cell["requests"].as_array().ok_or("requests")?;
    assert_eq!(i64::try_from(requests.len())?, total / 100);
    let mut ids = std::collections::BTreeSet::new();
    for r in requests {
        assert_eq!(r["amount"], money(100));
        assert!(ids.insert(r["id"].as_str().ok_or("request ID")?));
    }
    for n in 21..=40 {
        assert_eq!(ids.contains(pay(n).as_str()), matches!(total, 2900 | 3000));
    }
    assert_eq!(
        ids.contains(pay(AUDIT).as_str()),
        matches!(total, 100 | 1000 | 3000)
    );
    assert!(!ids.contains(pay(HELD).as_str()));
    Ok(())
}
