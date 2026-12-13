//! Assemble the inventory from the selected sealed artifacts in the demand's tenant.
use super::*;
use crate::engines::on_docnpno_503_knd1184076::{
    Attachment, DetachedFile, Inventory, MAX_PACKAGE_BYTES, build_container_with_limit,
};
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

// Imported, sealed RGB originals carry page geometry in the immutable manifest.
// Never accept page offsets, pixel bytes or custody references from the caller.
#[derive(Deserialize)]
struct Page {
    width: u32,
    height: u32,
    dpi: u16,
}

fn scan_files(
    sealed: &Row,
    source: &File,
    item: &Item,
    form: &mut String,
    files: &mut Vec<File>,
) -> Result<(), ProblemDetails> {
    use aifina_render::art93_scan_normalizer::{GrayPage, MAX_VOLUME_BYTES, split_volumes};
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Scan {
        pages: Vec<Page>,
        artifacts: Vec<Source>,
    }
    #[derive(Deserialize)]
    struct Source {
        filename: String,
        sha256: String,
    }
    let scan: Scan = serde_json::from_str(text(sealed, "manifest_jcs")?).map_err(invalid)?;
    if !matches!(scan.artifacts.as_slice(), [f] if f.filename==source.filename && f.sha256==source.sha())
    {
        return Err(invalid("scan does not match the sealed manifest"));
    }
    let mut raw = source.bytes.as_slice();
    let mut pages = Vec::new();
    for p in scan.pages {
        let n = usize::try_from(u64::from(p.width) * u64::from(p.height)).map_err(invalid)?;
        let (rgb, tail) = n
            .checked_mul(3)
            .and_then(|len| raw.split_at_checked(len))
            .ok_or_else(|| invalid("truncated scan"))?;
        pages.push(GrayPage::from_rgb(
            p.width,
            p.height,
            p.dpi,
            rgb.as_chunks::<3>().0,
        )?);
        raw = tail;
    }
    if !raw.is_empty() {
        return Err(invalid("trailing scan data"));
    }
    form.push_str(&format!(
        r#"<ДокСкан КодДок="{}" ПорНомДок="{}" НаимДок="{}">"#,
        escape(&item.document_knd),
        escape(&item.item_code),
        escape(&source.filename)
    ));
    for v in split_volumes(&pages, MAX_VOLUME_BYTES)? {
        let filename = format!(
            "{}_{}.pdf",
            source.filename.trim_end_matches(".rgb"),
            v.name
        );
        form.push_str(&format!("<ИмяФайл>{}</ИмяФайл>", escape(&filename)));
        files.push(File {
            filename,
            bytes: v.bytes,
            digest: v.sha256,
        });
    }
    form.push_str("</ДокСкан>");
    Ok(())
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
    let row=db.rows("SELECT CAST(org.settings AS TEXT) AS settings,d.demand_number,COALESCE(d.fns_authority_code,o.fns_authority_code) AS fns_authority_code FROM ru_tks_demand d JOIN core_organization org ON org.id=d.org_id JOIN ru_tks_docflow f ON f.org_id=d.org_id AND f.id=d.docflow_id LEFT JOIN ru_tax_submission_outbox o ON o.org_id=f.org_id AND o.id=f.submission_id WHERE d.org_id=$1 AND d.id=$2 AND d.article IN ('93','93.1')",args(ctx,demand)).await?.pop().ok_or_else(missing)?;
    let authority = text(&row, "fns_authority_code")?;
    let settings: Value = serde_json::from_str(text(&row, "settings")?).map_err(invalid)?;
    let limit = settings
        .get("archivePackageMaxBytes")
        .map(|n| n.as_u64().ok_or_else(|| invalid("invalid package cap")))
        .transpose()?
        .unwrap_or(MAX_PACKAGE_BYTES);
    let (data, hash, manifest_hash) = if pg {
        (
            "encode(c.payload_bytes,'hex')",
            "encode(a.artifact_sha256,'hex')",
            "encode(m.manifest_blake3,'hex')",
        )
    } else {
        (
            "c.payload_bytes",
            "hex(a.artifact_sha256)",
            "hex(m.manifest_blake3)",
        )
    };
    let sql = format!(
        "SELECT a.id,a.filename,a.blob_ref,{data} AS bytes,{hash} AS digest,{manifest_hash} AS sealed
         FROM doc_archive_artifact a JOIN custody_blob c ON c.org_id=a.org_id AND c.blob_ref=a.blob_ref
         JOIN doc_archive_manifest m ON m.org_id=a.org_id AND m.id=a.manifest_id
         WHERE a.org_id=$1 AND a.manifest_id=$2 ORDER BY a.filename"
    );
    let mut files = Vec::new();
    let mut scans = Vec::new();
    let mut scan_form = String::new();
    let mut references = Vec::new();
    let mut submitted = Vec::new();
    let mut form = String::new();
    let mut codes = BTreeSet::new();
    for item in &request.items {
        if item.item_code.trim().is_empty() || !codes.insert(&item.item_code) {
            return Err(invalid("missing or duplicate demand item"));
        }
        let sealed = manifest(db, ctx, item.doc_id.as_str()).await?;
        let rows = db.rows(&sql, args(ctx, text(&sealed, "id")?)).await?;
        let expected = manifest_blake3(text(&sealed, "manifest_jcs")?.as_bytes())?;
        if hex::decode(text(rows.first().ok_or_else(missing)?, "sealed")?).map_err(invalid)?
            != expected
        {
            return Err(invalid("archived manifest digest mismatch"));
        }
        let mut pair = Vec::new();
        let artifact_id = rows
            .iter()
            .find(|r| {
                r.get("filename")
                    .is_some_and(|s| s.ends_with(".xml") || s.ends_with(".rgb"))
            })
            .and_then(|r| r.get("id"))
            .ok_or_else(missing)?
            .clone();
        for r in rows {
            let bytes = hex::decode(text(&r, "bytes")?).map_err(invalid)?;
            let file = File::from_bytes(text(&r, "filename")?.into(), bytes);
            if format!("vault://sha256/{}", file.sha()) != text(&r, "blob_ref")?
                || hex::decode(text(&r, "digest")?).map_err(invalid)? != file.digest
            {
                return Err(invalid("archived file digest mismatch"));
            }
            pair.push(file);
        }
        let source = pair.last().ok_or_else(missing)?;
        let prior=db.rows("SELECT submission_id FROM ru_tks_demand_archive_item WHERE org_id=$1 AND fns_authority_code=$2 AND artifact_sha256=$3 UNION SELECT i.submission_id FROM ru_tks_demand_item_submission i JOIN ru_tax_submission_outbox o ON o.org_id=i.org_id AND o.id=i.submission_id WHERE i.org_id=$1 AND o.fns_authority_code=$2 AND o.artifact_sha256=$4 ORDER BY 1 LIMIT 1",vec![ctx.org_id.as_str().into(),authority.into(),Param::Bytes(source.digest.to_vec()),source.sha().into()]).await?;
        if let Some(r) = prior.first() {
            references.push(
                json!({"itemCode":item.item_code,"previousSubmissionId":text(r,"submission_id")?}),
            );
            continue;
        }
        submitted.push(
            json!({"itemCode":item.item_code,"artifactId":artifact_id,"sha256":source.sha()}),
        );
        if pair.len() == 1 && source.filename.ends_with(".rgb") {
            scan_files(&sealed, source, item, &mut scan_form, &mut scans)?;
            continue;
        }
        let [mut sig, xml]: [File; 2] = pair
            .try_into()
            .map_err(|_| invalid("expected original and detached signature"))?;
        let basename = xml
            .filename
            .strip_suffix(".xml")
            .ok_or_else(|| invalid("missing sealed XML"))?;
        if sig.filename != format!("{basename}.sig") {
            return Err(invalid("unrelated detached signature"));
        }
        // A transport label for the unchanged detached bytes, derived from the sealed identity.
        let mut guid = [0; 16];
        guid.copy_from_slice(&Sha256::digest(artifact_id.as_bytes())[..16]);
        let guid = uuid::Builder::from_custom_bytes(guid).into_uuid();
        sig.filename = format!("{basename}_SGN_{guid}.sgn");
        form.push_str(&format!(r#"<ДокФорм ПорНомДок="{}" ТипФайл="1" ИдФайл="{}"><ИдФайлЭП>{}</ИдФайлЭП><КНД_Док>{}</КНД_Док></ДокФорм>"#,escape(&item.item_code),escape(basename),escape(&sig.filename),escape(&item.document_knd)));
        files.push((xml, sig));
    }
    if submitted.is_empty() && !references.is_empty() {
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
        r#"<СвОтпрДок><ОтпрЮЛ {sender}/></СвОтпрДок><СвПолДок><ОтпрНО КодНО="{}" НаимНО="{}"/></СвПолДок><СвНП><НПЮЛ {sender}/></СвНП><Подписант ПрПодп="{signer_kind}"><ФИО Фамилия="{}" Имя="{}"/>{authority_document}</Подписант><ДокПредстНО КолФайл="{}"><ИдФайлОсн>{}</ИдФайлОсн>{form}{scan_form}</ДокПредстНО>"#,
        escape(authority),
        escape(&request.authority_name),
        escape(&request.signer_surname),
        escape(&request.signer_name),
        files.len() * 2 + scans.len(),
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
        .chain(scans.iter().map(|pdf| Attachment {
            filename: &pdf.filename,
            original: &pdf.bytes,
            detached_sig: None,
        }))
        .collect::<Vec<_>>();
    let (validator, _schemas) = crate::engines::upd_503_ukd_502::offline_validator()?;
    let bytes = build_container_with_limit(
        &inventory,
        &attachments,
        &BTreeSet::new(),
        &validator,
        limit,
    )?;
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
    db.execute(
        INSERT_OUTBOX,
        vec![
            id.as_str().into(),
            ctx.org_id.as_str().into(),
            "ru.tks.archive.prepared".into(),
            jcs(&meta)?.into(),
            "SENT".into(),
            now.into(),
            now.into(),
        ],
    )
    .await?;
    jcs(
        &json!({"aggregateId":demand,"submissionId":id,"formKnd":"1184076","sha256":digest,"digestToSign":signed_digest,"packageB64":encoded,"previouslySubmitted":references}),
    )
}
