//! Hermetic in-memory `typst::World` implementation (`ADR-007`).
//!
//! Security & determinism invariants:
//! - `ignore_system_fonts = true`: NEVER scans host OS font directories.
//! - Network, host FS, and `@preview/*` / external packages are unconditionally rejected with
//!   `FileError::AccessDenied`.
//! - Canonical RFC 8785 JCS request payload is exposed at virtual path `/__data/request.json`
//!   so templates read `json("/__data/request.json")`.
//! - Under [`DataInjectionMode::StrictJsonVirtualFile`], `sys.inputs` is empty and floating-point
//!   JSON numbers are rejected fail-closed.
//! - Document date (`today`) is deterministic (derived from request seed, never wall-clock time).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::Value as JsonValue;
use typst::diag::{FileError, FileResult};
use typst::foundations::{Array, Bytes, Datetime, Dict, Value as TypstValue};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};

use crate::RenderError;

/// Canonical virtual file path for request data consumed via `json("/__data/request.json")`.
pub const REQUEST_DATA_VIRTUAL_PATH: &str = "/__data/request.json";

/// Reserved virtual directory prefix that caller bundles may never overwrite.
const RESERVED_DATA_PREFIX: &str = "/__data/";

/// Controls how request JSON is exposed inside [`AifinaTypstWorld`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataInjectionMode {
    /// Hardened mode: data is injected strictly via `json("/__data/request.json")`,
    /// `sys.inputs` is empty, and floating-point JSON numbers are rejected.
    StrictJsonVirtualFile,
    /// Legacy compatibility mode: exposes `/__data/request.json` and populates `sys.inputs`.
    LegacyCompatInputs,
}

/// In-memory font payload (`TTF` / `OTF` / `TTC` bytes) loaded from `.atcp` or embedded assets.
#[derive(Debug, Clone)]
pub struct FontBlob {
    /// Human-readable font asset name.
    pub name: String,
    /// Raw OpenType/TrueType font bytes.
    pub bytes: Vec<u8>,
}

struct PrewarmedFonts {
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
}

static DEFAULT_FONT_PACK: OnceLock<PrewarmedFonts> = OnceLock::new();

fn build_font_pack(blobs: &[FontBlob]) -> PrewarmedFonts {
    let mut fonts = Vec::new();
    for blob in blobs {
        let bytes = Bytes::new(blob.bytes.clone());
        fonts.extend(Font::iter(bytes));
    }
    let book = FontBook::from_fonts(&fonts);
    PrewarmedFonts {
        book: LazyHash::new(book),
        fonts,
    }
}

/// Returns the pre-warmed in-memory Cyrillic Liberation font pack (`ignore_system_fonts = true`).
#[must_use]
pub fn default_cyrillic_fonts() -> Vec<FontBlob> {
    vec![
        FontBlob {
            name: "LiberationSans-Regular.ttf".to_owned(),
            bytes: include_bytes!("../assets/fonts/LiberationSans-Regular.ttf").to_vec(),
        },
        FontBlob {
            name: "LiberationSans-Bold.ttf".to_owned(),
            bytes: include_bytes!("../assets/fonts/LiberationSans-Bold.ttf").to_vec(),
        },
        FontBlob {
            name: "LiberationSerif-Regular.ttf".to_owned(),
            bytes: include_bytes!("../assets/fonts/LiberationSerif-Regular.ttf").to_vec(),
        },
        FontBlob {
            name: "LiberationMono-Regular.ttf".to_owned(),
            bytes: include_bytes!("../assets/fonts/LiberationMono-Regular.ttf").to_vec(),
        },
    ]
}

fn default_prewarmed_fonts() -> &'static PrewarmedFonts {
    DEFAULT_FONT_PACK.get_or_init(|| build_font_pack(&default_cyrillic_fonts()))
}

enum FontStorage {
    DefaultStatic(&'static PrewarmedFonts),
    Custom(PrewarmedFonts),
}

impl FontStorage {
    fn book(&self) -> &LazyHash<FontBook> {
        match self {
            Self::DefaultStatic(pack) => &pack.book,
            Self::Custom(pack) => &pack.book,
        }
    }

    fn font(&self, index: usize) -> Option<Font> {
        match self {
            Self::DefaultStatic(pack) => pack.fonts.get(index).cloned(),
            Self::Custom(pack) => pack.fonts.get(index).cloned(),
        }
    }
}

/// Hermetic, deterministic in-memory `typst::World`.
pub struct AifinaTypstWorld {
    /// Enforces zero OS font discovery (`ADR-007`).
    pub ignore_system_fonts: bool,
    library: LazyHash<Library>,
    fonts: FontStorage,
    main_id: FileId,
    sources: BTreeMap<String, Source>,
    files: BTreeMap<String, Bytes>,
    deterministic_today: Datetime,
}

impl AifinaTypstWorld {
    /// Constructs an isolated `AifinaTypstWorld` with virtual files, `/__data/request.json`,
    /// `sys.inputs`, deterministic date, and optional custom `.atcp` font blobs.
    pub fn new(
        main_source_utf8: &str,
        virtual_files: &BTreeMap<String, Vec<u8>>,
        inputs_jcs: &[u8],
        custom_fonts: Option<&[FontBlob]>,
        deterministic_today: Datetime,
    ) -> Result<Self, RenderError> {
        Self::with_mode(
            main_source_utf8,
            virtual_files,
            inputs_jcs,
            custom_fonts,
            deterministic_today,
            DataInjectionMode::LegacyCompatInputs,
        )
    }

    /// Constructs a hardened `AifinaTypstWorld` where request data is injected **strictly**
    /// via `json("/__data/request.json")` with empty `sys.inputs` and zero float JSON values.
    pub fn new_strict(
        main_source_utf8: &str,
        virtual_files: &BTreeMap<String, Vec<u8>>,
        inputs_jcs: &[u8],
        custom_fonts: Option<&[FontBlob]>,
        deterministic_today: Datetime,
    ) -> Result<Self, RenderError> {
        Self::with_mode(
            main_source_utf8,
            virtual_files,
            inputs_jcs,
            custom_fonts,
            deterministic_today,
            DataInjectionMode::StrictJsonVirtualFile,
        )
    }

    /// Constructs an isolated `AifinaTypstWorld` with an explicit [`DataInjectionMode`].
    pub fn with_mode(
        main_source_utf8: &str,
        virtual_files: &BTreeMap<String, Vec<u8>>,
        inputs_jcs: &[u8],
        custom_fonts: Option<&[FontBlob]>,
        deterministic_today: Datetime,
        mode: DataInjectionMode,
    ) -> Result<Self, RenderError> {
        let (canonical_request_bytes, parsed_root) =
            parse_and_validate_request_jcs(inputs_jcs, mode)?;
        let dict = match mode {
            DataInjectionMode::StrictJsonVirtualFile => Dict::new(),
            DataInjectionMode::LegacyCompatInputs => json_object_to_typst_dict(parsed_root)?,
        };
        let library = Library::builder().with_inputs(dict).build();

        let main_vpath = VirtualPath::new("main.typ").map_err(|err| {
            RenderError::SandboxAccessDenied(format!("invalid main vpath: {err}"))
        })?;
        let main_id = RootedPath::new(VirtualRoot::Project, main_vpath).intern();
        let main_source = Source::new(main_id, main_source_utf8.to_owned());

        let mut sources = BTreeMap::new();
        sources.insert("/main.typ".to_owned(), main_source);

        let mut files = BTreeMap::new();
        files.insert(
            "/main.typ".to_owned(),
            Bytes::from_string(main_source_utf8.to_owned()),
        );
        files.insert(
            REQUEST_DATA_VIRTUAL_PATH.to_owned(),
            Bytes::new(canonical_request_bytes),
        );

        for (raw_path, content) in virtual_files {
            let norm = normalize_safe_virtual_path(raw_path)?;
            if norm == "/main.typ" {
                return Err(RenderError::SandboxAccessDenied(
                    "virtual bundle cannot overwrite /main.typ".to_owned(),
                ));
            }
            if norm == REQUEST_DATA_VIRTUAL_PATH || norm.starts_with(RESERVED_DATA_PREFIX) {
                return Err(RenderError::SandboxAccessDenied(format!(
                    "virtual bundle cannot overwrite reserved data path '{norm}'"
                )));
            }
            if norm.ends_with(".typ") {
                let text = std::str::from_utf8(content).map_err(|err| {
                    RenderError::InvalidUtf8(format!("virtual .typ '{norm}' invalid UTF-8: {err}"))
                })?;
                let vpath = VirtualPath::new(norm.trim_start_matches('/')).map_err(|err| {
                    RenderError::SandboxAccessDenied(format!("invalid vpath '{norm}': {err}"))
                })?;
                let fid = RootedPath::new(VirtualRoot::Project, vpath).intern();
                sources.insert(norm.clone(), Source::new(fid, text.to_owned()));
            }
            files.insert(norm, Bytes::new(content.clone()));
        }

        let fonts = match custom_fonts {
            Some(blobs) => FontStorage::Custom(build_font_pack(blobs)),
            None => FontStorage::DefaultStatic(default_prewarmed_fonts()),
        };

        Ok(Self {
            ignore_system_fonts: true,
            library: LazyHash::new(library),
            fonts,
            main_id,
            sources,
            files,
            deterministic_today,
        })
    }

    fn resolve_sandboxed_key(id: FileId) -> FileResult<String> {
        let rooted = id.get();
        match rooted.root() {
            VirtualRoot::Project => {}
            VirtualRoot::Package(_) => {
                // Block @preview/* and all external packages unconditionally.
                return Err(FileError::AccessDenied);
            }
        }

        let raw = rooted.vpath().get_with_slash();
        if raw.contains("..") || raw.contains('\\') || raw.contains('\0') || raw.contains("://") {
            return Err(FileError::AccessDenied);
        }
        Ok(raw.to_owned())
    }
}

impl World for AifinaTypstWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.main_id
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        let key = Self::resolve_sandboxed_key(id)?;
        self.sources
            .get(&key)
            .cloned()
            .ok_or(FileError::AccessDenied)
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        let key = Self::resolve_sandboxed_key(id)?;
        self.files.get(&key).cloned().ok_or(FileError::AccessDenied)
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.font(index)
    }

    fn today(&self, _offset: Option<typst::foundations::Duration>) -> Option<Datetime> {
        Some(self.deterministic_today)
    }
}

/// Validates that `raw_path` cannot traverse out of the virtual bundle root and normalizes it to `/...`.
pub(crate) fn normalize_safe_virtual_path(raw_path: &str) -> Result<String, RenderError> {
    if raw_path.is_empty()
        || raw_path.contains('\0')
        || raw_path.contains('\\')
        || raw_path.contains("://")
        || raw_path.starts_with('@')
    {
        return Err(RenderError::SandboxAccessDenied(format!(
            "forbidden virtual path '{raw_path}'"
        )));
    }
    for segment in raw_path.split('/') {
        if segment == ".." {
            return Err(RenderError::SandboxAccessDenied(format!(
                "path traversal '..' forbidden in virtual path '{raw_path}'"
            )));
        }
    }
    let trimmed = raw_path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err(RenderError::SandboxAccessDenied(
            "empty virtual path".to_owned(),
        ));
    }
    Ok(format!("/{trimmed}"))
}

fn parse_and_validate_request_jcs(
    inputs_jcs: &[u8],
    mode: DataInjectionMode,
) -> Result<(Vec<u8>, JsonValue), RenderError> {
    let has_content = inputs_jcs.iter().any(|b| !b.is_ascii_whitespace());
    if !has_content {
        return Ok((b"{}".to_vec(), JsonValue::Object(serde_json::Map::new())));
    }

    let parsed: JsonValue = serde_json::from_slice(inputs_jcs)
        .map_err(|err| RenderError::InvalidJcsInput(format!("JSON parse error: {err}")))?;

    if !parsed.is_object() {
        return Err(RenderError::InvalidJcsInput(
            "request JSON root must be a JSON object".to_owned(),
        ));
    }
    if mode == DataInjectionMode::StrictJsonVirtualFile {
        reject_json_floats(&parsed)?;
    }

    let canonical = aifina_core::canonicalize_jcs_bytes(&parsed)
        .map_err(|err| RenderError::InvalidJcsInput(format!("RFC 8785 JCS error: {err}")))?;
    Ok((canonical, parsed))
}

fn reject_json_floats(val: &JsonValue) -> Result<(), RenderError> {
    match val {
        JsonValue::Number(num) if !num.is_i64() && !num.is_u64() => {
            Err(RenderError::InvalidJcsInput(format!(
                "floating-point number '{num}' forbidden in {REQUEST_DATA_VIRTUAL_PATH}"
            )))
        }
        JsonValue::Array(items) => {
            for item in items {
                reject_json_floats(item)?;
            }
            Ok(())
        }
        JsonValue::Object(map) => {
            for value in map.values() {
                reject_json_floats(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn json_object_to_typst_dict(parsed: JsonValue) -> Result<Dict, RenderError> {
    let JsonValue::Object(map) = parsed else {
        return Err(RenderError::InvalidJcsInput(
            "sys.inputs root must be a JSON object".to_owned(),
        ));
    };

    let mut dict = Dict::new();
    for (k, v) in map {
        dict.insert(k.into(), json_value_to_typst(v));
    }
    Ok(dict)
}

fn json_value_to_typst(val: JsonValue) -> TypstValue {
    match val {
        JsonValue::Null => TypstValue::None,
        JsonValue::Bool(b) => TypstValue::Bool(b),
        JsonValue::Number(num) => {
            if let Some(i) = num.as_i64() {
                TypstValue::Int(i)
            } else {
                // Preserve exact decimal string instead of converting to f64 (`ADR-002`).
                TypstValue::Str(num.to_string().into())
            }
        }
        JsonValue::String(s) => TypstValue::Str(s.into()),
        JsonValue::Array(items) => {
            let arr: Array = items.into_iter().map(json_value_to_typst).collect();
            TypstValue::Array(arr)
        }
        JsonValue::Object(map) => {
            let mut dict = Dict::new();
            for (k, v) in map {
                dict.insert(k.into(), json_value_to_typst(v));
            }
            TypstValue::Dict(dict)
        }
    }
}
