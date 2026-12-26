//! Wire projections for the Sibling deal invoice slot.
use aifina_core::{CommandReceiptId, CurrencyCode, DocumentId, OrgId, ProblemDetails, WireMoney};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// One visible page of invoices for a deal (legacy profile).
pub struct DealInvoices {
    /// External deal identifier.
    pub deal_uuid: Uuid,
    /// Bound local organization.
    pub org_id: OrgId,
    /// Active local persona.
    pub role: String,
    /// Invoices in the requested page.
    pub invoices: Vec<InvoiceRow>,
    /// Opaque continuation for the same query.
    #[serde(skip)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// Invoice register row visible to the active persona (legacy profile).
pub struct InvoiceRow {
    /// Local document identifier.
    pub invoice_id: DocumentId,
    /// Assigned document number.
    pub number: String,
    /// Document type.
    pub kind: String,
    /// Current document status.
    pub status: String,
    /// Total including VAT.
    pub total_gross: WireMoney,
    /// VAT component.
    pub vat: WireMoney,
    /// Amount paid to date.
    pub paid: WireMoney,
    /// Existing Vaulter artifact, when available.
    pub vaulter_ref: Option<String>,
    /// Bank-validated QR from the saved print projection.
    pub sbp_qr_payload: Option<String>,
}

/// F1 v1 contract version marker.
pub const F1_CONTRACT_VERSION: &str = "v1";
/// Supported declarative UI schema version for the F1 invoice screen (`C18a`).
pub const UI_SCHEMA_V2: &str = "aifina.ui/v2";
/// Maximum page size allowed for F1 deal invoice lists and grid windows.
pub const F1_MAX_PAGE_LIMIT: u32 = 50;

/// Closed allowlist of read-only invoice fields exposed by F1 schema, window, and preview.
pub const ALLOWED_INVOICE_FIELDS: &[&str] = &[
    "invoiceId",
    "number",
    "date",
    "status",
    "totalGross",
    "paid",
    "balance",
    "currency",
    "version",
    "revision",
    "snapshot",
    "allowedActions",
];

/// Closed allowlist of read-only actions permitted in F1 (zero write/command actions).
pub const ALLOWED_READ_ACTIONS: &[&str] = &["view", "open", "pdf"];

/// Closed allowlist of filter keys supported by F1 `invoice.grid_window`.
pub const ALLOWED_GRID_FILTER_KEYS: &[&str] =
    &["status", "number", "dateFrom", "dateTo", "currency"];

/// Closed allowlist of sort columns supported by F1 `invoice.grid_window`.
pub const ALLOWED_GRID_SORT_FIELDS: &[&str] =
    &["date", "number", "totalGross", "paid", "balance", "status"];

/// Canonical sort specification for F1 `invoice.grid_window`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GridSortSpec {
    /// Allowlisted sort column (`ALLOWED_GRID_SORT_FIELDS`).
    pub field: String,
    /// Sort direction (`"asc"` or `"desc"`).
    pub dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// F1 read-only invoice screen contract (`GET /api/v1/seams/sibling/screens/invoice`).
///
/// Top-level fields match `SiblingF1ReadRouteRegistry::validateResponsePayload` directly
/// with zero `ledger.manual_memo` references and zero write actions.
pub struct InvoiceScreenV2 {
    /// UI schema identifier (strictly `"aifina.ui/v2"`).
    pub schema: String,
    /// Verified catalog version (strictly `"aifina.ui/v2"`).
    pub catalog_version: String,
    /// Screen contract version (`"v1"`).
    pub version: String,
    /// Bound local organization.
    pub org_id: OrgId,
    /// Active local persona.
    pub role: String,
    /// Deterministic revision digest of the `CatalogGuard`-validated `UiSchemaDocument`.
    pub revision: String,
    /// Subset of `ALLOWED_INVOICE_FIELDS` permitted for the active role.
    pub fields: Vec<String>,
    /// Read-only actions permitted on the screen (subset of `ALLOWED_READ_ACTIONS`).
    pub allowed_actions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Snapshot-bound read-only grid window response (`POST /api/v1/seams/sibling/invoice/grid-window`).
pub struct InvoiceGridWindowV1 {
    /// External deal identifier.
    pub deal_uuid: Uuid,
    /// Bound local organization.
    pub org_id: OrgId,
    /// Active local persona.
    pub role: String,
    /// Deterministic snapshot token over the visible deal invoices.
    pub snapshot: String,
    /// Contract version (`"v1"`).
    pub version: String,
    /// Visible invoice rows in this window (at most 50).
    pub rows: Vec<InvoiceRowV1>,
    /// Opaque scope-, filter-, sort-, and snapshot-bound continuation token (`meta.nextCursor`).
    #[serde(skip)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// One snapshot-bound page of invoices for a deal (F1 delegated-read v1 profile).
pub struct DealInvoicesV1 {
    /// External deal identifier.
    pub deal_uuid: Uuid,
    /// Bound local organization.
    pub org_id: OrgId,
    /// Active local persona.
    pub role: String,
    /// Deterministic snapshot token over the visible deal invoices.
    pub snapshot: String,
    /// Contract version (`"v1"`).
    pub version: String,
    /// Visible invoice rows in this snapshot page (at most 50).
    pub invoices: Vec<InvoiceRowV1>,
    /// Opaque scope- and snapshot-bound continuation token (`meta.nextCursor`).
    #[serde(skip)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Minimal read-only F1 v1 invoice row with accounting date, revision, and balance.
pub struct InvoiceRowV1 {
    /// Local document identifier (`doc_...`).
    pub invoice_id: DocumentId,
    /// Assigned document number from accounting.
    pub number: String,
    /// Accounting date (`YYYY-MM-DD`).
    pub date: String,
    /// Derived payment/document status.
    pub status: String,
    /// Total including VAT (exact minor string + ISO 4217 currency).
    pub total_gross: WireMoney,
    /// Amount paid to date (exact minor string + ISO 4217 currency).
    pub paid: WireMoney,
    /// Remaining balance (`totalGross - paid`, exact minor string + ISO 4217 currency).
    pub balance: WireMoney,
    /// Verified document currency (ISO 4217).
    pub currency: CurrencyCode,
    /// Document revision (`doc_header.draft_revision`).
    pub revision: String,
    /// Row contract version (`"v1"`).
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Read-only detail projection for one deal-linked invoice (F1 delegated-read v1 profile).
pub struct InvoiceDetailV1 {
    /// External deal identifier.
    pub deal_uuid: Uuid,
    /// Bound local organization.
    pub org_id: OrgId,
    /// Active local persona.
    pub role: String,
    /// Deterministic snapshot token over the visible deal invoices.
    pub snapshot: String,
    /// Local document identifier (`doc_...`).
    pub invoice_id: DocumentId,
    /// Assigned document number from accounting.
    pub number: String,
    /// Accounting date (`YYYY-MM-DD`).
    pub date: String,
    /// Derived payment/document status.
    pub status: String,
    /// Total including VAT (exact minor string + ISO 4217 currency).
    pub total_gross: WireMoney,
    /// Amount paid to date (exact minor string + ISO 4217 currency).
    pub paid: WireMoney,
    /// Remaining balance (`totalGross - paid`, exact minor string + ISO 4217 currency).
    pub balance: WireMoney,
    /// Verified document currency (ISO 4217).
    pub currency: CurrencyCode,
    /// Document revision (`doc_header.draft_revision`).
    pub revision: String,
    /// Contract version (`"v1"`).
    pub version: String,
    /// Read-only actions allowed for this invoice (subset of `view`, `open`, `pdf`).
    pub allowed_actions: Vec<String>,
}

/// Scope that an opaque F1 v1 pagination cursor is cryptographically bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorScopeV1<'a> {
    /// Active organization ID.
    pub org_id: &'a str,
    /// External deal UUIDv7.
    pub deal_uuid: &'a str,
    /// Active local role/persona.
    pub role: &'a str,
    /// Visible direction scope string.
    pub direction_scope: &'a str,
    /// External system namespace.
    pub external_system: &'a str,
    /// Active Aifina policy epoch.
    pub policy_epoch: u64,
    /// Confirmed company link mapping version (`m`).
    pub mapping_version: u64,
    /// Confirmed resource placement assignment epoch.
    pub assignment_epoch: u64,
    /// Page size limit bound to the cursor (`1..=50`).
    pub limit: u32,
    /// Snapshot digest computed for the deal register.
    pub snapshot: &'a str,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpaqueCursorPayload {
    v: u8,
    last_id: String,
    scope: String,
    snapshot: String,
    limit: u32,
    tag: String,
}

fn scope_digest(s: &CursorScopeV1<'_>) -> String {
    let mut h = Sha256::new();
    for part in [
        s.org_id,
        s.deal_uuid,
        s.role,
        s.direction_scope,
        s.external_system,
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update(s.policy_epoch.to_be_bytes());
    h.update(s.mapping_version.to_be_bytes());
    h.update(s.assignment_epoch.to_be_bytes());
    h.update(s.limit.to_be_bytes());
    format!("{:x}", h.finalize())[..24].to_owned()
}

fn cursor_tag(last_id: &str, scope: &str, snapshot: &str, limit: u32) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:f1:cursor:v1:");
    for part in [last_id, scope, snapshot] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update(limit.to_be_bytes());
    format!("{:x}", h.finalize())[..24].to_owned()
}

/// Encodes an opaque cursor token bound to the caller's scope, limit, and snapshot.
#[must_use]
pub fn encode_cursor_v1(scope: &CursorScopeV1<'_>, last_id: &DocumentId) -> String {
    let scope_hash = scope_digest(scope);
    encode_cursor_with_scope_hash(&scope_hash, scope.snapshot, scope.limit, last_id)
}

fn encode_cursor_with_scope_hash(
    scope_hash: &str,
    snapshot: &str,
    limit: u32,
    last_id: &DocumentId,
) -> String {
    let tag = cursor_tag(last_id.as_str(), scope_hash, snapshot, limit);
    let payload = OpaqueCursorPayload {
        v: 1,
        last_id: last_id.as_str().to_owned(),
        scope: scope_hash.to_owned(),
        snapshot: snapshot.to_owned(),
        limit,
        tag,
    };
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_cursor_with_scope_hash(
    token: &str,
    expected_scope: &str,
    expected_snapshot: &str,
    expected_limit: u32,
) -> Result<DocumentId, ProblemDetails> {
    if token.is_empty() || token.len() > 512 {
        return Err(invalid("invalid cursor"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| invalid("invalid cursor"))?;
    let payload: OpaqueCursorPayload =
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid cursor"))?;
    if payload.v != 1 || !(1..=F1_MAX_PAGE_LIMIT).contains(&payload.limit) {
        return Err(invalid("invalid cursor"));
    }
    let expected_tag = cursor_tag(
        &payload.last_id,
        &payload.scope,
        &payload.snapshot,
        payload.limit,
    );
    if payload.tag != expected_tag {
        return Err(invalid("invalid cursor"));
    }
    let last_id = DocumentId::parse(&payload.last_id).map_err(|_| invalid("invalid cursor"))?;
    if payload.scope != expected_scope
        || payload.snapshot != expected_snapshot
        || payload.limit != expected_limit
    {
        return Err(snapshot_stale(
            "cursor scope or snapshot changed; reload list from start",
        ));
    }
    Ok(last_id)
}

/// Decodes and validates an opaque F1 v1 cursor token.
///
/// Returns `422` for malformed or tampered tokens and `409` when the token belongs to a
/// different scope, limit, or snapshot version.
pub fn decode_cursor_v1(
    token: &str,
    expected: &CursorScopeV1<'_>,
) -> Result<DocumentId, ProblemDetails> {
    decode_cursor_with_scope_hash(
        token,
        &scope_digest(expected),
        expected.snapshot,
        expected.limit,
    )
}

/// Computes a deterministic hash over canonical grid filter/sort parameters (session-independent).
#[must_use]
pub fn grid_filter_sort_digest(filter_jcs: &str, sort_field: &str, sort_dir: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:f1:grid_query:v1:");
    for part in [filter_jcs, sort_field, sort_dir] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    format!("{:x}", h.finalize())[..24].to_owned()
}

fn grid_scope_digest(scope: &CursorScopeV1<'_>, query_hash: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:f1:grid_scope:v1:");
    let base = scope_digest(scope);
    h.update((base.len() as u64).to_be_bytes());
    h.update(base.as_bytes());
    h.update((query_hash.len() as u64).to_be_bytes());
    h.update(query_hash.as_bytes());
    format!("{:x}", h.finalize())[..24].to_owned()
}

/// Encodes an opaque F1 grid-window cursor bound to scope, filter/sort digest, limit, and snapshot
/// (independent of `session_id` so it survives session renewal and replica failover).
#[must_use]
pub fn encode_grid_cursor_v1(
    scope: &CursorScopeV1<'_>,
    query_hash: &str,
    last_id: &DocumentId,
) -> String {
    let scope_hash = grid_scope_digest(scope, query_hash);
    encode_cursor_with_scope_hash(&scope_hash, scope.snapshot, scope.limit, last_id)
}

/// Decodes and validates an opaque F1 grid-window cursor against scope, filter/sort, and snapshot.
pub fn decode_grid_cursor_v1(
    token: &str,
    expected: &CursorScopeV1<'_>,
    expected_query_hash: &str,
) -> Result<DocumentId, ProblemDetails> {
    decode_cursor_with_scope_hash(
        token,
        &grid_scope_digest(expected, expected_query_hash),
        expected.snapshot,
        expected.limit,
    )
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// Result of the invoice creation command.
pub struct CreatedInvoice {
    /// Local document identifier.
    pub invoice_id: DocumentId,
    /// Durably committed command receipt.
    pub cmd_receipt_id: CommandReceiptId,
}

/// Register a primary draft and its deal identity in one command.
pub const CREATE: &str = "sibling.deal.create_invoice";
/// Scoped invoice register (legacy profile).
pub const LIST: &str = "sibling.deal.list_invoices";
/// Snapshot-bound invoice register (F1 delegated-read v1 profile).
pub const LIST_V1: &str = "sibling.deal.list_invoices_v1";
/// Single deal-linked invoice read (F1 delegated-read v1 profile).
pub const GET: &str = "sibling.deal.get_invoice";
/// Internal metadata lookup for a bound deal-invoice PDF artifact (`C20a`, never exposes `blobRef` over HTTP).
pub const PDF: &str = "sibling.deal.get_invoice_pdf";
/// Read-only deal-scoped invoice grid window (`C18b`).
pub const GRID_WINDOW_VIEW: &str = "sibling.invoice.grid_window";
/// Read-only single-invoice form preview without touching `FormSession` (`C18c`).
pub const FORM_PREVIEW_VIEW: &str = "sibling.invoice.form_preview";
/// Check deal membership before admitting a draft or replaying its receipt.
pub const BIND: &str = "sibling.deal.bind";
/// Check whether a unique deal link is configured (admin diagnostic only, zero document data).
pub const LINK_STATUS: &str = "sibling.deal.link_status";
/// Machine code emitted only to an admitted integration admin when no unique deal link exists.
pub const LINK_MISSING_CODE: &str = "aifina.sibling.deal_link_missing";
/// Machine code emitted when a cursor, revision, or snapshot is no longer current.
pub const SNAPSHOT_STALE_CODE: &str = "aifina.conflict.snapshot_stale";
/// Machine code emitted when the caller requests an unsupported UI schema version (`C18a`).
pub const UNSUPPORTED_SCHEMA_VERSION_CODE: &str = "aifina.studio.unsupported_schema_version";

/// Returned when an older or unsupported UI schema version is requested (no fallback substitution).
pub fn unsupported_schema_version(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(UNSUPPORTED_SCHEMA_VERSION_CODE, detail.to_string())
        .with_status(422)
        .with_hint("Upgrade client to aifina.ui/v2 and reload the invoice screen.")
}

/// Resolve resources without disclosing foreign identities.
pub fn hidden() -> ProblemDetails {
    ProblemDetails::from_code("aifina.resource.not_found", "deal or document unavailable")
        .with_status(404)
}
/// Returned only to an admitted link administrator when no unique deal link is configured.
pub fn link_missing() -> ProblemDetails {
    ProblemDetails::from_code(LINK_MISSING_CODE, "deal link is not configured")
        .with_status(404)
        .with_hint("Configure a unique deal link in organization integration settings.")
}
/// Returned when a snapshot, revision, or cursor does not match the current register state.
pub fn snapshot_stale(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(SNAPSHOT_STALE_CODE, detail.to_string())
        .with_status(409)
        .with_hint("Reload the deal invoice snapshot from the first page.")
}
/// Returned without any document details or sums when `doc.primary.read` is denied.
pub fn forbidden_invoice_access() -> ProblemDetails {
    super::denied().with_hint(
        "Contact your organization administrator to grant doc.primary.read for invoice access.",
    )
}
/// Returned without any PDF bytes or storage references when invoice PDF access is denied.
pub fn forbidden_invoice_pdf_access() -> ProblemDetails {
    super::denied().with_hint(
        "Contact your organization administrator to grant doc.primary.read and doc.archive.export_93nk for invoice PDF access, or request the document from the responsible person.",
    )
}
/// Internal verified binding between a deal-linked invoice and its immutable PDF archive artifact (`C20a`).
///
/// Server-internal only: `blob_ref` MUST NEVER be serialized directly into HTTP responses or logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvoicePdfBinding {
    /// External deal identifier.
    pub deal_uuid: Uuid,
    /// Bound local organization.
    pub org_id: OrgId,
    /// Deterministic snapshot token over the visible deal invoices.
    pub snapshot: String,
    /// Local document identifier (`doc_...`).
    pub invoice_id: DocumentId,
    /// Document revision (`doc_header.draft_revision`).
    pub revision: String,
    /// Unique `doc_archive_artifact.id` bound to `invoice_id`.
    pub artifact_id: String,
    /// Canonical custody reference (`vault://sha256/<64 lowercase hex>`).
    pub blob_ref: String,
    /// Verified lowercase hex SHA-256 digest matching `blob_ref` and `artifact_sha256`.
    pub sha256_hex: String,
    /// Validated `.pdf` filename (no path separators or control chars).
    pub filename: String,
}
/// Machine code emitted when F1 PDF streaming is disabled, unconfigured, or unsupported.
pub const PDF_UNAVAILABLE_CODE: &str = "aifina.sibling.pdf_unavailable";
/// Machine code emitted when the bound PDF exceeds the installation's configured size limit.
pub const PDF_SIZE_LIMIT_CODE: &str = "aifina.sibling.pdf_size_limit_exceeded";
/// Machine code emitted when fetched PDF bytes fail format validation.
pub const PDF_INVALID_FORMAT_CODE: &str = "aifina.sibling.pdf_invalid_format";

/// Returned when PDF streaming is unavailable without leaking storage links or document bytes.
pub fn pdf_unavailable(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(PDF_UNAVAILABLE_CODE, detail.to_string())
        .with_status(503)
        .with_hint("Close the preview and return to the invoice row, or request the document from the responsible person.")
}

/// Returned when the PDF exceeds the installation's configured byte limit.
pub fn pdf_size_limit_exceeded() -> ProblemDetails {
    ProblemDetails::from_code(
        PDF_SIZE_LIMIT_CODE,
        "invoice PDF exceeds the installation size limit",
    )
    .with_status(413)
    .with_hint("Request the document directly from the responsible person.")
}

/// Validates that a stored custody reference is strictly canonical `vault://sha256/<64 lowercase hex>`.
///
/// Rejects arbitrary `vault://`, `http://`, `https://`, and `file://` URLs without echoing them.
pub fn validate_canonical_vault_blob_ref(blob_ref: &str) -> Result<&str, ProblemDetails> {
    let Some(digest) = blob_ref.strip_prefix("vault://sha256/") else {
        return Err(pdf_unavailable("unsupported attachment storage reference"));
    };
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(pdf_unavailable("unsupported attachment storage reference"));
    }
    Ok(digest)
}

/// Validates a bound PDF filename (non-empty `.pdf`, no separators, traversal, or control chars).
pub fn validate_pdf_filename(filename: &str) -> Result<(), ProblemDetails> {
    let trimmed = filename.trim();
    if trimmed.is_empty()
        || trimmed.len() > 100
        || !trimmed.to_ascii_lowercase().ends_with(".pdf")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_control)
    {
        return Err(pdf_unavailable("invalid PDF attachment filename"));
    }
    Ok(())
}

/// Validates fetched PDF bytes against size limit, bound SHA-256 digest, magic header, and EOF marker.
pub fn validate_pdf_bytes(
    bytes: &[u8],
    expected_sha256_hex: &str,
    max_bytes: u64,
) -> Result<(), ProblemDetails> {
    if bytes.is_empty() {
        return Err(
            ProblemDetails::from_code(PDF_INVALID_FORMAT_CODE, "empty PDF payload")
                .with_status(502)
                .with_hint("Return to the invoice row or request the document from the responsible person."),
        );
    }
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        return Err(pdf_size_limit_exceeded());
    }
    let actual_sha = format!("{:x}", Sha256::digest(bytes));
    if actual_sha != expected_sha256_hex {
        return Err(snapshot_stale(
            "bound PDF integrity mismatch; reload the invoice row",
        ));
    }
    let header_ok = bytes.len() >= 8
        && bytes.starts_with(b"%PDF-")
        && matches!(bytes[5], b'1' | b'2')
        && bytes[6] == b'.'
        && bytes[7].is_ascii_digit();
    let tail_start = bytes.len().saturating_sub(2048);
    let eof_ok = bytes[tail_start..].windows(5).any(|w| w == b"%%EOF");
    if !header_ok || !eof_ok {
        return Err(ProblemDetails::from_code(
            PDF_INVALID_FORMAT_CODE,
            "invalid PDF document format",
        )
        .with_status(502)
        .with_hint(
            "Return to the invoice row or request the document from the responsible person.",
        ));
    }
    Ok(())
}
/// Invalid confirmed form fields.
pub fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}
