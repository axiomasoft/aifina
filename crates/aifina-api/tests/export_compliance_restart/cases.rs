//! Deterministic shipment, catalog and predecessor data.
use super::{Test, signed};
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};
use std::fmt::Write;

pub(super) const Q: &str = "mkt_eaeu_customs_stat_queue";
pub(super) const S: &str = "mkt_eaeu_import_statement_165nk";
pub(super) const CAB: &str = "cab_01J00000000000000000000001";
pub(super) const OTHER: &str = "cab_01J00000000000000000000002";
pub(super) const GET: &str = "sellers.report.get";
pub(super) const POST: &str = "sellers.report.post";
pub(super) const CONFIRM: &str = "sellers.eaeu.confirm_0vat";
pub(super) const SWEEP: &str = "sellers.eaeu.sweep_180d";
pub(super) const INVALID: &str = "aifina.validation.invalid_payload";
pub(super) const RADAR: &str = "org.radar.signal.v1";
pub(super) const HISTORY: &str = "SELECT l.id,l.economic_facts_jcs,r.id,r.posted_report_ids_jcs FROM mkt_seller_report_line l JOIN mkt_reward_netting_period r ON r.org_id=l.org_id AND r.seller_cabinet_id=l.seller_cabinet_id WHERE r.closing_upd_ref='UPD-1' ORDER BY l.id";
pub(super) const EDGES: [(&str, &str, &str); 3] = [
    (Q, "report_line_id", "mkt_seller_report_line"),
    (S, "report_line_id", "mkt_seller_report_line"),
    (S, "queue_id", Q),
];
pub(super) const EXPECT: [(&str, i64, &str, &str); 6] = [
    ("OSNO_22", 2000000, "440000", "44"),
    ("USN_5", 1000010, "50001", "5"),
    ("OSNO_10", 1000000, "100000", "10"),
    ("USN_7", 1000010, "70001", "7"),
    ("OSNO_22", 100000, "22000", "2"),
    ("OSNO_22", 200000, "44000", "4"),
];
pub(super) fn id(prefix: &str, i: usize) -> String {
    format!("{prefix}_01J{i:023}")
}
pub(super) fn history(org: &OrgId) -> Test<String> {
    let mut sql = String::new();
    for (i, cab) in [(1, CAB), (2, OTHER)] {
        let (pty, ctr) = (id("pty", i), id("ctr", i));
        writeln!(sql,"INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{org}','{pty}',1,'org','MP','mp','{{}}',TRUE,FALSE,'/');
        INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{org}','{ctr}',1,'{pty}','MP-{i}','2026-01-01','RUB',TRUE);
        INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier) VALUES('{org}','{cab}','WB','c{i}','vault:c','vk','{ctr}','7707083893');")?;
    }
    let (ctr, doc, rpt, period) = (id("ctr", 1), id("doc", 1), id("rpt", 1), id("rwp", 1));
    let total: i64 = EXPECT.iter().map(|r| r.1).sum();
    let hash = "a".repeat(64);
    writeln!(sql,"INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,contract_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES('{org}','{doc}',1,'SELLER_REPORT',1,'2026-05-15','{ctr}','DRAFT','RUB',{total},0,'IMPORT','{{}}',1);
        INSERT INTO mkt_seller_report(org_id,id,seller_cabinet_id,external_report_id,document_id,period_start,period_end,payout_due_on,currency,control_for_pay_minor,bank_payout_minor,calculated_lines_net_minor,reconciliation_delta_minor,posting_status,custody_ref,page_cursor,batch_index,page_acknowledged,complete) VALUES('{org}','{rpt}','{CAB}','sale','{doc}','2026-05-15','2026-05-15','2026-05-15','RUB',{total},{total},{total},0,'INGESTED','vault://sha256/0','p1',0,TRUE,TRUE);
        INSERT INTO mkt_reward_netting_period(org_id,id,seller_cabinet_id,netting_mode,upd_period_key,currency,vat_rate_code,commissions_minor,supplements_minor,net_reward_minor,upd_expense_minor,treatment,closing_upd_ref,pack_sha256,rule_snapshot_hash,posted_report_ids_jcs) VALUES('{org}','{period}','{CAB}','MONTHLY_UPD_TRUEUP','2026-05','RUB','22/122',100,60,40,40,'UPD_EXPENSE','UPD-1','{hash}','{hash}','[\"{rpt}\"]');")?;
    for (i, (rate, net, _, _)) in EXPECT.into_iter().enumerate() {
        let lid = id("lin", i);
        let fp = format!("{i:064}");
        let facts = canonicalize_jcs_string(
            &json!({"fingerprint":fp,"operation":"SALE","buyerSegment":"EAEU_DIRECT_EXPORT","qtyMicro":"1000000","netForPay":{"currency":"RUB","minor":net.to_string()},"economicDate":"2026-05-15","destinationCountry":"KZ","commodityCode":"6109100000","grossWeightMg":100000,"direction":"EXPORT","vatRateCode":rate,"taxRegimeAtSale":rate}),
        )?;
        writeln!(
            sql,
            "INSERT INTO mkt_seller_report_line(org_id,id,seller_cabinet_id,report_id,line_fingerprint_blake3,op_kind,qty_micro,net_for_pay_minor,buyer_segment,economic_date,economic_facts_jcs) VALUES('{org}','{lid}','{CAB}','{rpt}','{fp}','SALE',1000000,{net},'EAEU_DIRECT_EXPORT','2026-05-15','{facts}');"
        )?;
    }
    Ok(sql)
}

pub(super) fn catalog(pack: &signed::Signed) -> Test<String> {
    let (jur, pkg, law) = (id("tax", 1), id("pkg", 1), id("law", 1));
    let mut sql=format!("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('{jur}','RU','COUNTRY','RU','RUB','2020-01-01');
    INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('{pkg}',1,'2026.10.0','stable','ru',2,'{}','{}','federal_base');",pack.publisher,pack.digest);
    for day in 1..=30 {
        let cal = id("cal", day);
        let k = if matches!(day, 6 | 7 | 12 | 13 | 14 | 20 | 21 | 27 | 28) {
            "HOLIDAY"
        } else {
            "WORKING"
        };
        writeln!(
            sql,
            "INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id) VALUES('{cal}','{jur}',1,'2026-01-01',1,'2026-06-{day:02}','{k}',2026,'{law}');"
        )?;
    }
    Ok(sql)
}
pub(super) const INSTALL: &str = "INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs,module_bytes) VALUES('tax_01J00000000000000000000002',$1,$2,'pack.ru.vat.2026','tax_01J00000000000000000000001','2026.10.0',$3,$4,'ACTIVE',1,1,'pkg_01J00000000000000000000001',$5,$6,$7,'{}',$8)";
pub(super) fn selection() -> Value {
    json!({"cabinetId":CAB,"externalReportId":"sale"})
}
pub(super) fn incompatible() -> Value {
    json!({"cabinetId":CAB,"externalReportId":"sale","wbReportType":2})
}
pub(super) fn sweep(tag: &str, day: u8) -> Call {
    Call::new(SWEEP, tag, json!({"asOf":format!("2026-11-{day}")}))
}
pub(super) fn tracker(report: &Value, i: usize) -> Test<&Value> {
    Ok(report["vatZeroTracker"]
        .as_array()
        .ok_or("trackers")?
        .iter()
        .find(|t| t["reportLineId"] == id("lin", i))
        .ok_or("tracker")?)
}
pub(super) fn proof(report: &Value, i: usize, by_queue: bool) -> Test<Value> {
    let t = tracker(report, i)?;
    let mut v = json!({"fnsStatementListRef":"FNS-01","confirmedOn":"2026-11-11",
        "queueId":t["queueId"]});
    if !by_queue {
        v.as_object_mut().ok_or("proof")?.remove("queueId");
        v["statementId"] = json!(t["id"]);
    }
    Ok(v)
}

pub(super) fn seller_license(account: &str) -> Test<Value> {
    use aifina_testkit::license::{signed_license_for_account, test_signing_key};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ed25519_dalek::Signer;
    let key = test_signing_key();
    let mut doc: Value = serde_json::from_str(&signed_license_for_account(
        &key,
        account,
        1,
        "2029-12-31T23:59:59Z",
    )?)?;
    let payload = &mut doc["envelope"]["payload"];
    payload["planeCTariffler"]["activeSlots"]
        .as_array_mut()
        .ok_or("slots")?
        .push(json!("conf:marketplace_sellers"));
    let sig = key.sign(&aifina_core::canonicalize_jcs_bytes(payload)?);
    doc["envelope"]["signatureEd25519"] = json!(STANDARD.encode(sig.to_bytes()));
    Ok(doc)
}
