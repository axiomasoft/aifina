//! SQLite STRICT compliance and zero-rate tracker tests.
use super::*;
use crate as store;
use crate::engines::eaeu::submitter::{TOPIC_FTS_STATFORM, TOPIC_KND_1151088};
use aifina_core::OrgId;
use aifina_partners::radar_projector::{OrgRadarSignalV1, PrecloseLight};
use rusqlite::params;

#[path = "../../../tests/support/eaeu.rs"]
mod fixture;
use fixture::{Fx, Test};
#[path = "../../../../aifina-api/tests/export_compliance_restart/signed.rs"]
mod signed;

fn install(f: &Fx, pack: &signed::Signed, module: &[u8]) -> Test {
    let pid = PrefixedUlid::generate("tax")?;
    let package = PrefixedUlid::generate("pkg")?;
    f.db.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,2,'2026.10.0','stable','ru',2,?2,?3,'federal_base')", params![package.as_str(),pack.publisher,pack.digest])?;
    f.db.execute(
        "UPDATE tax_pack_install SET status='SUPERSEDED' WHERE status='ACTIVE'",
        [],
    )?;
    f.db.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs,module_bytes)
        SELECT ?1,i.tenant_id,i.org_id,?1,i.jurisdiction_id,'2026.10.0',?2,?3,'ACTIVE',2,2,?8,?4,?5,?6,'{}',?7 FROM tax_pack_install i LIMIT 1",params![pid.as_str(),pack.digest,pack.signature,pack.manifest,pack.data,pack.bytes,module,package.as_str()])?;
    Ok(())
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
    let mismatch = f
        .cmd(
            "sellers.eaeu.return_cancel",
            json!({"queueId":bid,"previousFtsRegNo":"foreign"}),
        )
        .err()
        .ok_or("forged registration")?;
    assert_eq!(
        (mismatch.status, mismatch.code.as_str()),
        (409, "aifina.validation.invalid_payload")
    );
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
    let _guard = super::tax_tests::SELLER_HOST.blocking_lock();
    let unpriced = signed::release(None)?;
    install(&f, &unpriced, &unpriced.module)?;
    let missing = f
        .cmd("sellers.eaeu.sweep_180d", json!({"asOf":"2026-11-12"}))
        .err()
        .ok_or("unpriced expiry accepted")?;
    assert_eq!(
        (missing.status, missing.code.as_str()),
        (422, "aifina.validation.invalid_payload")
    );
    assert_eq!(missing.detail, "missing signed export penalty schedule");
    assert!(f.outbox("org.radar.signal.v1")?.is_empty());
    let rule = signed::schedule();
    let pack = signed::release(Some(rule.clone()))?;
    install(&f, &pack, &[0])?;
    let bad = f
        .cmd("sellers.eaeu.sweep_180d", json!({"asOf":"2026-11-12"}))
        .err()
        .ok_or("bad digest")?;
    assert_eq!(
        (bad.status, bad.code.as_str(), bad.detail.as_str()),
        (
            422,
            "aifina.validation.invalid_payload",
            "installed component digest mismatch"
        )
    );
    assert!(f.outbox("org.radar.signal.v1")?.is_empty());
    assert_eq!(f.db.query_row("SELECT COUNT(*) FROM mkt_eaeu_import_statement_165nk WHERE status='PENDING_180D' AND recalc_penalty_minor IS NULL",[],|r|r.get::<_,i64>(0))?,2);
    install(&f, &pack, &pack.module)?;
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

    for (vat, penalty) in [("440000", "44"), ("50001", "5")] {
        let row = exp
            .iter()
            .find(|r| r["recalcVat"]["minor"] == vat)
            .ok_or("VAT")?;
        assert_eq!(
            row["recalcPenalty"],
            json!({"minor":penalty,"currency":"RUB"})
        );
        assert_eq!(row["segmentTotals"], json!([penalty]));
        assert_eq!(row["ruleDigest"], jcs_sha256_hex(&rule)?);
    }
    let radars = f.outbox("org.radar.signal.v1")?;
    assert_eq!(radars.len(), 2);
    for raw in radars {
        let sig: OrgRadarSignalV1 = serde_json::from_str(&raw)?;
        assert_eq!(sig.preclose_light, PrecloseLight::Red);
        sig.validate()?;
    }

    f.seed("split",&[("split","EAEU_DIRECT_EXPORT",2_000_000,"2026-05-15",json!({"destinationCountry":"KZ","commodityCode":"6109100001","grossWeightMg":300000,"direction":"EXPORT","vatRateCode":"OSNO_22"}))])?;
    f.cmd(POST, json!({"cabinetId":f.cab,"externalReportId":"split"}))?;
    let split = f.cmd("sellers.eaeu.sweep_180d", json!({"asOf":"2026-12-12"}))?;
    assert_eq!(split["expiredCount"], 1);
    let accrued = &split["expired"][0];
    assert_eq!(accrued["segmentTotals"], json!(["44", "2552", "0"]));
    assert_eq!(
        accrued["recalcPenalty"],
        json!({"minor":"2596","currency":"RUB"})
    );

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
