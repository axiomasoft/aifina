//! Fast in-memory SQLite STRICT smoke tests for P10.6b EAEU dual-track compliance and 180d VAT.
use super::*;
use crate::adapters::{journal, tax};
use crate::engines::{
    eaeu::submitter::{TOPIC_FTS_STATFORM, TOPIC_KND_1151088},
    tks::approval::ABILITY,
};
use aifina_authz::TrustedMfaEvidence;
use aifina_config_marketplaces::report::fingerprint;
use aifina_core::*;
use aifina_pack_ru_pack_builder::release_candidate::prepare_release;
use aifina_partners::radar_projector::{OrgRadarSignalV1, PrecloseLight};
use aifina_ports::HumanActorProof;
use rusqlite::{Connection, TransactionBehavior, params};
use sha2::{Digest, Sha256};

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const DAY: &str = "2026-05-18";
const NOW: i64 = 1_780_000_100_000;

struct Fx {
    db: Connection,
    ctx: TenantCtx,
    cab: PrefixedUlid,
    ctr: PrefixedUlid,
}
impl Fx {
    fn new() -> Test<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let base_sql =
            include_str!("../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
        db.execute_batch(base_sql)?;
        db.execute_batch(include_str!("../../../sql/sys_outbox.sql"))?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        journal::apply_journal_migration(&db)?;
        let ctx_v = json!({"orgId":OrgId::generate(),"tenantId":TenantId::generate(),"actorId":ActorId::generate(),"actorKind":"human","sessionId":SessionId::generate(),"activeRoleId":"standalone_owner","visibleDirectionIds":"*","readSensitive":true,"correlationId":CommandReceiptId::generate(),"policyEpoch":1,"staffEpoch":1});
        let ctx: TenantCtx = serde_json::from_value(ctx_v)?;
        let (org, ten) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
        let (cab, ctr) = (
            PrefixedUlid::generate("cab")?,
            PrefixedUlid::generate("ctr")?,
        );
        let (party, jur) = (PartyId::generate(), TaxId::generate());
        let (pkg, pid) = (PrefixedUlid::generate("pkg")?, TaxId::generate());
        let src = PrefixedUlid::generate("law")?;
        let rel = prepare_release("2026.10.0", vec![])?;
        let djcs = canonicalize_jcs_string(&rel.parse()?.1)?;
        let psha = hex::encode(Sha256::digest(&rel.manifest));
        db.execute_batch(&format!(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{ten}',1,'OOO EAEU Seller','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');
             INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{org}','{party}',1,'org','MP','mp','{{}}',1,0,'/');
             INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{org}','{ctr}',1,'{party}','MP-1','2026-01-01','RUB',1);
             INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier) VALUES('{org}','{cab}','WB','c1','vault:c','vk','{ctr}','7707083893');
             INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('{jur}','RU','COUNTRY','RU','RUB','2020-01-01');
             INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('{pkg}',1,'2026.10.0','stable','ru',2,'{{}}','{psha}','federal_base');"
        ))?;
        let ins = "INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES(?1,?2,?3,'pack.ru.vat.2026',?4,'2026.10.0',?5,'sig','ACTIVE',1,1,?6,?7,?8,?9,'{}')";
        let (pid_s, jur_s, pkg_s) = (pid.as_str(), jur.as_str(), pkg.as_str());
        let mf = std::str::from_utf8(&rel.manifest)?;
        db.execute(
            ins,
            params![pid_s, ten, org, jur_s, psha, pkg_s, mf, djcs, rel.manifest],
        )?;
        let csql = "INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id) VALUES(?1,?2,1,'2026-01-01',1,?3,?4,2026,?5)";
        let src_s = src.as_str();
        for day in 1..=30i8 {
            let k = match day {
                6 | 7 | 12 | 13 | 14 | 20 | 21 | 27 | 28 => "HOLIDAY",
                11 => "SHORTENED",
                _ => "WORKING",
            };
            let cid = PrefixedUlid::generate("cal")?;
            let cd = BusinessDate::new(2026, 6, day)?.to_string();
            db.execute(csql, params![cid.as_str(), jur_s, cd, k, src_s])?;
        }
        db.execute_batch("COMMIT")?;
        Ok(Self { db, ctx, cab, ctr })
    }
    fn seed(&mut self, ext: &str, items: &[(&str, &str, i64, &str, Value)]) -> Test {
        let org = self.ctx.org_id.as_str();
        let ctrl: i64 = items.iter().map(|x| x.2).sum();
        let (doc, rpt) = (DocumentId::generate(), PrefixedUlid::generate("rpt")?);
        let (d_s, r_s, c_s) = (doc.as_str(), rpt.as_str(), self.cab.as_str());
        let dsql = "INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,contract_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,?2,1,'SELLER_REPORT',1,?3,?4,'DRAFT','RUB',?5,0,'IMPORT','{}',1)";
        self.db
            .execute(dsql, params![org, d_s, DAY, self.ctr.as_str(), ctrl])?;
        let rsql = "INSERT INTO mkt_seller_report(org_id,id,seller_cabinet_id,external_report_id,document_id,period_start,period_end,payout_due_on,currency,control_for_pay_minor,bank_payout_minor,calculated_lines_net_minor,reconciliation_delta_minor,posting_status,custody_ref,page_cursor,batch_index,page_acknowledged,complete) VALUES(?1,?2,?3,?4,?5,?6,?6,?6,'RUB',?7,?7,?7,0,'INGESTED','vault://sha256/0','p1',0,1,1)";
        self.db
            .execute(rsql, params![org, r_s, c_s, ext, d_s, DAY, ctrl])?;
        let lsql = "INSERT INTO mkt_seller_report_line(org_id,id,seller_cabinet_id,report_id,line_fingerprint_blake3,op_kind,qty_micro,net_for_pay_minor,buyer_segment,economic_date,economic_facts_jcs) VALUES(?1,?2,?3,?4,?5,'SALE',1000000,?6,?7,?8,?9)";
        for (id, seg, net, eco, extra) in items {
            let fp = fingerprint(&self.ctx.org_id, "WB", &[id])?;
            let mut o = json!({"fingerprint":fp,"operation":"SALE","buyerSegment":seg,"qtyMicro":"1000000","netForPay":WireMoney::new(*net,CurrencyCode::RUB),"economicDate":eco});
            if let Some(m) = extra.as_object() {
                for (k, v) in m {
                    o[k] = v.clone();
                }
            }
            let facts = canonicalize_jcs_string(&serde_json::from_value::<ReportLine>(o)?)?;
            let lid = PrefixedUlid::generate("lin")?;
            let ls = lid.as_str();
            self.db
                .execute(lsql, params![org, ls, c_s, r_s, fp, net, seg, eco, facts])?;
        }
        Ok(())
    }
    fn cmd(&mut self, key: &str, payload: Value) -> Result<Value> {
        let mut c = self.ctx.clone();
        c.correlation_id = CommandReceiptId::generate();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(invalid)?;
        let raw = tax::command(&tx, &c, key, &payload, c.correlation_id.as_str(), NOW)?;
        tx.commit().map_err(invalid)?;
        serde_json::from_str(&raw).map_err(invalid)
    }
    fn get(&self, ext: &str) -> Test<Value> {
        let f = json!({"cabinetId":self.cab,"externalReportId":ext});
        Ok(tax::query(&self.db, &self.ctx, GET, &f, NOW)?.data)
    }
    fn count(&self, tbl: &str) -> Test<i64> {
        let sql = format!("SELECT COUNT(*) FROM {tbl} WHERE org_id=?1");
        Ok(self
            .db
            .query_row(&sql, [self.ctx.org_id.as_str()], |r| r.get(0))?)
    }
    fn outbox(&self, topic: &str) -> Test<Vec<String>> {
        let mut s = self
            .db
            .prepare("SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic=?2")?;
        let it = s.query_map(params![self.ctx.org_id.as_str(), topic], |r| r.get(0))?;
        Ok(it.collect::<std::result::Result<_, _>>()?)
    }
    fn approval(&self) -> Test<(HumanActorProof, TrustedMfaEvidence)> {
        let s = NOW / 1_000 - 30;
        let p_v = json!({"actorUserId":self.ctx.actor_id,"sessionId":self.ctx.session_id,"proofToken":"sig","issuedAtEpochSeconds":s,"maxAgeSeconds":120});
        let e_v = json!({"actorUserId":self.ctx.actor_id,"sessionId":self.ctx.session_id,"factorKind":"webauthn_passkey","verified":true,"issuedAtEpochSeconds":s,"boundOperation":ABILITY});
        Ok((serde_json::from_value(p_v)?, serde_json::from_value(e_v)?))
    }
}

#[test]
fn dual_track_post_and_fk_idempotency() -> Test {
    let mut f = Fx::new()?;
    f.seed("eaeu-1", &[
        ("buy", "EAEU_BUYOUT_MP", 100_000, "2026-04-26", json!({"destinationCountry":"BY","notificationDate":"2026-04-26","marketplaceBuyout":true})),
        ("b2b", "EAEU_DIRECT_EXPORT", 200_000, "2026-05-15", json!({"destinationCountry":"KZ","commodityCode":"6109100000","grossWeightMg":250000,"direction":"EXPORT"})),
        ("b2c", "B2C_KVO26", 150_000, "2026-05-15", json!({"destinationCountry":"AM","commodityCode":"6109100000","grossWeightMg":150000,"direction":"EXPORT"})),
        ("imp", "EAEU_DIRECT_EXPORT", 300_000, "2026-05-18", json!({"destinationCountry":"KG","commodityCode":"6109100000","grossWeightMg":300000,"direction":"IMPORT"})),
    ])?;
    let post = json!({"cabinetId":f.cab,"externalReportId":"eaeu-1"});
    f.cmd(POST, post.clone())?;
    f.cmd(POST, post)?;
    assert_eq!(f.count("mkt_eaeu_customs_stat_queue")?, 4);
    assert_eq!(f.count("mkt_eaeu_import_statement_165nk")?, 1);

    f.seed("eaeu-c", &[("c1", "EAEU_DIRECT_EXPORT", 120_000, "2026-05-15", json!({"destinationCountry":"KZ","commodityCode":"6109100000","grossWeightMg":100000,"direction":"EXPORT"}))])?;
    f.cmd(POST, json!({"cabinetId":f.cab,"externalReportId":"eaeu-c"}))?;
    let c409 = f.cmd(
        POST,
        json!({"cabinetId":f.cab,"externalReportId":"eaeu-c","wbReportType":2}),
    );
    assert_eq!(c409.err().ok_or("409")?.status, 409);

    let v = f.get("eaeu-1")?;
    let q = v["eaeuQueue"].as_array().ok_or("q")?;
    assert_eq!(q.len(), 4);
    assert_eq!(v["vatZeroTracker"].as_array().ok_or("t")?.len(), 1);
    let by = |tr: &str| q.iter().find(|r| r["complianceTrack"] == tr).cloned();
    let bu = by("MP_BUYOUT_DOMESTIC_UPD").ok_or("bu")?;
    let b2b = by("DIRECT_EXPORT_FTS_STATFORM_0VAT").ok_or("b2b")?;
    let b2c = by("DIRECT_EXPORT_B2C_ART147").ok_or("b2c")?;
    let im = by("EAEU_IMPORT_INDIRECT_TAX_1151088").ok_or("im")?;
    assert!(bu["status"] == "EXEMPT_FILED_BY_MP" && bu["upd7dDueOn"] == "2026-04-30");
    assert!(bu["ftsStatform10wdDueOn"].is_null() && b2c["vat0pct180dConfirmDue"].is_null());
    assert!(
        b2b["ftsStatform10wdDueOn"] == "2026-06-15" && b2b["vat0pct180dConfirmDue"] == "2026-11-11"
    );
    assert!(
        b2c["ftsStatform10wdDueOn"] == "2026-06-15" && im["ftsStatform10wdDueOn"] == "2026-06-15"
    );
    assert_eq!(im["knd1151088DueOn"], "2026-06-20");

    let lid = b2b["reportLineId"].as_str().ok_or("lid")?;
    let other = OrgId::generate();
    let osql = "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Other','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')";
    let fksql = "INSERT INTO mkt_eaeu_customs_stat_queue(org_id,id,report_line_id,eaeu_country_code,compliance_track,upd_7d_due_on,sla_due_on,status,created_at) VALUES(?1,?2,?3,'BY','MP_BUYOUT_DOMESTIC_UPD','2026-04-30','2026-04-30','EXEMPT_FILED_BY_MP',1)";
    f.db.execute(osql, params![other.as_str(), f.ctx.tenant_id.as_str()])?;
    let bad_q = PrefixedUlid::generate("eae")?;
    assert!(
        f.db.execute(fksql, params![other.as_str(), bad_q.as_str(), lid])
            .is_err()
    );

    let (proof, ev) = f.approval()?;
    let bid = b2b["id"].as_str().ok_or("bid")?;
    let sub = f.cmd("sellers.eaeu.submit_statform", json!({"queueIds":[bid],"reportingMonth":"2026-05","declarantInn":"7707083893","declarantName":"OOO EAEU Seller","ftsRegNumber":"FTS-2026-0042","humanProof":proof,"mfaEvidence":ev}))?;
    assert_eq!(sub["status"], "SUBMITTED");
    let can = f.cmd("sellers.eaeu.return_cancel", json!({"queueId":bid}))?;
    assert!(
        can["status"] == "PENDING_CANCELLATION_ON_RETURN"
            && can["supersedesFtsRegNo"] == "FTS-2026-0042"
    );
    let v2 = f.get("eaeu-1")?;
    let q2 = v2["eaeuQueue"].as_array().ok_or("q")?;
    let b2b2 = q2.iter().find(|r| r["id"] == bid).ok_or("b2b2")?;
    assert!(
        b2b2["status"] == "PENDING_CANCELLATION_ON_RETURN"
            && b2b2["supersedesFtsRegNo"] == "FTS-2026-0042"
    );
    Ok(())
}

#[test]
fn vat_zero_180d_expiry_and_human_proof_submit() -> Test {
    let mut f = Fx::new()?;
    f.seed("eaeu-2", &[
        ("usn1", "EAEU_DIRECT_EXPORT", 1_000_010, "2026-05-15", json!({"destinationCountry":"BY","commodityCode":"6109100000","grossWeightMg":200000,"direction":"EXPORT","taxRegimeAtSale":"USN_5","vatRateCode":"USN_5"})),
        ("osno", "EAEU_DIRECT_EXPORT", 2_000_000, "2026-05-15", json!({"destinationCountry":"KZ","commodityCode":"6109100001","grossWeightMg":300000,"direction":"EXPORT","taxRegimeAtSale":"OSNO","vatRateCode":"OSNO_22"})),
        ("usn2", "EAEU_DIRECT_EXPORT", 1_000_010, "2026-05-15", json!({"destinationCountry":"AM","commodityCode":"6109100002","grossWeightMg":250000,"direction":"EXPORT","taxRegimeAtSale":"USN_5","vatRateCode":"USN_5"})),
        ("knd1", "EAEU_DIRECT_EXPORT", 1_000_000, "2026-05-18", json!({"destinationCountry":"KG","commodityCode":"6109100003","grossWeightMg":400000,"direction":"IMPORT"})),
    ])?;
    f.cmd(POST, json!({"cabinetId":f.cab,"externalReportId":"eaeu-2"}))?;
    let v = f.get("eaeu-2")?;
    let q = v["eaeuQueue"].as_array().ok_or("q")?;
    assert_eq!(v["vatZeroTracker"].as_array().ok_or("t")?.len(), 3);
    let qid = |cc: &str| {
        q.iter()
            .find(|r| r["countryCode"] == cc)
            .and_then(|r| r["id"].as_str())
    };
    let (by_id, kg_id) = (
        qid("BY").ok_or("BY")?.to_owned(),
        qid("KG").ok_or("KG")?.to_owned(),
    );

    let conf = f.cmd(
        "sellers.eaeu.confirm_0vat",
        json!({"queueId":by_id,"fnsStatementListRef":"FNS-LIST-Q4-01","confirmedOn":"2026-11-11"}),
    )?;
    assert!(conf["status"] == "CONFIRMED_0VAT" && conf["vatSection4Quarter"] == "2026-Q4");
    let d180 = f.cmd("sellers.eaeu.sweep_180d", json!({"asOf":"2026-11-11"}))?;
    assert_eq!(d180["expiredCount"], 0);
    let d181 = f.cmd("sellers.eaeu.sweep_180d", json!({"asOf":"2026-11-12"}))?;
    let exp = d181["expired"].as_array().ok_or("exp")?;
    let mut mins: Vec<&str> = exp
        .iter()
        .filter_map(|e| e["recalcVat"]["minor"].as_str())
        .collect();
    mins.sort_unstable();
    assert!(d181["expiredCount"] == 2 && mins == vec!["440000", "50001"]);
    assert!(
        exp.iter()
            .all(|e| e["status"] == "EXPIRED_RECALC_22VAT" && e["recalcAccountCode"] == "68.22")
    );

    let radars = f.outbox("org.radar.signal.v1")?;
    assert_eq!(radars.len(), 2);
    for raw in radars {
        let sig: OrgRadarSignalV1 = serde_json::from_str(&raw)?;
        assert_eq!(sig.preclose_light, PrecloseLight::Red);
        sig.validate()?;
    }

    for (k, p) in [
        (
            "sellers.eaeu.submit_statform",
            json!({"queueIds":[kg_id],"reportingMonth":"2026-05","declarantInn":"7707083893","declarantName":"OOO EAEU Seller"}),
        ),
        (
            "sellers.eaeu.submit_knd1151088",
            json!({"queueId":kg_id,"reportingMonth":"2026-05","importStatementRef":"IMP-2026-05-01"}),
        ),
    ] {
        let e = f.cmd(k, p).err().ok_or("403")?;
        assert_eq!(e.status, 403);
        assert_eq!(e.code, "aifina.auth.ai_execution_forbidden");
    }
    let (proof, ev) = f.approval()?;
    let sf = f.cmd("sellers.eaeu.submit_statform", json!({"queueIds":[kg_id],"reportingMonth":"2026-05","declarantInn":"7707083893","declarantName":"OOO EAEU Seller","humanProof":proof,"mfaEvidence":ev}))?;
    let knd = f.cmd("sellers.eaeu.submit_knd1151088", json!({"queueId":kg_id,"reportingMonth":"2026-05","importStatementRef":"IMP-2026-05-01","humanProof":proof,"mfaEvidence":ev}))?;
    assert!(sf["topic"] == TOPIC_FTS_STATFORM && sf["status"] == "SUBMITTED");
    assert!(knd["topic"] == TOPIC_KND_1151088 && knd["formKnd"] == "1151088");
    assert_eq!(f.outbox(TOPIC_FTS_STATFORM)?.len(), 1);
    let kout = f.outbox(TOPIC_KND_1151088)?;
    let kv: Value = serde_json::from_str(kout.first().ok_or("knd outbox")?)?;
    assert!(
        kout.len() == 1
            && kv["indirectVat"]["minor"] == "220000"
            && kv["indirectVat"]["currency"] == "RUB"
    );
    Ok(())
}
