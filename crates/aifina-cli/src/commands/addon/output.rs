use super::*;
use aifina_render::{
    DocKind, PdfaProfile, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle, TypstWorkerPool,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use std::io::Write;

fn write(root: &Path, name: &str, data: &[u8]) -> Result<String> {
    let dir = root.join("dist");
    fs::create_dir_all(&dir).map_err(invalid)?;
    if dir.is_symlink() {
        return Err(invalid("Expected a local dist directory"));
    }
    let path = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(invalid)?;
    tmp.write_all(data).map_err(invalid)?;
    tmp.persist(&path).map_err(invalid)?;
    Ok(path.display().to_string())
}

pub(super) fn pack(root: &Path, mut files: Files, ast: &Value, report: &Value) -> Result<Value> {
    files.insert(
        "release-compatibility.json",
        jcs(&json!({
            "moduleKey":ast["moduleKey"],"version":ast["version"],
            "irVersion":"2.0","uiSchemaVersion":"UiSchemaV2",
            "wasiWorld":aifina_studio::CANONICAL_POSTING_HOOK_WORLD,
            "target":"wasm32-wasip2","tables":report["tables"]
        }))?,
    );
    let files: BTreeMap<_, _> = files
        .into_iter()
        .map(|(k, v)| (k, STANDARD.encode(v)))
        .collect();
    let payload = json!({"format":"afpkg.v1","files":files});
    let mut seed = [0; 32];
    let local = match std::env::var("AIFINA_ADDON_SIGNING_KEY") {
        Ok(encoded) => {
            hex::decode_to_slice(encoded, &mut seed).map_err(invalid)?;
            false
        }
        Err(std::env::VarError::NotPresent) => {
            getrandom::fill(&mut seed).map_err(invalid)?;
            true
        }
        Err(e) => return Err(invalid(e)),
    };
    let key = SigningKey::from_bytes(&seed);
    let signature = key.sign(&jcs(&payload)?);
    let public = STANDARD.encode(key.verifying_key().as_bytes());
    let bytes = jcs(
        &json!({"payload":payload,"publicKey":public,"signatureEd25519":STANDARD.encode(signature.to_bytes())}),
    )?;
    let path = write(root, &format!("{}.afpkg", sha256_hex(&bytes)), &bytes)?;
    Ok(json!({"package":path,"publicKey":public,"ephemeralKey":local}))
}

// SQLite's rollback journal copies touched pages only. Keep the fixture baseline
// immutable across previews and discard the overlay even if rendering fails.
pub(super) fn render(files: &Files) -> Result<Vec<u8>> {
    let fixture = parse(std::str::from_utf8(&files["fixture.json"]).map_err(invalid)?)?;
    let mut db = rusqlite::Connection::open_in_memory().map_err(invalid)?;
    db.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))
    .map_err(invalid)?;
    db.execute_batch(
        "CREATE TABLE preview(doc TEXT PRIMARY KEY, body TEXT NOT NULL, revision BLOB) STRICT",
    )
    .map_err(invalid)?;
    let id = fixture["documentId"]
        .as_str()
        .ok_or_else(|| invalid("documentId"))?;
    db.execute(
        "INSERT INTO preview VALUES(?1,?2,NULL)",
        [
            id,
            &crate::canonicalize_jcs_string(&fixture).map_err(invalid)?,
        ],
    )
    .map_err(invalid)?;
    let tx = db.savepoint().map_err(invalid)?;
    let input: String = tx
        .query_row(
            "UPDATE preview SET revision=?2 WHERE doc=?1 RETURNING json_object(
            'title',json_extract(CAST(revision AS TEXT),'$.title'),
            'destination',json_extract(body,'$.destination'),
            'minor',json_extract(body,'$.total.minor'),
            'currency',json_extract(body,'$.total.currency'))",
            rusqlite::params![id, files[IR]],
            |r| r.get(0),
        )
        .map_err(invalid)?;
    let pdf = TypstWorkerPool::new(Default::default())
        .map_err(invalid)?
        .compile_pdfa(RenderTypstPdfaRequest {
            doc_id: id.into(),
            revision: 1,
            doc_kind: DocKind::InvoiceToPay,
            stamp_mode: StampMode::None,
            profile: PdfaProfile::Pdfa2uArchival,
            template_bundle: TypstTemplateBundle {
                main_typ: std::str::from_utf8(&files[TEMPLATE])
                    .map_err(invalid)?
                    .into(),
                virtual_files: Default::default(),
                custom_fonts: None,
            },
            inputs_jcs: jcs(&parse(&input)?)?,
            embedded_xml_win1251: None,
        })
        .map_err(invalid)?;
    Ok(pdf.pdf_bytes)
}

pub(super) fn artifact(root: &Path, pdf: Vec<u8>, persist: bool) -> Result<Value> {
    if persist {
        Ok(write(root, "preview.pdf", &pdf)?.into())
    } else {
        Ok(json!({"mimeType":"application/pdf","data":STANDARD.encode(pdf)}))
    }
}
