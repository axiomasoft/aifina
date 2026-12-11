//! Bounded ATCP data archive intake and manifest integrity checks.
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use aifina_xml_xsd::{XmlXsdError, ZipGuardPolicy, stream_zip_reader};
use quick_xml::{Reader, events::Event};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

/// Digest-checked bytes awaiting external TUF authorization and detached signature verification.
pub struct PackArchive {
    /// Canonical, byte-exact signed manifest.
    pub manifest: Vec<u8>,
    /// Detached signature as stored in the container.
    pub signature: Vec<u8>,
    /// Only listed, digest-checked data files.
    pub files: BTreeMap<String, Vec<u8>>,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(rename = "contentPackVersion")]
    version: u32,
    files: Vec<File>,
}
#[derive(Deserialize)]
struct File {
    path: String,
    sha256: String,
    #[serde(alias = "bytes")]
    size_bytes: u64,
}

fn violation(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.atcp_p9_violation", detail.to_string()).with_status(422)
}

fn json(bytes: &[u8]) -> Result<Value, ProblemDetails> {
    let value: Value = serde_json::from_slice(bytes).map_err(violation)?;
    fn depth(v: &Value, d: u8) -> bool {
        match v {
            Value::Object(o) => d < 24 && o.values().all(|v| depth(v, d + 1)),
            Value::Array(a) => d < 24 && a.iter().all(|v| depth(v, d + 1)),
            _ => true,
        }
    }
    if !depth(&value, 0) {
        return Err(violation("JSON nesting exceeds 24"));
    }
    scan_json_strict(bytes).map_err(violation)?;
    Ok(value)
}

fn schema(bytes: &[u8]) -> Result<(), ProblemDetails> {
    let xml = std::str::from_utf8(bytes).map_err(violation)?;
    if xml.contains("<!ENTITY") {
        return Err(violation("forbidden entity declaration"));
    }
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event().map_err(violation)? {
            Event::DocType(_) | Event::PI(_) => return Err(violation("forbidden XML declaration")),
            Event::Start(e) | Event::Empty(e) => {
                if e.name().as_ref().starts_with(b"xsl:") {
                    return Err(violation("stylesheet instruction"));
                }
                for attr in e.attributes() {
                    let a = attr.map_err(violation)?;
                    let value = a
                        .decoded_and_normalized_value(
                            quick_xml::XmlVersion::Explicit1_0,
                            reader.decoder(),
                        )
                        .map_err(violation)?;
                    if value == "http://www.w3.org/1999/XSL/Transform"
                        || a.key.local_name().as_ref() == b"schemaLocation"
                            && value.split_whitespace().any(|s| {
                                s.contains(':')
                                    || s.starts_with('/')
                                    || s.contains("..")
                                    || s.contains('\\')
                            })
                    {
                        return Err(violation("external schema reference"));
                    }
                }
            }
            Event::Eof => return Ok(()),
            _ => (),
        }
    }
}

/// Read the archive once, counting actual decompressed bytes, then bind every file to the manifest.
pub fn read_pack(bytes: &[u8]) -> Result<PackArchive, ProblemDetails> {
    let len = u64::try_from(bytes.len()).map_err(violation)?;
    if len > 16 * 1024 * 1024 {
        return Err(violation("compressed size"));
    }
    let policy = ZipGuardPolicy {
        max_entries: 2048,
        max_unpacked_bytes: 64 << 20,
        max_single_entry_bytes: 64 << 20,
        ..ZipGuardPolicy::default()
    };
    let mut files = BTreeMap::new();
    let mut names = BTreeSet::new();
    let summary = stream_zip_reader(Cursor::new(bytes), len, &policy, |meta, reader| {
        let name = meta.name.to_ascii_lowercase();
        let err = |s: &str| XmlXsdError::ZipBombOrPathTraversal(s.into());
        if !names.insert(name.clone())
            || name
                .split('/')
                .any(|p| p == "tuf" || p.starts_with('.') || p.is_empty())
            || name.split(['/', '.']).any(|s| {
                matches!(
                    s,
                    "wasm"
                        | "cwasm"
                        | "js"
                        | "mjs"
                        | "lua"
                        | "py"
                        | "sh"
                        | "dll"
                        | "exe"
                        | "so"
                        | "dylib"
                )
            })
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        {
            return Err(err("invalid or duplicate pack path"));
        }
        let ext = name.rsplit('.').next().unwrap_or("");
        if !(matches!(ext, "json" | "xsd" | "typ" | "ttf" | "otf")
            || meta.name == "manifest.jcs.sig")
        {
            return Err(err("unsupported pack file type"));
        }
        let mut data = Vec::new();
        reader
            .read_to_end(&mut data)
            .map_err(|e| err(&e.to_string()))?;
        match ext {
            "json" => {
                json(&data).map_err(|e| err(&e.detail))?;
            }
            "xsd" => schema(&data).map_err(|e| err(&e.detail))?,
            "typ"
                if std::str::from_utf8(&data)
                    .map_err(|e| err(&e.to_string()))?
                    .contains("@preview/") =>
            {
                return Err(err("external template package"));
            }
            _ => (),
        }
        files.insert(meta.name.clone(), data);
        Ok(())
    })
    .map_err(violation)?;
    if summary.entries.iter().any(|e| e.is_dir) {
        return Err(violation("unlisted directory entry"));
    }
    let manifest = files
        .remove("manifest.jcs.json")
        .ok_or_else(|| violation("missing manifest"))?;
    let signature = files
        .remove("manifest.jcs.sig")
        .ok_or_else(|| violation("missing signature"))?;
    let value = json(&manifest)?;
    if canonicalize_jcs_bytes(&value).map_err(violation)? != manifest {
        return Err(violation("noncanonical manifest"));
    }
    let parsed: Manifest = serde_json::from_value(value).map_err(violation)?;
    if parsed.version != 2 || parsed.files.len() != files.len() || files.is_empty() {
        return Err(violation("incorrect manifest inventory"));
    }
    let mut listed = BTreeSet::new();
    for file in parsed.files {
        let data = files
            .get(&file.path)
            .ok_or_else(|| violation("missing file"))?;
        if !listed.insert(file.path)
            || Some(file.size_bytes) != u64::try_from(data.len()).ok()
            || hex::encode(Sha256::digest(data)) != file.sha256
        {
            return Err(violation("file integrity mismatch"));
        }
    }
    Ok(PackArchive {
        manifest,
        signature,
        files,
    })
}

/// Base64-decoded pack bytes with their checked archive and optional component.
pub struct DecodedPack {
    /// Original container bytes.
    pub bytes: Vec<u8>,
    /// Digest-checked archive read from `bytes`.
    pub archive: PackArchive,
    /// Independently delivered WASM component, if any.
    pub module: Option<Vec<u8>>,
}

/// Resolve a transport-encoded archive and independently delivered component.
pub fn decode_archive(encoded: &str, module: Option<&str>) -> Result<DecodedPack, ProblemDetails> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    fn decode(encoded: &str) -> Result<Vec<u8>, ProblemDetails> {
        if encoded.len() > ((16_usize << 20).div_ceil(3) * 4) {
            return Err(violation("compressed size"));
        }
        STANDARD.decode(encoded).map_err(violation)
    }
    let bytes = decode(encoded)?;
    let archive = read_pack(&bytes)?;
    Ok(DecodedPack {
        bytes,
        archive,
        module: module.map(decode).transpose()?,
    })
}

/// Validate against the signed pack's XSD in an isolated worker process.
pub fn validate_schema(name: &str, schema: &str, xml: &[u8]) -> Result<(), ProblemDetails> {
    let worker = aifina_parser_sandbox::resolve_parser_worker_binary().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.parser.worker_unavailable",
            "XML validation worker unavailable",
        )
        .with_status(503)
    })?;
    let report = aifina_parser_sandbox::SandboxedParserHost::new(worker, None)
        .validate_xml_inline_xsd(xml, name, schema)?;
    if report.valid {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.tax.xsd_validation_failed",
            "return does not satisfy the signed schema",
        )
        .with_status(422))
    }
}
