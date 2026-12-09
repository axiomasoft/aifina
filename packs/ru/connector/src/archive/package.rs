//! Assemble the inventory from the selected sealed artifacts in the demand's tenant.
use super::*;
use crate::on_docnpno_503_knd1184076::{Attachment, DetachedFile, Inventory, build_container};
use quick_xml::escape::escape;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Request {
    demand_id: aifina_core::TaxId,
    file_id: String,
    sender: Sender,
    authority_name: String,
    signer_surname: String,
    signer_name: String,
    mandate_guid: Option<uuid::Uuid>,
    items: Vec<Item>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sender {
    name: String,
    inn: String,
    kpp: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Item {
    doc_id: DocumentId,
    item_code: String,
    document_knd: String,
}

pub(super) async fn build(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    body: &str,
    now: i64,
    pg: bool,
) -> Result<String, ProblemDetails> {
    let request: Request = serde_json::from_str(body).map_err(invalid)?;
    let demand = request.demand_id.as_str();
    let row=db.rows("SELECT d.demand_number,COALESCE(d.fns_authority_code,o.fns_authority_code) AS fns_authority_code FROM ru_tks_demand d JOIN ru_tks_docflow f ON f.org_id=d.org_id AND f.id=d.docflow_id LEFT JOIN ru_tax_submission_outbox o ON o.org_id=f.org_id AND o.id=f.submission_id WHERE d.org_id=$1 AND d.id=$2 AND d.article IN ('93','93.1')",args(ctx,demand)).await?.pop().ok_or_else(missing)?;
    let authority = text(&row, "fns_authority_code")?;
    let data = if pg {
        "encode(c.payload_bytes,'hex')"
    } else {
        "c.payload_bytes"
    };
    let sql = format!(
        "SELECT a.id,a.filename,a.blob_ref,{data} AS bytes FROM doc_archive_artifact a JOIN custody_blob c ON c.org_id=a.org_id AND c.blob_ref=a.blob_ref WHERE a.org_id=$1 AND a.manifest_id=$2 ORDER BY a.filename"
    );
    let mut files = Vec::new();
    let mut references = Vec::new();
    let mut submitted = Vec::new();
    let mut form = String::new();
    for item in &request.items {
        let sealed = manifest(db, ctx, item.doc_id.as_str()).await?;
        let rows = db.rows(&sql, args(ctx, text(&sealed, "id")?)).await?;
        let mut pair = Vec::new();
        let artifact_id = rows
            .iter()
            .find(|r| r.get("filename").is_some_and(|s| s.ends_with(".xml")))
            .and_then(|r| r.get("id"))
            .ok_or_else(missing)?
            .clone();
        for r in rows {
            let bytes = hex::decode(text(&r, "bytes")?).map_err(invalid)?;
            let digest = Sha256::digest(&bytes);
            if format!("vault://sha256/{}", hex::encode(digest)) != text(&r, "blob_ref")? {
                return Err(invalid("archived file digest mismatch"));
            }
            pair.push(File {
                filename: text(&r, "filename")?.into(),
                bytes,
            });
        }
        let [mut sig, xml]: [File; 2] = pair
            .try_into()
            .map_err(|_| invalid("expected original and detached signature"))?;
        let basename = xml
            .filename
            .strip_suffix(".xml")
            .ok_or_else(|| invalid("missing sealed XML"))?;
        let prior=db.rows("SELECT submission_id FROM ru_tks_demand_archive_item WHERE org_id=$1 AND fns_authority_code=$2 AND artifact_sha256=$3 UNION SELECT i.submission_id FROM ru_tks_demand_item_submission i JOIN ru_tax_submission_outbox o ON o.org_id=i.org_id AND o.id=i.submission_id WHERE i.org_id=$1 AND o.fns_authority_code=$2 AND o.artifact_sha256=$4 ORDER BY 1 LIMIT 1",vec![ctx.org_id.as_str().into(),authority.into(),Param::Bytes(Sha256::digest(&xml.bytes).to_vec()),xml.sha().into()]).await?;
        if let Some(r) = prior.first() {
            references.push(
                json!({"itemCode":item.item_code,"previousSubmissionId":text(r,"submission_id")?}),
            );
            continue;
        }
        // A transport label for the unchanged detached bytes, derived from the sealed identity.
        let mut guid = [0; 16];
        guid.copy_from_slice(&Sha256::digest(artifact_id.as_bytes())[..16]);
        let guid = uuid::Builder::from_custom_bytes(guid).into_uuid();
        sig.filename = format!("{basename}_SGN_{guid}.sgn");
        form.push_str(&format!(r#"<ДокФорм ПорНомДок="{}" ТипФайл="1" ИдФайл="{}"><ИдФайлЭП>{}</ИдФайлЭП><КНД_Док>{}</КНД_Док></ДокФорм>"#,escape(&item.item_code),escape(basename),escape(&sig.filename),escape(&item.document_knd)));
        submitted
            .push(json!({"itemCode":item.item_code,"artifactId":artifact_id,"sha256":xml.sha()}));
        files.push((xml, sig));
    }
    if files.is_empty() && !references.is_empty() {
        return jcs(&json!({"aggregateId":demand,"previouslySubmitted":references}));
    }
    let sender = format!(
        r#"НаимОрг="{}" ИННЮЛ="{}" КПП="{}""#,
        escape(&request.sender.name),
        escape(&request.sender.inn),
        escape(&request.sender.kpp)
    );
    let (signer_kind, authority_document) = request.mandate_guid.map_or((3, String::new()), |id| {
        (4, format!(r#"<СвПред НаимДок="{id}"/>"#))
    });
    let elements = format!(
        r#"<СвОтпрДок><ОтпрЮЛ {sender}/></СвОтпрДок><СвПолДок><ОтпрНО КодНО="{}" НаимНО="{}"/></СвПолДок><СвНП><НПЮЛ {sender}/></СвНП><Подписант ПрПодп="{signer_kind}"><ФИО Фамилия="{}" Имя="{}"/>{authority_document}</Подписант><ДокПредстНО КолФайл="{}"><ИдФайлОсн>{}</ИдФайлОсн>{form}</ДокПредстНО>"#,
        escape(authority),
        escape(&request.authority_name),
        escape(&request.signer_surname),
        escape(&request.signer_name),
        files.len() * 2,
        escape(text(&row, "demand_number")?)
    );
    let inventory = Inventory {
        file_id: &request.file_id,
        date: BusinessDate::from_utc_ms(now).map_err(invalid)?,
        document_elements: &elements,
    };
    let attachments = files
        .iter()
        .map(|(xml, sig)| Attachment {
            filename: &xml.filename,
            original: &xml.bytes,
            detached_sig: Some(DetachedFile {
                filename: &sig.filename,
                bytes: &sig.bytes,
            }),
        })
        .collect::<Vec<_>>();
    let (validator, _schemas) = crate::upd_503_ukd_502::offline_validator()?;
    let bytes = build_container(&inventory, &attachments, &BTreeSet::new(), &validator)?;
    let id = aifina_core::TaxId::generate();
    let digest = hex::encode(Sha256::digest(&bytes));
    let signed_digest = hex::encode(aifina_crypto_gost::streebog_256(&bytes));
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).map_err(invalid)?;
    let mut inventory_sha = Sha256::new();
    std::io::copy(
        &mut archive
            .by_name(&format!("{}.xml", request.file_id))
            .map_err(invalid)?,
        &mut inventory_sha,
    )
    .map_err(invalid)?;
    let encoded = STANDARD.encode(&bytes);
    let meta = json!({"documentIds":request.items.iter().map(|i|&i.doc_id).collect::<Vec<_>>(),"preparedBy":ctx.actor_id,"mandateGuid":request.mandate_guid.map(|v|v.to_string()),"demandId":demand,"authorityCode":authority,"principalInn":request.sender.inn,"items":submitted,"inventorySha256":hex::encode(inventory_sha.finalize()),"packageB64":encoded});
    db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,'ru.tks.archive.prepared',$3,'SENT',$4,$4)",vec![id.as_str().into(),ctx.org_id.as_str().into(),jcs(&meta)?.into(),now.into()]).await?;
    jcs(
        &json!({"aggregateId":demand,"submissionId":id,"formKnd":"1184076","sha256":digest,"digestToSign":signed_digest,"packageB64":encoded,"previouslySubmitted":references}),
    )
}
