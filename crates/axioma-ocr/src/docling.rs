//! One-shot, network-isolated Docling runner over `aifina-parser-sandbox`.

use std::io::{Read, Seek, Write};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use aifina_authz::bank_memo::UntrustedData;
use aifina_core::ProblemDetails;
use aifina_docs::ocr::pdf_hidden_span_sanitizer::{DecodedPage, PdfSpan, Rect};
use aifina_docs::ports::{OcrAuditPort, OcrDecoderPort};
use aifina_ports::ocr::{OcrExtractedCell, OcrPage, PreparedOcrExtraction};
use aifina_ports::{
    BoxFuture, OcrExtractionRequest, OcrExtractionResult, OcrPort, OcrSecurityFlag, SandboxQuota,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;

use crate::{invalid, unavailable};

/// Isolated Docling / PDF rasterizer runtime implementing [`OcrDecoderPort`],
/// [`OcrAuditPort`], and [`OcrPort`].
pub struct DoclingRuntime<'a> {
    mime: &'a str,
    pages: Mutex<Vec<DecodedPage>>,
    suppressed: AtomicUsize,
}

impl<'a> DoclingRuntime<'a> {
    /// Creates a new isolated runtime for `mime`.
    #[must_use]
    pub fn new(mime: &'a str) -> Self {
        Self {
            mime,
            pages: Mutex::default(),
            suppressed: AtomicUsize::default(),
        }
    }

    /// Number of hidden/suspicious spans suppressed during XPIA sanitization.
    #[must_use]
    pub fn suppressed_count(&self) -> usize {
        self.suppressed.load(Ordering::Relaxed)
    }
}

#[derive(Deserialize)]
struct Raster {
    width: u32,
    height: u32,
    rgb: String,
    spans: Vec<PdfSpan>,
}

#[derive(Deserialize)]
struct Decoded {
    qr: Option<String>,
    pages: Vec<Raster>,
}

fn resolve_models_dir() -> Option<std::ffi::OsString> {
    std::env::var_os("AXIOMA_DOCLING_MODELS")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("AIFINA_DOCLING_MODELS").filter(|v| !v.is_empty()))
}

fn run_sandboxed<T: serde::de::DeserializeOwned>(
    op: &str,
    input: &[u8],
    args: &[String],
) -> Result<T, ProblemDetails> {
    let mut source = tempfile::tempfile().map_err(invalid)?;
    source
        .write_all(input)
        .and_then(|()| source.rewind())
        .map_err(invalid)?;
    let mut output = tempfile::tempfile().map_err(invalid)?;
    let mut child = Command::new("/usr/bin/timeout");
    child.args([
        "--kill-after=1",
        "45",
        "/usr/bin/prlimit",
        "--as=4294967296",
        "--cpu=30",
        "--fsize=201326592",
        "--",
        "/usr/bin/bwrap",
    ]);
    child.args(aifina_parser_sandbox::BWRAP_MANDATORY_ARGS);
    for path in ["/usr", "/lib", "/lib64", "/bin"] {
        if std::path::Path::new(path).exists() {
            child.args(["--ro-bind", path, path]);
        }
    }
    if let Some(models) = resolve_models_dir() {
        child.arg("--ro-bind").arg(models).arg("/models");
    }
    let langs = std::env::var("AXIOMA_OCR_LANGS").unwrap_or_else(|_| "eng".to_owned());
    let status = child
        .args([
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "PATH",
            "/usr/local/bin:/usr/bin",
            "--setenv",
            "OMP_NUM_THREADS",
            "1",
            "--setenv",
            "AXIOMA_OCR_LANGS",
            &langs,
            "--",
            "/usr/bin/python3",
            "-I",
            "-c",
            include_str!("docling_worker.py"),
            op,
        ])
        .args(args)
        .stdin(source)
        .stdout(output.try_clone().map_err(invalid)?)
        .stderr(Stdio::null())
        .status()
        .map_err(|_| unavailable("OCR sandbox unavailable"))?;
    if !status.success() {
        return Err(unavailable("isolated document worker failed"));
    }
    output.rewind().map_err(invalid)?;
    serde_json::from_reader(output.take(192 * 1024 * 1024)).map_err(invalid)
}

impl OcrDecoderPort for DoclingRuntime<'_> {
    fn qr_payload(
        &self,
        bytes: &UntrustedData<Vec<u8>>,
        limits: &SandboxQuota,
    ) -> Result<Option<String>, ProblemDetails> {
        if self.mime == "text/plain" {
            return Ok(Some(
                std::str::from_utf8(bytes.data())
                    .map_err(invalid)?
                    .trim()
                    .to_owned(),
            ));
        }
        if !matches!(self.mime, "image/jpeg" | "image/png" | "application/pdf") {
            return Err(invalid("unsupported document type"));
        }
        if matches!(self.mime, "image/png" | "image/jpeg") {
            let bin = aifina_parser_sandbox::resolve_parser_worker_binary()
                .ok_or_else(|| unavailable("parser worker missing"))?;
            let (r, raw) = aifina_parser_sandbox::SandboxedParserHost::new(bin, None)
                .decode_raster(bytes.data(), limits)?;
            let right = i32::try_from(r.width).map_err(invalid)?;
            let top = i32::try_from(r.height).map_err(invalid)?;
            self.pages
                .lock()
                .map_err(|_| invalid("page cache unavailable"))?
                .push(DecodedPage {
                    width: r.width,
                    height: r.height,
                    pixels: raw.as_chunks::<3>().0.to_vec(),
                    spans: vec![],
                    crop: Rect {
                        left: 0,
                        bottom: 0,
                        right,
                        top,
                    },
                });
            return Ok(r.qr);
        }
        let decoded: Decoded = run_sandboxed(
            "decode",
            bytes.data(),
            &[self.mime.into(), limits.max_uncompressed_bytes.to_string()],
        )?;
        let mut pages = self
            .pages
            .lock()
            .map_err(|_| invalid("page cache unavailable"))?;
        let mut total = 0_u64;
        for r in decoded.pages {
            let size = u64::from(r.width)
                .checked_mul(u64::from(r.height))
                .and_then(|n| n.checked_mul(3))
                .ok_or_else(|| invalid("raster too large"))?;
            total = total.saturating_add(size);
            SandboxQuota::check_document_size(total, 0)?;
            let raw = STANDARD.decode(r.rgb).map_err(invalid)?;
            if raw.len() as u64 != size {
                return Err(invalid("invalid raster dimensions"));
            }
            let pixels = raw.as_chunks::<3>().0.to_vec();
            pages.push(DecodedPage {
                width: r.width,
                height: r.height,
                pixels,
                spans: r.spans,
                crop: Rect {
                    left: 0,
                    bottom: 0,
                    right: i32::try_from(r.width).map_err(invalid)?,
                    top: i32::try_from(r.height).map_err(invalid)?,
                },
            });
        }
        Ok(decoded.qr)
    }

    fn pages(
        &self,
        _: &UntrustedData<Vec<u8>>,
        _: &SandboxQuota,
    ) -> Result<Vec<DecodedPage>, ProblemDetails> {
        Ok(std::mem::take(
            &mut *self
                .pages
                .lock()
                .map_err(|_| invalid("page cache unavailable"))?,
        ))
    }
}

impl OcrAuditPort for DoclingRuntime<'_> {
    fn record(
        &self,
        _: &OcrExtractionRequest,
        _: OcrSecurityFlag,
        count: usize,
    ) -> Result<(), ProblemDetails> {
        self.suppressed.store(count, Ordering::Relaxed);
        Ok(())
    }
}

impl OcrPort for DoclingRuntime<'_> {
    fn extract_prepared<'a>(
        &'a self,
        pages: &'a [OcrPage],
        limits: &'a SandboxQuota,
    ) -> BoxFuture<'a, Result<PreparedOcrExtraction, ProblemDetails>> {
        Box::pin(async move {
            let mut cells = Vec::new();
            for (i, p) in pages.iter().enumerate() {
                let mut fields: Vec<OcrExtractedCell> = run_sandboxed(
                    "extract",
                    p.pixels.as_flattened(),
                    &[
                        p.width.to_string(),
                        p.height.to_string(),
                        i.to_string(),
                        (limits.max_cells - cells.len() as u64).to_string(),
                    ],
                )?;
                SandboxQuota::check_document_size(0, cells.len() as u64 + fields.len() as u64)?;
                cells.append(&mut fields);
            }
            Ok(PreparedOcrExtraction {
                raw_text_hash_sha256: aifina_core::jcs_sha256_hex(&cells).map_err(invalid)?,
                cells,
                security_flags: Default::default(),
            })
        })
    }

    fn extract_structured_document<'a>(
        &'a self,
        _: &'a OcrExtractionRequest,
    ) -> BoxFuture<'a, Result<OcrExtractionResult, ProblemDetails>> {
        Box::pin(async {
            Err(invalid(
                "raw OCR is forbidden; stage the CLEAN source first",
            ))
        })
    }
}
