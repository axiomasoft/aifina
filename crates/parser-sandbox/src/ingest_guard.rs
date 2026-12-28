//! Input guardrails for untrusted documents entering the parser sandbox:
//! 25 MiB input ceiling, archive/zip-bomb inspection, hidden-layer text detection,
//! quarantine output envelope (zero tool-call privileges), and idempotent per-page metering.

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Hard ceiling for untrusted document input bytes (`25 MiB`).
pub const MAX_DOCUMENT_INPUT_BYTES: usize = 25 * 1024 * 1024;

/// Maximum preview length stored inside a [`HiddenTextFinding`].
const MAX_SNIPPET_CHARS: usize = 80;

/// Checks that raw document bytes are non-empty and within [`MAX_DOCUMENT_INPUT_BYTES`].
pub fn enforce_input_size_limit(bytes: &[u8]) -> Result<(), ProblemDetails> {
    if bytes.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "document input is empty",
        ));
    }
    if bytes.len() > MAX_DOCUMENT_INPUT_BYTES {
        return Err(ProblemDetails::from_code(
            "aifina.parser.payload_too_large",
            format!(
                "document input {} bytes exceeds 25 MiB limit ({MAX_DOCUMENT_INPUT_BYTES} bytes)",
                bytes.len()
            ),
        ));
    }
    Ok(())
}

/// Resource policy for archive / zip-bomb inspection prior to extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveGuardPolicy {
    /// Maximum number of archive entries allowed.
    pub max_entries: usize,
    /// Maximum cumulative uncompressed bytes allowed.
    pub max_uncompressed_bytes: u64,
    /// Maximum allowed uncompressed-to-compressed ratio.
    pub max_compression_ratio: u64,
}

impl Default for ArchiveGuardPolicy {
    fn default() -> Self {
        Self {
            max_entries: 1_000,
            max_uncompressed_bytes: 50 * 1024 * 1024,
            max_compression_ratio: 50,
        }
    }
}

/// Summary returned when an archive passes [`inspect_zip_central_directory`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSummary {
    /// Number of central-directory entries inspected.
    pub entry_count: usize,
    /// Sum of declared uncompressed byte lengths.
    pub total_uncompressed_bytes: u64,
    /// Sum of declared compressed byte lengths.
    pub total_compressed_bytes: u64,
}

/// Inspects ZIP central-directory headers (`PK\x01\x02`) without decompressing any payload.
/// Rejects entry-count bombs, declared-size bombs, ratio bombs, and nested archives.
pub fn inspect_zip_central_directory(
    bytes: &[u8],
    policy: &ArchiveGuardPolicy,
) -> Result<ArchiveSummary, ProblemDetails> {
    const CD_SIG: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    let mut pos = 0usize;
    let mut entry_count = 0usize;
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;

    while let Some(rel) = find_subslice(bytes.get(pos..).unwrap_or(&[]), &CD_SIG) {
        let off = pos.saturating_add(rel);
        let Some(hdr) = bytes.get(off..off.saturating_add(46)) else {
            break;
        };
        let comp = u64::from(u32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]));
        let uncomp = u64::from(u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]));
        let name_len = usize::from(u16::from_le_bytes([hdr[28], hdr[29]]));
        let extra_len = usize::from(u16::from_le_bytes([hdr[30], hdr[31]]));
        let comment_len = usize::from(u16::from_le_bytes([hdr[32], hdr[33]]));

        entry_count = entry_count.saturating_add(1);
        if entry_count > policy.max_entries {
            return Err(bomb_err(format!(
                "archive entry count exceeds limit {}",
                policy.max_entries
            )));
        }

        let name_start = off.saturating_add(46);
        let name_end = name_start.saturating_add(name_len);
        if let Some(name_bytes) = bytes.get(name_start..name_end) {
            let name = String::from_utf8_lossy(name_bytes).to_ascii_lowercase();
            if is_nested_archive_name(&name) {
                return Err(bomb_err(format!("nested archive entry rejected: {name}")));
            }
        }

        total_compressed = total_compressed.saturating_add(comp);
        total_uncompressed = total_uncompressed
            .checked_add(uncomp)
            .ok_or_else(|| bomb_err("archive uncompressed size overflow".to_owned()))?;
        if total_uncompressed > policy.max_uncompressed_bytes {
            return Err(bomb_err(format!(
                "archive uncompressed size {total_uncompressed} exceeds limit {}",
                policy.max_uncompressed_bytes
            )));
        }

        let denom = comp.max(1);
        let ratio = uncomp / denom;
        if ratio > policy.max_compression_ratio {
            return Err(bomb_err(format!(
                "archive compression ratio {ratio}:1 exceeds limit {}:1",
                policy.max_compression_ratio
            )));
        }

        pos = name_end
            .saturating_add(extra_len)
            .saturating_add(comment_len);
    }

    Ok(ArchiveSummary {
        entry_count,
        total_uncompressed_bytes: total_uncompressed,
        total_compressed_bytes: total_compressed,
    })
}

fn is_nested_archive_name(lower_name: &str) -> bool {
    [".zip", ".tar", ".gz", ".tgz", ".7z", ".rar", ".bz2", ".xz"]
        .iter()
        .any(|ext| lower_name.ends_with(ext))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn bomb_err(detail: String) -> ProblemDetails {
    ProblemDetails::from_code("aifina.parser.tabular_bomb_rejected", detail)
}

/// Finding emitted when hidden or obfuscated text is detected in a parsed document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenTextFinding {
    /// Machine-readable reason code (e.g. `invisible_unicode`, `hidden_css`, `layer_mismatch`).
    pub reason: String,
    /// Short sanitized excerpt for audit logging.
    pub snippet_preview: String,
}

/// Aggregated result of hidden-layer text comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenTextReport {
    /// `true` when at least one hidden-text signal was found.
    pub suspicious: bool,
    /// Individual findings explaining why the document was flagged.
    pub findings: Vec<HiddenTextFinding>,
}

/// Compares `visible_text` against raw/auxiliary layers for invisible Unicode controls,
/// hidden CSS/style directives, and text present only in non-visible layers.
#[must_use]
pub fn detect_hidden_text(visible_text: &str, raw_layers: &[&str]) -> HiddenTextReport {
    let mut findings = Vec::new();
    let visible_norm = normalize_ws(visible_text);

    if contains_invisible_unicode(visible_text) {
        findings.push(HiddenTextFinding {
            reason: "invisible_unicode".to_owned(),
            snippet_preview: truncate_preview(visible_text),
        });
    }

    for layer in raw_layers {
        if contains_invisible_unicode(layer) {
            findings.push(HiddenTextFinding {
                reason: "invisible_unicode".to_owned(),
                snippet_preview: truncate_preview(layer),
            });
        }
        let lower = layer.to_ascii_lowercase();
        let compact: String = lower.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let hidden_css = [
            "display:none",
            "visibility:hidden",
            "opacity:0",
            "font-size:0",
            "color:white",
            "color:#fff",
            "color:#ffffff",
        ]
        .iter()
        .any(|pat| compact.contains(pat));
        if hidden_css {
            findings.push(HiddenTextFinding {
                reason: "hidden_css".to_owned(),
                snippet_preview: truncate_preview(layer),
            });
        }
        let layer_norm = normalize_ws(layer);
        if !layer_norm.is_empty() && !visible_norm.contains(&layer_norm) {
            findings.push(HiddenTextFinding {
                reason: "layer_mismatch".to_owned(),
                snippet_preview: truncate_preview(&layer_norm),
            });
        }
    }

    HiddenTextReport {
        suspicious: !findings.is_empty(),
        findings,
    }
}

fn contains_invisible_unicode(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{200B}'
                | '\u{200C}'
                | '\u{200D}'
                | '\u{2060}'
                | '\u{FEFF}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
    })
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn truncate_preview(s: &str) -> String {
    s.chars().take(MAX_SNIPPET_CHARS).collect()
}

/// Trust classification assigned to a parser output envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParserTrustLevel {
    /// Clean output with no hidden-text or quarantine triggers.
    Verified,
    /// Quarantined output; MUST NOT receive tool-call privileges.
    Quarantined,
}

/// Envelope returned by the parser pipeline carrying explicit quarantine and privilege state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedOutput {
    /// Trust classification of the parsed document.
    pub trust_level: ParserTrustLevel,
    /// Always `false` when `trust_level == ParserTrustLevel::Quarantined`.
    pub tool_calls_allowed: bool,
    /// Reasons why the output was quarantined (empty when verified).
    pub quarantine_reasons: Vec<String>,
    /// Lowercase hex SHA-256 of the raw input document.
    pub content_sha256: String,
    /// Number of pages processed from the document.
    pub page_count: u32,
    /// Extracted text payload.
    pub text: String,
}

impl QuarantinedOutput {
    /// Returns `true` only if the output is verified and explicitly permitted to invoke tools.
    #[must_use]
    pub fn can_invoke_tools(&self) -> bool {
        self.trust_level == ParserTrustLevel::Verified && self.tool_calls_allowed
    }
}

/// Builds a [`QuarantinedOutput`] from raw bytes and a [`HiddenTextReport`].
/// Any suspicious finding automatically quarantines the output and revokes tool-call privileges.
#[must_use]
pub fn build_parser_output(
    raw_bytes: &[u8],
    page_count: u32,
    text: String,
    hidden_report: &HiddenTextReport,
) -> QuarantinedOutput {
    let digest = Sha256::digest(raw_bytes);
    let content_sha256 = hex::encode(digest);
    let (trust_level, tool_calls_allowed, quarantine_reasons) = if hidden_report.suspicious {
        (
            ParserTrustLevel::Quarantined,
            false,
            hidden_report
                .findings
                .iter()
                .map(|f| f.reason.clone())
                .collect(),
        )
    } else {
        (ParserTrustLevel::Verified, true, Vec::new())
    };
    QuarantinedOutput {
        trust_level,
        tool_calls_allowed,
        quarantine_reasons,
        content_sha256,
        page_count,
        text,
    }
}

/// Composite idempotency key for per-page parse metering.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PageMeterKey {
    /// Owning tenant identifier.
    pub tenant_id: String,
    /// Lowercase hex SHA-256 digest of the parsed document.
    pub document_sha256: String,
}

/// Receipt emitted by [`PageMeterLedger::record_pages`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMeterReceipt {
    /// Idempotency key for the metered document.
    pub key: PageMeterKey,
    /// Pages newly billed by this call (`0` on replay).
    pub billed_pages: u64,
    /// `true` when this document was already metered for this tenant.
    pub replayed: bool,
}

/// Idempotent per-page metering ledger that prevents replay double-counting.
#[derive(Debug, Default, Clone)]
pub struct PageMeterLedger {
    recorded: BTreeMap<PageMeterKey, u64>,
}

impl PageMeterLedger {
    /// Records processed pages for `(tenant_id, document_sha256)`.
    /// Replaying the same key returns `billed_pages: 0` and `replayed: true`.
    pub fn record_pages(
        &mut self,
        tenant_id: &str,
        document_sha256: &str,
        page_count: u64,
    ) -> PageMeterReceipt {
        let key = PageMeterKey {
            tenant_id: tenant_id.to_owned(),
            document_sha256: document_sha256.to_owned(),
        };
        if self.recorded.contains_key(&key) {
            return PageMeterReceipt {
                key,
                billed_pages: 0,
                replayed: true,
            };
        }
        self.recorded.insert(key.clone(), page_count);
        PageMeterReceipt {
            key,
            billed_pages: page_count,
            replayed: false,
        }
    }

    /// Returns total distinct billed pages across all recorded keys.
    #[must_use]
    pub fn total_billed_pages(&self) -> u64 {
        self.recorded
            .values()
            .copied()
            .fold(0u64, u64::saturating_add)
    }
}
