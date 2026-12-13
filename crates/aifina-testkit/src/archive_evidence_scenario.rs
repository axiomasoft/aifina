//! Shared archive preparation and submission controls on the two receipt hosts.
use crate::{archive_retention_scenario::*, document_scenario::Call};
use aifina_core::{OrgId, TaxId, canonicalize_jcs_bytes};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

/// An isolated structural control. An installed catalog always takes precedence.
pub const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
 <xs:simpleType name="FormCode"><xs:restriction base="xs:string"><xs:enumeration value="1184002"/></xs:restriction></xs:simpleType>
 <xs:simpleType name="Revision"><xs:restriction base="xs:string"><xs:enumeration value="5.03"/></xs:restriction></xs:simpleType>
 <xs:element name="Файл"><xs:complexType><xs:sequence><xs:element name="Документ"><xs:complexType>
 <xs:sequence><xs:element name="СвОтпрДок" type="xs:anyType"/><xs:element name="СвПолДок" type="xs:anyType"/>
 <xs:element name="СвНП" type="xs:anyType"/><xs:element name="Подписант" type="xs:anyType"/>
 <xs:element name="ДокПредстНО"><xs:complexType><xs:sequence>
 <xs:element name="ИдФайлОсн" type="xs:string"/>
 <xs:element name="ДокФорм" type="xs:anyType" minOccurs="0" maxOccurs="unbounded"/>
 <xs:element name="ДокСкан" minOccurs="0" maxOccurs="unbounded"><xs:complexType><xs:sequence>
 <xs:element name="ИмяФайл" type="xs:string" maxOccurs="unbounded"/></xs:sequence>
 <xs:attribute name="КодДок" use="required"/><xs:attribute name="НаимДок" use="required"/>
 <xs:attribute name="ПорНомДок" use="required"/></xs:complexType></xs:element>
 </xs:sequence><xs:attribute name="КолФайл" type="xs:positiveInteger" use="required"/></xs:complexType></xs:element>
 </xs:sequence><xs:attribute name="КНД" type="FormCode" use="required" fixed="1184002"/><xs:attribute name="ДатаДок" use="required"/>
 </xs:complexType></xs:element></xs:sequence><xs:attribute name="ИдФайл" use="required"/>
 <xs:attribute name="ВерсПрог" use="required"/><xs:attribute name="ВерсФорм" type="Revision" use="required" fixed="5.03"/>
 </xs:complexType></xs:element>
</xs:schema>"#;

/// Receiver and replay identities.
pub const DEMAND: &str = "tax_01J00000000000000000000093";
/// Previously acknowledged document.
pub const PRIOR: &str = "tax_01J00000000000000000000412";
/// Common representative.
pub const GUID: &str = "12345678-1234-4123-8123-1234567890ab";
/// Last second of the fixture answer date.
pub const NOW: i64 = 1_774_051_199_000;
/// Pre-evidence release.
pub const BEFORE: &str = "DROP TABLE ru_tks_demand_archive_item;
DROP TABLE ru_tks_demand_archive_response;
DROP TABLE doc_archive_evidence;";
/// Validated parent column order, including both three-column guards.
pub const KEYS: [&str; 8] = [
    "doc_archive_evidence:org_id,artifact_id>doc_archive_artifact:org_id,id",
    "doc_archive_evidence:org_id,cades_signature_id>doc_ukep_signature:org_id,id",
    "doc_archive_evidence:org_id>core_organization:id",
    "ru_tks_demand_archive_item:org_id,artifact_id,artifact_sha256>doc_archive_artifact:org_id,id,artifact_sha256",
    "ru_tks_demand_archive_item:org_id,submission_id,fns_authority_code>ru_tks_demand_archive_response:org_id,id,fns_authority_code",
    "ru_tks_demand_archive_item:org_id>core_organization:id",
    "ru_tks_demand_archive_response:org_id,demand_id>ru_tks_demand:org_id,id",
    "ru_tks_demand_archive_response:org_id>core_organization:id",
];
/// Fixed identity for the authorized wrong-tenant control.
pub const OTHER: &str = "tax_01J00000000000000000000094";
const REGISTER: &str = "doc_01J00000000000000000000016";
const SCAN: &str = "doc_01J00000000000000000000017";
const SOURCE: &str = "0757241fa846855871c4ec6994954cbe0e0e7a8fd7bb3f7487462f6ce4215780";
const FILE: &str =
    "ON_DOCNPNO_7701_7701_7701234567770101001_20260306_12345678-1234-4123-8123-1234567890ab";
const VAULT: &str = "vlt_01J00000000000000000000093";
const ENV: &str = "doc_01J00000000000000000000093";
const MANDATE: &str = "mch_01J00000000000000000000093";
use aifina_core::BusinessDate;

/// Relative dates let the hosted clock exercise the same working-day schedule.
pub fn calendar(delivered: BusinessDate) -> Res<String> {
    let mut sql = String::new();
    for n in [1, 2, 5, 6, 7, 8, 11, 12, 13, 14, 15] {
        let d = delivered.checked_add_days(n)?;
        let year = d.inner().year();
        sql+=&format!("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
 VALUES('cal_01J000000000000000000000{n:02}','jur_01J00000000000000000000093',1,'{year}-01-01',1,'{d}','WORKING',{year},'src_01J00000000000000000000093');");
    }
    Ok(sql)
}
fn blob(pg: bool, hex: &str) -> String {
    if pg {
        format!("decode('{hex}','hex')")
    } else {
        format!("X'{hex}'")
    }
}

/// Populate real primary and inbound records before the additive archive upgrade.
pub fn inbound(org: &OrgId, demand: &str, day: BusinessDate, pg: bool) -> Res<String> {
    let mut sql = seed(org, false, str::to_lowercase)?;
    for (doc, number, xml) in [
        (CONTROL, "775", "PFVQRCBudW1iZXI9Ijc3NSIvPg0K"),
        (REGISTER, "412", "PFVQRCBudW1iZXI9IjQxMiIvPg0K"),
    ] {
        let ext = json!({"original":{"fileId":format!("upd_{number}"),"xmlBase64":xml},"signature":"ZGV0YWNoZWQA/w=="});
        sql += &format!("UPDATE doc_header SET ext='{ext}' WHERE org_id='{org}' AND id='{doc}';");
    }
    let subject = org.as_str().replacen("org_", "pii_", 1);
    let received = day.checked_add_days(1)?;
    let ack = day.checked_add_days(8)?;
    let answer = day.checked_add_days(15)?;
    let byte = blob(pg, "01");
    sql+=&format!("UPDATE core_organization SET country_jurisdiction_id='jur_01J00000000000000000000093' WHERE id='{org}';
 INSERT INTO ru_tks_docflow(org_id,id,operator_name,operator_docflow_id,state,updated_at_ms)
 VALUES('{org}','{demand}','KONTUR_EXTERN','received','ACCEPTED',0);
 INSERT INTO ru_tks_demand(org_id,id,docflow_id,demand_number,form_knd,article,delivered_on,received_on,receipt_due_on,answer_due_on,fns_authority_code)
 VALUES('{org}','{demand}','{demand}','1165013_1','1165050','93','{day}','{received}','{ack}','{answer}','7701');
 INSERT INTO pii_vault_subject(org_id,id,subject_category,max_retention_basis,effective_retain_until,created_at)
 VALUES('{org}','{subject}','MCHD_SIGNER','FZ402_NK_5Y','2031-12-31',1);
 INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at)
 VALUES('{org}','{VAULT}','{subject}','{}',{byte},1);
 INSERT INTO doc_edo_envelope(org_id,id,document_id,operator_code,box_id,counterparty_participant_id)
 VALUES('{org}','{ENV}','{LONG}','operator','box','party');","a".repeat(64));
    Ok(sql)
}

/// Seal originals through each host, then verify the independent manifest projection.
pub async fn originals(
    mut send: impl AsyncFnMut(Call) -> Res<String>,
    mut read: impl AsyncFnMut(&str) -> Res<Value>,
) -> Res {
    for doc in [CONTROL, REGISTER, LONG] {
        assert_eq!(send(seal(doc, doc)).await?, doc);
        let row = read(doc).await?;
        assert_eq!(row["documentId"], doc);
        assert_eq!(
            row["artifacts"][0]["sha256"],
            match doc {
                REGISTER => "aed97185552af92678c26972f50e4c3053c4b4d0530513be8ae8247834a074c8",
                CONTROL => "d1a9e0140bd52e391937da7335c49312b223f1e1378c0f44f5f8b94062e84fe1",
                _ => XML,
            }
        );
    }
    Ok(())
}

/// Import a two-page raw scan and the historical acceptance for 412.
pub fn history(org: &OrgId, pg: bool) -> Res<String> {
    history_sql(org, pg, false)
}

/// Fixture with the unpacked RGB rows bound by the SQLite host.
pub fn full_scan(org: &OrgId) -> Res<String> {
    history_sql(org, false, true)
}

fn history_sql(org: &OrgId, pg: bool, large: bool) -> Res<String> {
    let (source, hash, pages, size) = if large {
        (
            "18a1b26480ffbdafe6d276ab7bc7031c834d0825328769cac60aab08a07c92b4",
            "da3159a2e0658d75adb2b99cf373d197bf249deed25478964e3fff34f73ae08a",
            vec![json!({"width":1621,"height":4096,"dpi":100}); 5],
            4863 * 4096 * 5,
        )
    } else {
        (
            SOURCE,
            "4751103c8362e832cf9b25eab1f4fd8bf97479d9b93e8faea52c45409b9ed00a",
            vec![json!({"width":1,"height":1,"dpi":300}); 2],
            6,
        )
    };
    let manifest = String::from_utf8(canonicalize_jcs_bytes(
        &json!({"documentId":SCAN,"artifacts":[{"filename":"waybill.rgb","sha256":source}],"pages":pages}),
    )?)?;
    let hash = blob(pg, hash);
    let inventory = blob(pg, &"41".repeat(32));
    let pixels = if large {
        "(SELECT rgb FROM scan_input)".to_owned()
    } else if pg {
        blob(true, "ff000000ff00")
    } else {
        "'ff000000ff00'".into()
    };
    let digest = blob(pg, source);
    Ok(format!("INSERT INTO doc_archive_manifest(org_id,id,document_id,retention_rule,retain_until,manifest_jcs,manifest_blake3)
 VALUES('{org}','{SCAN}','{SCAN}','SIX_YEARS','2032-12-31','{manifest}',{hash});
 INSERT INTO custody_blob(org_id,blob_ref,sha256_hex,content_type,size_bytes,payload_bytes,hold_mode,retain_until_epoch_secs,created_at)
 VALUES('{org}','vault://sha256/{source}','{source}','application/octet-stream',{size},{pixels},'WORM_RETENTION',1988150399,CURRENT_TIMESTAMP);
 INSERT INTO doc_archive_artifact(org_id,id,manifest_id,blob_ref,filename,artifact_sha256)
 VALUES('{org}','art_01J00000000000000000000017','{SCAN}','vault://sha256/{source}','waybill.rgb',{digest});
 INSERT INTO ru_tks_demand_archive_response(org_id,id,demand_id,fns_authority_code,form_knd,inventory_sha256,notification_due_on,submitted_at_ms)
 VALUES('{org}','{PRIOR}','{DEMAND}','7701','1184076',{inventory},'2026-03-07',1000);
 INSERT INTO ru_tks_demand_archive_item(org_id,id,submission_id,item_code,artifact_id,fns_authority_code,artifact_sha256)
 SELECT org_id,'itm_01J00000000000000000000412','{PRIOR}','1.02',id,'7701',artifact_sha256 FROM doc_archive_artifact WHERE org_id='{org}' AND manifest_id='{REGISTER}' AND filename='upd_412.xml';"))
}

/// A single immutable request for retries and concurrent callers.
pub fn package(demand: &str, tag: &str) -> Call {
    let mut items = vec![json!({"docId":CONTROL,"itemCode":"1.01","documentKnd":"1115131"})];
    if demand == DEMAND {
        items.push(json!({"docId":REGISTER,"itemCode":"1.02","documentKnd":"1115131"}));
        items.push(json!({"docId":SCAN,"itemCode":"1.03","documentKnd":"0001"}));
    }
    Call::new(
        "ru.tks.build_archive_package",
        tag,
        json!({"demandId":demand,"fileId":FILE,
 "sender":{"name":"Company","inn":"7701234567","kpp":"770101001"},
 "authorityName":"Office","signerSurname":"Test","signerName":"Signer","mandateGuid":GUID,"items":items}),
    )
}

/// Inspect all entries, including binary signature and CRLF, before approval.
pub fn inspect(result: &Value) -> Res<(TaxId, String)> {
    check_files(result, 1, |_, _| Ok(()))
}

/// Read the exact PDF payloads from the transport in inventory order.
pub fn check_files(
    result: &Value,
    count: usize,
    mut check: impl FnMut(usize, &[u8]) -> Res,
) -> Res<(TaxId, String)> {
    assert_eq!(result["aggregateId"], DEMAND);
    assert_eq!(result["formKnd"], "1184076");
    assert_eq!(
        result["previouslySubmitted"],
        json!([{"itemCode":"1.02","previousSubmissionId":PRIOR}])
    );
    let id = TaxId::parse(result["submissionId"].as_str().ok_or("submission")?)?;
    let bytes = STANDARD.decode(result["packageB64"].as_str().ok_or("package")?)?;
    assert_eq!(result["sha256"], hex::encode(Sha256::digest(&bytes)));
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
    assert_eq!(zip.len(), 3 + count);
    let sig = zip
        .file_names()
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|f| f.starts_with("upd_775_SGN_") && f.ends_with(".sgn"))
        .ok_or("signature")?
        .into_owned();
    let mut read = |name: &str| -> Res<Vec<u8>> {
        let mut b = Vec::new();
        zip.by_name(name)?.read_to_end(&mut b)?;
        Ok(b)
    };
    assert_eq!(read("upd_775.xml")?, b"<UPD number=\"775\"/>\r\n");
    assert_eq!(read(&sig)?, b"detached\0\xff");
    let xml = read(&format!("{FILE}.xml"))?;
    let mut rest = xml.as_slice();
    for i in 1..=count {
        let name = format!("waybill_vol_{i:03}.pdf");
        let index = rest
            .windows(name.len())
            .position(|s| s == name.as_bytes())
            .ok_or("missing or reordered scan")?;
        rest = &rest[index + name.len()..];
        let scan = read(&name)?;
        assert!(scan.starts_with(b"%PDF-1.5") && scan.len() <= 60 * 1024 * 1024);
        check(i, &scan)?;
    }
    for (expected, word) in [
        (true, "1.01"),
        (false, "1.02"),
        (false, "upd_412"),
        (true, "waybill_vol_001.pdf"),
        (true, "1184002"),
        (true, "windows-1251"),
    ] {
        assert_eq!(
            xml.windows(word.len()).any(|s| s == word.as_bytes()),
            expected,
            "{word}"
        );
    }
    Ok((id, hex::encode(Sha256::digest(xml))))
}

/// Exact portal submission payload for the bound approval.
pub fn submit(id: &TaxId, tag: &str) -> Call {
    Call::new(
        "ru.tks.submit",
        tag,
        json!({"returnId":id,"authorityCode":"7701","signatureB64":"AwQ=",
        "mchd":{"formatVersion":"EMCHD_1_003","mchdGuid":GUID,"xmlB64":"PE0vPg==","signatureB64":"AQI="}}),
    )
}

/// Reproduce a committed signer inspection for this package, without sending to a live operator.
pub fn signer(c: &aifina_core::TenantCtx, digest: &str, at: i64, pg: bool) -> Res<String> {
    let org = &c.org_id;
    let actor = &c.actor_id;
    let digest = blob(pg, &hex::encode(hex::decode(digest)?));
    let cms = blob(pg, "0304");
    let inspection = r#"{"mandateFiles":["vault://sha256/7f3f90d3c2a1cea18ad5acccdd5ac180c6fdbc8530fb527ddfc4a63216282964","vault://sha256/a12871fee210fb8619291eaea194581cbd2531e4b23759d225f6806923f63222"],"mandateRequestId":"req_01J00000000000000000000006","principalInn":"7701234567","requiresMandate":true}"#;
    Ok(format!(
        r#"INSERT INTO doc_mchd_registry(org_id,id,mchd_guid,principal_inn,representative_vault_id,valid_from_ms,valid_to_ms,authority_jcs)
 VALUES('{org}','{MANDATE}','{GUID}','7701234567','{VAULT}',0,4102444800000,'["03","21","22"]');
 INSERT INTO doc_mchd_cache(org_id,id,mchd_id,request_id,received_at_ms,consumed_at_ms,status,cache_mode,evidence_jcs)
 VALUES('{org}','req_01J00000000000000000000006','{MANDATE}','req_01J00000000000000000000006',{at},{at},'ACTIVE','SINGLE_USE','{{}}');
 INSERT INTO doc_ukep_signature(org_id,id,envelope_id,actor_id,challenge_id,signer_vault_id,mchd_id,payload_streebog256,cms_der,cades_level,t_sig_ms,inspection_jcs)
 VALUES('{org}','doc_01J00000000000000000000004','{ENV}','{actor}','doc_01J00000000000000000000005','{VAULT}','{MANDATE}',{digest},{cms},'CADES_X_LONG_TYPE1',{at},'{inspection}');"#
    ))
}

/// Complete response plus accepted item digests.
pub const RESPONSE:&str="SELECT r.demand_id,r.form_knd,r.notification_due_on,r.submitted_at_ms,i.item_code
 FROM ru_tks_demand_archive_response r JOIN ru_tks_demand_archive_item i ON i.org_id=r.org_id AND i.submission_id=r.id
 WHERE r.org_id=$1 AND r.id=$2 AND r.fns_authority_code='7701' ORDER BY i.item_code";

/// Compare all business columns and the original operator clock.
pub fn accepted(rows: Vec<(String, String, String, i64, String)>, notice: &str, at: i64) {
    let expected = ["1.01", "1.03"].map(|code| {
        (
            DEMAND.into(),
            "1184076".into(),
            notice.into(),
            at,
            code.into(),
        )
    });
    assert_eq!(rows, expected);
}

/// Synthetic XLT1 DER from the crypto inspector's profiles() fixture with
/// PAYLOAD set to the CRLF archive original. It is not a trusted signature.
pub fn timestamp(c: &aifina_core::TenantCtx, pg: bool) -> String {
    let org = &c.org_id;
    let actor = &c.actor_id;
    let cms = blob(
        pg,
        &hex::encode(include_bytes!("../fixtures/archive_timestamp.der")),
    );
    let digest = blob(
        pg,
        "26706ce49c4db9d1792f471beb7a81ac188fe32d1482683ebc72b40b2661b794",
    );
    format!("INSERT INTO doc_ukep_signature(org_id,id,envelope_id,actor_id,challenge_id,signer_vault_id,payload_streebog256,cms_der,cades_level,t_sig_ms,inspection_jcs)
 VALUES('{org}','doc_01J00000000000000000000090','{ENV}','{actor}','doc_01J00000000000000000000091','{VAULT}',{digest},{cms},'CADES_X_LONG_TYPE1',1775001600123,'{{}}');")
}
/// Prior stamp and the immutable pending queue are the sole possible outage state.
pub const SCHEDULE: &str = "SELECT s.next_restamp_at_ms,e.occurred_at_ms,e.status,e.payload_jcs,
 (SELECT count(*) FROM doc_archive_evidence WHERE org_id=$1)
 FROM doc_ukep_signature s JOIN sys_outbox e ON e.org_id=s.org_id AND e.topic='docs.archive.restamp'
 WHERE s.org_id=$1 AND s.id='doc_01J00000000000000000000090'";

/// 2027-12-08 15:45:59 UTC minus 90 days.
pub fn pending(rows: Vec<(i64, i64, String, String, i64)>) -> Res {
    let [(due, at, status, raw, n)] = rows.as_slice() else {
        return Err("expected one scheduled job".into());
    };
    assert_eq!(
        (*due, *at, status.as_str(), *n),
        (1_820_504_759_000, 1_820_504_759_000, "PENDING", 0)
    );
    let job: Value = serde_json::from_str(raw)?;
    assert_eq!(
        job["prior"],
        json!([
            0,
            "05648f6b9cac41210472912f69a9e2a4376f93a72b5a49e3c4cd34e3cd165761"
        ])
    );
    Ok(())
}
