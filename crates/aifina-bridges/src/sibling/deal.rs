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
/// Maximum page size allowed for F1 deal invoice lists.
pub const F1_MAX_PAGE_LIMIT: u32 = 50;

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
    let tag = cursor_tag(last_id.as_str(), &scope_hash, scope.snapshot, scope.limit);
    let payload = OpaqueCursorPayload {
        v: 1,
        last_id: last_id.as_str().to_owned(),
        scope: scope_hash,
        snapshot: scope.snapshot.to_owned(),
        limit: scope.limit,
        tag,
    };
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes and validates an opaque F1 v1 cursor token.
///
/// Returns `422` for malformed or tampered tokens and `409` when the token belongs to a
/// different scope, limit, or snapshot version.
pub fn decode_cursor_v1(
    token: &str,
    expected: &CursorScopeV1<'_>,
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
    let expected_scope = scope_digest(expected);
    if payload.scope != expected_scope
        || payload.snapshot != expected.snapshot
        || payload.limit != expected.limit
    {
        return Err(snapshot_stale(
            "cursor scope or snapshot changed; reload list from start",
        ));
    }
    Ok(last_id)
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
/// Check deal membership before admitting a draft or replaying its receipt.
pub const BIND: &str = "sibling.deal.bind";
/// Check whether a unique deal link is configured (admin diagnostic only, zero document data).
pub const LINK_STATUS: &str = "sibling.deal.link_status";
/// Machine code emitted only to an admitted integration admin when no unique deal link exists.
pub const LINK_MISSING_CODE: &str = "aifina.sibling.deal_link_missing";
/// Machine code emitted when a cursor, revision, or snapshot is no longer current.
pub const SNAPSHOT_STALE_CODE: &str = "aifina.conflict.snapshot_stale";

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
/// Invalid confirmed form fields.
pub fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}
