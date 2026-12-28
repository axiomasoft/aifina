//! Deterministic `PDF/A-2u` and hybrid `PDF/A-3u` compiler built over `typst 0.15.1` and `typst-pdf 0.15.1`.

use std::collections::BTreeMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2_or_blake3_helper as digest;
use typst::diag::SourceDiagnostic;
use typst::foundations::{Datetime, NativeElement, Smart, StyleChain};
use typst::introspection::Introspector;
use typst::pdf::{AttachElem, AttachedFileRelationship};
use typst_layout::PagedDocument;
use typst_pdf::{PdfOptions, PdfStandard, PdfStandards, Timestamp};

use crate::RenderError;
use crate::signature_guard::{DocKind, RenderSignaturePolicyGuard, StampMode};
#[cfg(any(test, feature = "legacy-typst-world"))]
use crate::typst_world::AifinaTypstWorld;
use crate::typst_world::{DataInjectionMode, FontBlob, normalize_safe_virtual_path};

mod sha2_or_blake3_helper {
    pub(super) fn blake3_hex(bytes: &[u8]) -> String {
        blake3::hash(bytes).to_hex().to_string()
    }
}

/// ISO 19005 archival PDF/A conformance profile (`examples/rust/aifina_rs_ffi.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum PdfaProfile {
    /// `PDF/A-2u` (`AIFINA_RS_PDFA_2U_ARCHIVAL = 2`) — archival printed forms (invoices, KUDiR, OSV, BFO).
    Pdfa2uArchival = 2,
    /// `PDF/A-3u` (`AIFINA_RS_PDFA_3U_HYBRID_XML = 3`) — hybrid EDO forms (UPD 5.03 / UKD 5.02 + XML).
    Pdfa3uHybridXml = 3,
}

impl PdfaProfile {
    /// Converts raw FFI profile discriminant (`2` or `3`) into `PdfaProfile`.
    pub const fn from_ffi_u8(raw: u8) -> Result<Self, RenderError> {
        match raw {
            2 => Ok(Self::Pdfa2uArchival),
            3 => Ok(Self::Pdfa3uHybridXml),
            _ => Err(RenderError::PdfaConformanceFailed(String::new())),
        }
    }

    /// Canonical uppercase label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pdfa2uArchival => "PDF/A-2u",
            Self::Pdfa3uHybridXml => "PDF/A-3u",
        }
    }
}

/// In-memory template bundle passed into `compile_pdfa`.
#[derive(Debug, Clone)]
pub struct TypstTemplateBundle {
    /// Main `.typ` source code (UTF-8).
    pub main_typ: String,
    /// Additional immutable virtual files (e.g., partial `.typ` modules, SVG barcodes/stamps).
    pub virtual_files: BTreeMap<String, Vec<u8>>,
    /// Optional custom `.atcp` font pack (`None` uses the pre-warmed embedded Liberation Cyrillic pack).
    pub custom_fonts: Option<Vec<FontBlob>>,
}

/// Raw `windows-1251` (or UTF-8) FNS XML payload embedded into `PDF/A-3u` via `#pdf.attach`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedXmlAttachment {
    /// Virtual attachment filename (e.g., `"ON_NSCHFDOPPR_5_03.xml"`).
    pub filename: String,
    /// Exact raw signed XML bytes (preserved byte-for-byte, e.g., `windows-1251`).
    pub bytes: Vec<u8>,
}

/// Request to render a deterministic PDF/A-2u or PDF/A-3u artifact.
#[derive(Debug, Clone)]
pub struct RenderTypstPdfaRequest {
    /// Stable document identifier (used only for deterministic BLAKE3 metadata derivation).
    pub doc_id: String,
    /// Monotonic document revision number.
    pub revision: u64,
    /// Legal/commercial document kind for `RenderSignaturePolicyGuard`.
    pub doc_kind: DocKind,
    /// Visual stamp mode (`None`, `Facsimile`, or `BlueEsigStamp`).
    pub stamp_mode: StampMode,
    /// Target archival standard (`PDF/A-2u` or `PDF/A-3u`).
    pub profile: PdfaProfile,
    /// Sandboxed Typst template bundle.
    pub template_bundle: TypstTemplateBundle,
    /// Canonical RFC 8785 JCS JSON bytes exposed as `sys.inputs`.
    pub inputs_jcs: Vec<u8>,
    /// Optional XML attachment (allowed ONLY with `PdfaProfile::Pdfa3uHybridXml`).
    pub embedded_xml_win1251: Option<EmbeddedXmlAttachment>,
}

/// Rendered deterministic PDF/A output artifact.
#[derive(Debug, Clone)]
pub struct RenderedPdfaArtifact {
    /// Raw PDF/A-2u or PDF/A-3u file bytes.
    pub pdf_bytes: Vec<u8>,
    /// BLAKE3 digest of `pdf_bytes` (hex).
    pub blake3_hex: String,
    /// Deterministic PDF document identity digest derived from `(doc_id, revision, template, stamp_mode)`.
    pub deterministic_ident_hex: String,
    /// Number of rendered pages.
    pub page_count: usize,
    /// Target profile produced.
    pub profile: PdfaProfile,
    /// Wall-clock compilation duration in microseconds (telemetry only, never baked into PDF bytes).
    pub elapsed_micros: u64,
}

/// Compiles a sandboxed Typst template into deterministic `PDF/A-2u` or `PDF/A-3u`.
pub fn compile_pdfa(req: &RenderTypstPdfaRequest) -> Result<RenderedPdfaArtifact, RenderError> {
    compile_with_mode(
        req,
        AttachedFileRelationship::Alternative,
        DataInjectionMode::LegacyCompatInputs,
    )
}

/// Compiles a hardened sandboxed Typst template where data is injected strictly via
/// `json("/__data/request.json")` with empty `sys.inputs`.
pub fn compile_pdfa_strict(
    req: &RenderTypstPdfaRequest,
) -> Result<RenderedPdfaArtifact, RenderError> {
    compile_with_mode(
        req,
        AttachedFileRelationship::Alternative,
        DataInjectionMode::StrictJsonVirtualFile,
    )
}

pub(crate) fn compile_with_relationship(
    req: &RenderTypstPdfaRequest,
    relationship: AttachedFileRelationship,
) -> Result<RenderedPdfaArtifact, RenderError> {
    compile_with_mode(req, relationship, DataInjectionMode::LegacyCompatInputs)
}

pub(crate) fn compile_with_mode(
    req: &RenderTypstPdfaRequest,
    relationship: AttachedFileRelationship,
    data_mode: DataInjectionMode,
) -> Result<RenderedPdfaArtifact, RenderError> {
    let started = Instant::now();

    // 1. Enforce statutory signature policy guard (blocks Facsimile on all statutory docs).
    RenderSignaturePolicyGuard::validate(req.doc_kind, &req.stamp_mode)?;

    // 2. Enforce PDF/A profile vs embedded XML rules.
    if req.profile == PdfaProfile::Pdfa3uHybridXml && req.embedded_xml_win1251.is_none() {
        return Err(RenderError::PdfaConformanceFailed(
            "PdfaProfile::Pdfa3uHybridXml (PDF/A-3u) requires embedded_xml_win1251".to_owned(),
        ));
    }
    let mut virtual_files = req.template_bundle.virtual_files.clone();
    let expected_attach = if let Some(xml) = &req.embedded_xml_win1251 {
        if req.profile != PdfaProfile::Pdfa3uHybridXml {
            return Err(RenderError::PdfaConformanceFailed(
                "embedded XML attachments require PdfaProfile::Pdfa3uHybridXml (PDF/A-3u)"
                    .to_owned(),
            ));
        }
        let norm_xml = normalize_safe_virtual_path(&xml.filename)?;
        let key = norm_xml.trim_start_matches('/').to_owned();
        if virtual_files.contains_key(&norm_xml) || virtual_files.contains_key(&key) {
            return Err(RenderError::PdfaConformanceFailed(format!(
                "duplicate virtual attachment path '{}'",
                xml.filename
            )));
        }
        virtual_files.insert(norm_xml.clone(), xml.bytes.clone());
        Some((norm_xml, key, xml.bytes.as_slice()))
    } else {
        None
    };

    // 3. Derive deterministic BLAKE3 metadata (ident & UTC datetime).
    let mut template_hasher = blake3::Hasher::new();
    let main_bytes = req.template_bundle.main_typ.as_bytes();
    template_hasher.update(&(main_bytes.len() as u64).to_le_bytes());
    template_hasher.update(main_bytes);
    for (vpath, vbytes) in &req.template_bundle.virtual_files {
        let pbytes = vpath.as_bytes();
        template_hasher.update(&(pbytes.len() as u64).to_le_bytes());
        template_hasher.update(pbytes);
        template_hasher.update(&(vbytes.len() as u64).to_le_bytes());
        template_hasher.update(vbytes);
    }
    let template_hash = template_hasher.finalize();
    let mut hasher = blake3::Hasher::new();
    hasher.update(req.doc_id.as_bytes());
    hasher.update(&req.revision.to_le_bytes());
    hasher.update(template_hash.as_bytes());
    hasher.update(req.stamp_mode.canonical_fingerprint().as_bytes());
    hasher.update(&[req.profile as u8]);
    let det_hash = hasher.finalize();
    let det_bytes = det_hash.as_bytes();
    let deterministic_ident_hex = det_hash.to_hex().to_string();

    let det_datetime = derive_deterministic_datetime(det_bytes)?;

    // 4. Construct isolated AifinaTypstWorld and compile.
    let mut document = compile_world(
        &req.template_bundle.main_typ,
        &virtual_files,
        &req.inputs_jcs,
        req.template_bundle.custom_fonts.as_deref(),
        det_datetime,
        data_mode,
    )?;

    // 4a. For PDF/A-3u, guarantee the XML attachment is present in `PagedDocument`
    //     (auto-attaching without user-string interpolation if the template omitted `#pdf.attach`),
    //     and fail closed if no matching `AttachElem` is present before PDF export.
    if let Some((norm_xml, expected_rel_path, expected_bytes)) = expected_attach {
        match inspect_attachment(&document, &expected_rel_path, expected_bytes, relationship)? {
            AttachmentPresence::PresentMatching => {}
            AttachmentPresence::Missing => {
                let meta_vpath = next_internal_virtual_path(&virtual_files);
                virtual_files.insert(meta_vpath.clone(), norm_xml.into_bytes());
                let mut augmented_main = req.template_bundle.main_typ.clone();
                augmented_main.push_str("\n#pdf.attach(read(\"");
                augmented_main.push_str(&meta_vpath);
                augmented_main.push_str("\"), relationship: \"");
                augmented_main.push_str(if relationship == AttachedFileRelationship::Source {
                    "source"
                } else {
                    "alternative"
                });
                augmented_main.push_str(
                    "\", mime-type: \"application/xml\", description: \"Embedded FNS XML\")\n",
                );
                document = compile_world(
                    &augmented_main,
                    &virtual_files,
                    &req.inputs_jcs,
                    req.template_bundle.custom_fonts.as_deref(),
                    det_datetime,
                    data_mode,
                )?;
                if !matches!(
                    inspect_attachment(
                        &document,
                        &expected_rel_path,
                        expected_bytes,
                        relationship
                    )?,
                    AttachmentPresence::PresentMatching
                ) {
                    return Err(RenderError::PdfaConformanceFailed(format!(
                        "PDF/A-3u export missing embedded XML attachment '{expected_rel_path}'"
                    )));
                }
            }
        }
    }

    // 5. Export strictly conforming PDF/A-2u or PDF/A-3u via typst-pdf.
    let standard = match req.profile {
        PdfaProfile::Pdfa2uArchival => PdfStandard::A_2u,
        PdfaProfile::Pdfa3uHybridXml => PdfStandard::A_3u,
    };
    let standards = PdfStandards::new(&[standard]).map_err(|err| {
        RenderError::PdfaConformanceFailed(format!("failed to initialize PDF/A standards: {err:?}"))
    })?;

    let pdf_options = PdfOptions {
        ident: Smart::Custom(deterministic_ident_hex.clone()),
        creator: Smart::Custom(Some("AiFina Render Engine (Typst 0.15.1)".to_owned())),
        timestamp: Some(Timestamp::new_utc(det_datetime)),
        page_ranges: None,
        standards,
        tagged: true,
        pretty: false,
    };

    let pdf_bytes = typst_pdf::pdf(&document, &pdf_options).map_err(|diagnostics| {
        let joined = diagnostics
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        RenderError::PdfaConformanceFailed(format!("PDF/A export failed: {joined}"))
    })?;

    let blake3_hex = digest::blake3_hex(&pdf_bytes);
    let page_count = document.pages().len();
    let elapsed_micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);

    Ok(RenderedPdfaArtifact {
        pdf_bytes,
        blake3_hex,
        deterministic_ident_hex,
        page_count,
        profile: req.profile,
        elapsed_micros,
    })
}

fn compile_world(
    main_typ: &str,
    virtual_files: &BTreeMap<String, Vec<u8>>,
    inputs_jcs: &[u8],
    custom_fonts: Option<&[FontBlob]>,
    det_datetime: Datetime,
    data_mode: DataInjectionMode,
) -> Result<PagedDocument, RenderError> {
    #[cfg(feature = "legacy-typst-world")]
    {
        compile_world_legacy(
            main_typ,
            virtual_files,
            inputs_jcs,
            custom_fonts,
            det_datetime,
            data_mode,
        )
    }
    #[cfg(not(feature = "legacy-typst-world"))]
    {
        compile_world_sdk(
            main_typ,
            virtual_files,
            inputs_jcs,
            custom_fonts,
            det_datetime,
            data_mode,
        )
    }
}

#[cfg(not(feature = "legacy-typst-world"))]
fn map_sdk_render_error(err: erp_sdk_render::RenderError) -> RenderError {
    match err {
        erp_sdk_render::RenderError::InvalidJcsInput(m) => RenderError::InvalidJcsInput(m),
        erp_sdk_render::RenderError::InvalidUtf8(m) => RenderError::InvalidUtf8(m),
        erp_sdk_render::RenderError::SandboxAccessDenied(m) => RenderError::SandboxAccessDenied(m),
        erp_sdk_render::RenderError::TypstCompileFailed(m) => RenderError::TypstCompileFailed(m),
        erp_sdk_render::RenderError::TypstTimeout { timeout_ms } => {
            RenderError::TypstTimeout { timeout_ms }
        }
        erp_sdk_render::RenderError::TypstPoolExhausted(m) => RenderError::TypstPoolExhausted(m),
        erp_sdk_render::RenderError::PdfaConformanceFailed(m) => {
            RenderError::PdfaConformanceFailed(m)
        }
        erp_sdk_render::RenderError::FacsimileForbiddenOnStatutoryDoc { .. } => {
            RenderError::PdfaConformanceFailed(err.to_string())
        }
        erp_sdk_render::RenderError::InvalidStampMetadata(m) => RenderError::InvalidStampMetadata(m),
        erp_sdk_render::RenderError::InvalidBarcodeInput(m) => RenderError::InvalidBarcodeInput(m),
        erp_sdk_render::RenderError::XlsxStreamIoFailed(m) => RenderError::XlsxStreamIoFailed(m),
        erp_sdk_render::RenderError::XlsxLimitExceeded(m) => RenderError::XlsxLimitExceeded(m),
    }
}

#[cfg(not(feature = "legacy-typst-world"))]
pub(crate) fn compile_world_sdk(
    main_typ: &str,
    virtual_files: &BTreeMap<String, Vec<u8>>,
    inputs_jcs: &[u8],
    custom_fonts: Option<&[FontBlob]>,
    det_datetime: Datetime,
    data_mode: DataInjectionMode,
) -> Result<PagedDocument, RenderError> {
    let sdk_mode = match data_mode {
        DataInjectionMode::StrictJsonVirtualFile => {
            erp_sdk_render::DataInjectionMode::StrictJsonVirtualFile
        }
        DataInjectionMode::LegacyCompatInputs => {
            erp_sdk_render::DataInjectionMode::LegacyCompatInputs
        }
    };
    let sdk_fonts_vec: Option<Vec<erp_sdk_render::FontBlob>> = custom_fonts.map(|blobs| {
        blobs
            .iter()
            .map(|b| erp_sdk_render::FontBlob {
                name: b.name.clone(),
                bytes: b.bytes.clone(),
            })
            .collect()
    });
    let world = erp_sdk_render::AxiomaTypstWorld::with_mode(
        main_typ,
        virtual_files,
        inputs_jcs,
        sdk_fonts_vec.as_deref(),
        det_datetime,
        sdk_mode,
    )
    .map_err(map_sdk_render_error)?;
    let warned = typst::compile::<PagedDocument>(&world);
    match warned.output {
        Ok(doc) => Ok(doc),
        Err(diagnostics) => Err(classify_typst_diagnostics(&diagnostics)),
    }
}

#[cfg(any(test, feature = "legacy-typst-world"))]
pub(crate) fn compile_world_legacy(
    main_typ: &str,
    virtual_files: &BTreeMap<String, Vec<u8>>,
    inputs_jcs: &[u8],
    custom_fonts: Option<&[FontBlob]>,
    det_datetime: Datetime,
    data_mode: DataInjectionMode,
) -> Result<PagedDocument, RenderError> {
    let world = AifinaTypstWorld::with_mode(
        main_typ,
        virtual_files,
        inputs_jcs,
        custom_fonts,
        det_datetime,
        data_mode,
    )?;
    let warned = typst::compile::<PagedDocument>(&world);
    match warned.output {
        Ok(doc) => Ok(doc),
        Err(diagnostics) => Err(classify_typst_diagnostics(&diagnostics)),
    }
}

enum AttachmentPresence {
    Missing,
    PresentMatching,
}

fn inspect_attachment(
    document: &PagedDocument,
    expected_rel_path: &str,
    expected_bytes: &[u8],
    expected_relationship: AttachedFileRelationship,
) -> Result<AttachmentPresence, RenderError> {
    let elements = document.introspector().query(&AttachElem::ELEM.select());
    for elem in &elements {
        if let Some(attach) = elem.to_packed::<AttachElem>()
            && attach.path.derived.as_str() == expected_rel_path
        {
            if attach.data.as_slice() != expected_bytes {
                return Err(RenderError::PdfaConformanceFailed(format!(
                    "embedded attachment '{expected_rel_path}' bytes mismatch"
                )));
            }
            let style = StyleChain::default();
            let relationship = attach.relationship.get(style);
            if relationship != Some(expected_relationship) {
                return Err(RenderError::PdfaConformanceFailed(format!(
                    "embedded attachment '{expected_rel_path}' must have /AFRelationship {expected_relationship:?}, got {relationship:?}"
                )));
            }
            let mime_type = attach.mime_type.get_ref(style);
            if mime_type.as_deref() != Some("application/xml") {
                return Err(RenderError::PdfaConformanceFailed(format!(
                    "embedded attachment '{expected_rel_path}' must have mime-type 'application/xml', got {mime_type:?}"
                )));
            }
            return Ok(AttachmentPresence::PresentMatching);
        }
    }
    Ok(AttachmentPresence::Missing)
}

fn next_internal_virtual_path(virtual_files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut idx = 0usize;
    loop {
        let candidate = format!("/__aifina_attach_path_{idx}.txt");
        let rel = candidate.trim_start_matches('/');
        if !virtual_files.contains_key(&candidate) && !virtual_files.contains_key(rel) {
            return candidate;
        }
        idx += 1;
    }
}

fn derive_deterministic_datetime(hash_bytes: &[u8; 32]) -> Result<Datetime, RenderError> {
    let year = 2026i32;
    let month = (hash_bytes[0] % 12) + 1;
    let day = (hash_bytes[1] % 28) + 1;
    let hour = hash_bytes[2] % 24;
    let minute = hash_bytes[3] % 60;
    let second = hash_bytes[4] % 60;

    Datetime::from_ymd_hms(year, month, day, hour, minute, second).ok_or_else(|| {
        RenderError::TypstCompileFailed("failed to construct deterministic UTC datetime".to_owned())
    })
}

fn classify_typst_diagnostics(diagnostics: &[SourceDiagnostic]) -> RenderError {
    let mut messages = Vec::with_capacity(diagnostics.len());
    let mut is_sandbox = false;
    for diag in diagnostics {
        let msg = diag.message.as_str();
        let lower = msg.to_ascii_lowercase();
        if lower.contains("access denied")
            || lower.contains("escape")
            || lower.contains("package")
            || lower.contains("@preview")
        {
            is_sandbox = true;
        }
        messages.push(msg.to_owned());
    }
    let joined = messages.join("; ");
    if is_sandbox {
        RenderError::SandboxAccessDenied(joined)
    } else {
        RenderError::TypstCompileFailed(joined)
    }
}
