//! One-shot, network-isolated model process. Only cleaned RGB samples reach Docling.
use super::{invalid, unavailable};
use aifina_authz::bank_memo::UntrustedData;
use aifina_core::ProblemDetails;
use aifina_docs::{
    ocr::pdf_hidden_span_sanitizer::{DecodedPage, PdfSpan, Rect},
    ports::{OcrAuditPort, OcrDecoderPort},
};
use aifina_ports::{
    BoxFuture, OcrExtractionRequest, OcrExtractionResult, OcrPort, OcrSecurityFlag, SandboxQuota,
    ocr::{OcrExtractedCell, OcrPage, PreparedOcrExtraction},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{
    io::{Read, Seek, Write},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_PAGES: usize = 64;
const DOCUMENT_TIME: Duration = Duration::from_secs(45);

#[derive(Default)]
pub(super) struct Calls {
    decoder: AtomicUsize,
    model: AtomicUsize,
    audit: AtomicUsize,
    suppressed: AtomicUsize,
    sanitized: AtomicUsize,
}
impl Calls {
    pub(super) fn counts(&self) -> [usize; 3] {
        [&self.decoder, &self.model, &self.audit].map(|n| n.load(Ordering::Relaxed))
    }
    pub(super) fn sanitized(&self) -> usize {
        self.sanitized.load(Ordering::Relaxed)
    }
    pub(super) fn removed(&self) -> usize {
        self.suppressed.load(Ordering::Relaxed)
    }
}

/// Single-document sandbox adapter. All pages share the same deadline and counters.
pub struct Docling<'a> {
    mime: &'a str,
    pages: Mutex<Vec<DecodedPage>>,
    calls: Arc<Calls>,
    deadline: Instant,
}
impl<'a> Docling<'a> {
    /// An upstream deadline can only shorten the document budget.
    pub fn new(mime: &'a str, deadline: Instant) -> Self {
        let mut adapter = Self::tracked(mime, Arc::default());
        adapter.deadline = adapter.deadline.min(deadline);
        adapter
    }
    pub(super) fn tracked(mime: &'a str, calls: Arc<Calls>) -> Self {
        Self {
            mime,
            pages: Mutex::default(),
            calls,
            deadline: Instant::now() + DOCUMENT_TIME,
        }
    }
    /// Decoder, prepared model and security audit invocations, excluding content.
    pub fn counts(&self) -> [usize; 3] {
        self.calls.counts()
    }
    pub(super) fn sanitized(&self) -> usize {
        self.calls.sanitized()
    }
    pub(super) fn removed(&self) -> usize {
        self.calls.removed()
    }
}

fn remaining(deadline: Instant) -> Result<Duration, ProblemDetails> {
    let budget = deadline.saturating_duration_since(Instant::now());
    // GNU timeout treats zero as unlimited.
    if budget.as_millis() == 0 {
        return Err(unavailable("OCR deadline exceeded"));
    }
    Ok(budget)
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

fn run<T: serde::de::DeserializeOwned>(
    deadline: Instant,
    op: &str,
    input: &[u8],
    args: &[String],
) -> Result<T, ProblemDetails> {
    // Anonymous FDs avoid input paths, pipe backpressure and unbounded stdout buffering.
    let mut source = tempfile::tempfile().map_err(invalid)?;
    source
        .write_all(input)
        .and_then(|()| source.rewind())
        .map_err(invalid)?;
    let mut output = tempfile::tempfile().map_err(invalid)?;
    let mut child = Command::new("/usr/bin/timeout");
    let budget = remaining(deadline)?;
    child.args([
        "--kill-after=1",
        &format!("{}.{:03}", budget.as_secs(), budget.subsec_millis()),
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
    // Optional deployment-supplied Python wheels, separate from model data.
    if let Some(packages) = std::env::var_os("AIFINA_DOCLING_PACKAGES").filter(|p| !p.is_empty()) {
        child.arg("--ro-bind").arg(packages).arg("/opt/docling");
    }
    if let Some(models) = std::env::var_os("AIFINA_DOCLING_MODELS") {
        child.arg("--ro-bind").arg(models).arg("/models");
    }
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
            "OPENBLAS_NUM_THREADS",
            "1",
            "--setenv",
            "OMP_NUM_THREADS",
            "1",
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
    if status.code() == Some(65) {
        return Err(invalid("OCR quota exceeded").with_status(413));
    }
    if !status.success() {
        return Err(unavailable("isolated document worker failed"));
    }
    output.rewind().map_err(invalid)?;
    serde_json::from_reader(output.take(192 * 1024 * 1024)).map_err(invalid)
}

impl OcrDecoderPort for Docling<'_> {
    fn qr_payload(
        &self,
        bytes: &UntrustedData<Vec<u8>>,
        limits: &SandboxQuota,
    ) -> Result<Option<String>, ProblemDetails> {
        remaining(self.deadline)?;
        self.calls.decoder.fetch_add(1, Ordering::Relaxed);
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
            remaining(self.deadline)?;
            return Ok(r.qr);
        }
        let decoded: Decoded = run(
            self.deadline,
            "decode",
            bytes.data(),
            &[
                self.mime.into(),
                limits.max_uncompressed_bytes.to_string(),
                MAX_PAGES.to_string(),
                limits.max_cells.to_string(),
            ],
        )?;
        if decoded.pages.len() > MAX_PAGES {
            return Err(invalid("OCR page quota exceeded").with_status(413));
        }
        let mut spans = 0_u64;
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
            spans = spans.saturating_add(r.spans.len() as u64);
            SandboxQuota::check_document_size(total, spans)?;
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
        remaining(self.deadline)?;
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
impl OcrAuditPort for Docling<'_> {
    fn record(
        &self,
        _: &OcrExtractionRequest,
        _: OcrSecurityFlag,
        count: usize,
    ) -> Result<(), ProblemDetails> {
        self.calls.audit.fetch_add(1, Ordering::Relaxed);
        self.calls.suppressed.store(count, Ordering::Relaxed);
        Ok(())
    }
}
impl OcrPort for Docling<'_> {
    fn extract_prepared<'a>(
        &'a self,
        pages: &'a [OcrPage],
        limits: &'a SandboxQuota,
    ) -> BoxFuture<'a, Result<PreparedOcrExtraction, ProblemDetails>> {
        Box::pin(async move {
            remaining(self.deadline)?;
            self.calls.sanitized.store(pages.len(), Ordering::Relaxed);
            self.calls.model.fetch_add(1, Ordering::Relaxed);
            let mut cells = Vec::new();
            for (i, p) in pages.iter().enumerate() {
                let mut fields: Vec<OcrExtractedCell> = run(
                    self.deadline,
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
            remaining(self.deadline)?;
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
