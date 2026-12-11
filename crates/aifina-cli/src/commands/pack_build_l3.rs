//! Level-3 pre-TUF release checks: WIT semver, Typst fixture build, libxml2 XSD, and 64-chunk CAS.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::ATCP_V2_SCHEMA_VERSION;
use aifina_reghub::application::pack_cas::{CHUNKED_DICT_SHARDS, PackCasStore};
use aifina_render::{
    DocKind, PdfaProfile, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle, compile_pdfa,
};
use aifina_tax::domain::pack::Manifest;
use aifina_xml_xsd::libxml2_ffi::validate_xml_against_xsd_libxml2;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{err422, problem};

pub(super) fn check_wit_semver_compat(
    repo_root: &Path,
    pack_dir: &Path,
) -> Result<usize, ProblemDetails> {
    let mut checked = 0;
    let mut baseline_versions: BTreeMap<String, semver::Version> = BTreeMap::new();
    let contracts_wit = repo_root.join("contracts/wit");
    if contracts_wit.is_dir() {
        for entry in fs::read_dir(&contracts_wit)
            .map_err(|e| err422("aifina.pack.wit_read_error", e.to_string()))?
        {
            let path = entry
                .map_err(|e| err422("aifina.pack.wit_read_error", e.to_string()))?
                .path();
            if path.extension().is_some_and(|e| e == "wit") {
                let mut resolve = wit_parser::Resolve::default();
                resolve
                    .push_file(&path)
                    .map_err(|e| err422("aifina.pack.wit_parse_error", e.to_string()))?;
                for (_, pkg) in resolve.packages.iter() {
                    if let Some(ver) = &pkg.name.version {
                        baseline_versions.insert(
                            format!("{}:{}", pkg.name.namespace, pkg.name.name),
                            ver.clone(),
                        );
                    }
                }
                checked += 1;
            }
        }
    }

    let pack_wit = pack_dir.join("wit");
    if pack_wit.is_dir() {
        for entry in fs::read_dir(&pack_wit)
            .map_err(|e| err422("aifina.pack.wit_read_error", e.to_string()))?
        {
            let path = entry
                .map_err(|e| err422("aifina.pack.wit_read_error", e.to_string()))?
                .path();
            if path.extension().is_some_and(|e| e == "wit") {
                let mut resolve = wit_parser::Resolve::default();
                resolve
                    .push_file(&path)
                    .map_err(|e| err422("aifina.pack.wit_parse_error", e.to_string()))?;
                for (_, pkg) in resolve.packages.iter() {
                    let key = format!("{}:{}", pkg.name.namespace, pkg.name.name);
                    if let (Some(base), Some(ver)) =
                        (baseline_versions.get(&key), &pkg.name.version)
                    {
                        let compat = if base.major > 0 {
                            ver.major == base.major && ver >= base
                        } else {
                            ver.major == 0 && ver.minor == base.minor && ver >= base
                        };
                        if !compat {
                            return Err(err422(
                                "aifina.pack.wit_semver_incompatible",
                                format!("{key}: pack {ver} incompatible with host {base}"),
                            ));
                        }
                    }
                }
                checked += 1;
            }
        }
    }
    Ok(checked)
}

pub(super) fn check_typst_fixtures(
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<usize, ProblemDetails> {
    let mut virtual_files = BTreeMap::new();
    let mut targets = Vec::new();
    for (path, bytes) in files {
        if path.ends_with(".typ") {
            let text = std::str::from_utf8(bytes)
                .map_err(|e| err422("aifina.pack.invalid_typst_utf8", format!("{path}: {e}")))?;
            if let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) {
                virtual_files.insert(name.to_owned(), bytes.clone());
            }
            if path.contains("bfo_") || path.ends_with("act.typ") || path.ends_with("invoice.typ") {
                targets.push((path.clone(), text.to_owned()));
            }
        }
    }
    let inputs = br#"{"lines":{"1600":["7","0","0"]},"name":"Fixture","year":"2026"}"#.to_vec();
    for (path, main_typ) in &targets {
        compile_pdfa(&RenderTypstPdfaRequest {
            doc_id: "doc_01J00000000000000000000001".into(),
            revision: 1,
            doc_kind: DocKind::Bfo,
            stamp_mode: StampMode::None,
            profile: PdfaProfile::Pdfa2uArchival,
            embedded_xml_win1251: None,
            inputs_jcs: inputs.clone(),
            template_bundle: TypstTemplateBundle {
                main_typ: main_typ.clone(),
                virtual_files: virtual_files.clone(),
                custom_fonts: None,
            },
        })
        .map_err(|e| err422("aifina.pack.typst_compile_failed", format!("{path}: {e}")))?;
    }
    Ok(targets.len())
}

pub(super) fn check_xsd_schemas(
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<usize, ProblemDetails> {
    let mut count = 0;
    for (path, bytes) in files {
        if path.ends_with(".xsd") {
            validate_xml_against_xsd_libxml2(b"<root/>", bytes)
                .map_err(|e| err422("aifina.pack.invalid_xsd", format!("{path}: {e}")))?;
            count += 1;
        }
    }
    Ok(count)
}

pub(super) fn emit_cas_manifest(
    manifest: &Manifest,
    files: &BTreeMap<String, Vec<u8>>,
    out_dir: Option<&Path>,
) -> Result<Value, ProblemDetails> {
    let temp = tempfile::tempdir()
        .map_err(|e| problem(500, "aifina.cli.io_error", e.to_string(), "Check tmpdir."))?;
    let cas_root = out_dir.unwrap_or_else(|| temp.path());
    let cas =
        PackCasStore::new(cas_root).map_err(|e| err422("aifina.pack.cas_error", e.to_string()))?;

    let mut dict_entries = BTreeMap::new();
    let mut file_blobs = BTreeMap::new();
    for (path, bytes) in files {
        let blob = cas
            .put_blob(bytes)
            .map_err(|e| err422("aifina.pack.cas_error", e.to_string()))?;
        file_blobs.insert(path.clone(), blob);
        if path.ends_with(".json")
            && let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(bytes)
        {
            for (k, v) in map {
                let canon = aifina_core::canonicalize_jcs_string(&v)
                    .map_err(|e| err422("aifina.pack.jcs_error", e.to_string()))?;
                dict_entries.insert(format!("{path}#{k}"), canon);
            }
        }
    }

    let dict_index = cas
        .store_chunked_dictionary("pack_catalog", &dict_entries)
        .map_err(|e| err422("aifina.pack.cas_error", e.to_string()))?;

    let cas_manifest = json!({
        "schemaVersion": ATCP_V2_SCHEMA_VERSION,
        "packId": manifest.pack_id,
        "version": manifest.version.to_string(),
        "jurisdiction": manifest.jurisdiction,
        "chunkCount": CHUNKED_DICT_SHARDS,
        "dictionaryIndex": dict_index,
        "fileBlobs": file_blobs,
    });
    let manifest_bytes = canonicalize_jcs_bytes(&cas_manifest)
        .map_err(|e| err422("aifina.pack.jcs_error", e.to_string()))?;
    let manifest_sha256 = hex::encode(Sha256::digest(&manifest_bytes));
    if let Some(dir) = out_dir {
        fs::write(dir.join("cas_manifest.jcs.json"), &manifest_bytes)
            .map_err(|e| problem(500, "aifina.cli.io_error", e.to_string(), "Check --out."))?;
    }
    Ok(json!({
        "schemaVersion": ATCP_V2_SCHEMA_VERSION,
        "chunkCount": dict_index.chunk_count,
        "dictionaryEntries": dict_entries.len(),
        "blobCount": files.len(),
        "casManifestSha256": manifest_sha256,
    }))
}
