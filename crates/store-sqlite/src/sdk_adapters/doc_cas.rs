//! Document preconditions shared by the PostgreSQL and SQLite SDK adapters.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use aifina_core::{BusinessDate, DocumentId, EventEnvelope, ProblemDetails, TenantCtx};
use aifina_sdk_domain::ids::JournalEntryId;
use aifina_sdk_domain::{
    DocumentDraft, DocumentRecord, DocumentStatusTransition, PostingTransaction,
};
use aifina_sdk_workflow::DocumentStatus;
use serde_json::Value;

use super::kernel_events;
use super::ops::{bad_req, conflict};

/// Parses an explicit business date on document creation or reversal.
pub fn required_date(value: Option<&Value>) -> Result<BusinessDate, ProblemDetails> {
    value
        .and_then(Value::as_str)
        .and_then(|raw| BusinessDate::parse(raw).ok())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_date",
                "expected a valid business date (YYYY-MM-DD)",
            )
            .with_status(400)
        })
}

/// Extracts the canonical `YYYY-MM` period key by stripping the trailing `-DD` day segment.
#[must_use]
pub fn period_key(date: BusinessDate) -> String {
    let raw = date.to_string();
    raw.rsplit_once('-')
        .map_or_else(|| raw.clone(), |(ym, _)| ym.to_owned())
}

/// Check each affected month once, including plans spanning several periods.
#[must_use]
pub fn posting_periods(plan: &PostingTransaction) -> BTreeSet<String> {
    plan.journal_posting
        .iter()
        .map(|(_, _, date, _)| date)
        .chain(plan.journal_reversal.iter().map(|(_, date, _)| date))
        .chain(plan.accumulation_deltas.iter().map(|(_, date, _)| date))
        .chain(plan.accumulation_reversals.iter().map(|(_, date)| date))
        .copied()
        .map(period_key)
        .collect()
}

/// Direct transaction callers still need a kernel event. The lifecycle engine
/// already supplies its own event for this document in the atomic plan.
pub fn fallback_transition_event(
    ctx: &TenantCtx,
    doc: &DocumentRecord,
    events: &[EventEnvelope],
) -> Result<Option<EventEnvelope>, ProblemDetails> {
    let (topic, lifecycle_topic) = match doc.status {
        DocumentStatus::Posted => (kernel_events::EVT_DOC_POSTED, "aifina.document.posted"),
        DocumentStatus::Reversed => (kernel_events::EVT_DOC_REVERSED, "aifina.document.reversed"),
        _ => return Ok(None),
    };
    if events.iter().any(|event| {
        event.meta.event_type == lifecycle_topic && event.payload["documentId"] == doc.id.as_str()
    }) {
        return Ok(None);
    }
    kernel_events::build_kernel_event(
        ctx,
        topic,
        format!("{topic}-{}-v{}", doc.id, doc.version),
        &serde_json::json!({"documentId": doc.id, "docKind": doc.doc_kind}),
    )
    .map(Some)
}

/// Keep existing event keys when possible. A full-length HTTP key plus
/// the lifecycle engine's document/version prefix can exceed the event limit.
#[must_use]
pub fn journal_event_key(key: String, entry: &JournalEntryId) -> String {
    if key.len() > 128 {
        format!("journal-entry-{entry}")
    } else {
        key
    }
}

fn invalid_version() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.validation.invalid_version",
        "expectedVersion must be a positive integer",
    )
    .with_status(400)
}

/// Validates the version from the DELETE query or a direct adapter call.
pub fn require_version(version: Option<u32>) -> Result<u32, ProblemDetails> {
    version.filter(|v| *v > 0).ok_or_else(invalid_version)
}

/// Reads a positive numeric precondition within the caller's revision range.
pub fn expected_version<T: TryFrom<u64>>(payload: &Value) -> Result<T, ProblemDetails> {
    payload
        .get("expectedVersion")
        .and_then(Value::as_u64)
        .filter(|v| *v > 0)
        .and_then(|v| T::try_from(v).ok())
        .ok_or_else(invalid_version)
}

/// A failed writer must not advance the revision or publish events.
pub fn version_conflict(detail: impl Into<String>) -> ProblemDetails {
    conflict("aifina.concurrency.version_conflict", detail)
}

/// Checks the SDK revision bound before issuing a write.
pub fn next_version(expected: u32) -> Result<u32, ProblemDetails> {
    expected
        .checked_add(1)
        .ok_or_else(|| version_conflict("document version overflow"))
}

/// Resolves the identifier and revision for an insert or guarded draft update.
pub fn prepare_draft(draft: &DocumentDraft) -> Result<(DocumentId, u32), ProblemDetails> {
    match draft.expected_version {
        None => Ok((draft.id.clone().unwrap_or_else(DocumentId::generate), 1)),
        Some(0) => Err(ProblemDetails::from_code(
            "aifina.validation.invalid_version",
            "expectedVersion must be greater than zero",
        )
        .with_status(422)),
        Some(expected) => {
            let id = draft
                .id
                .clone()
                .ok_or_else(|| bad_req("id is required when expectedVersion is supplied"))?;
            Ok((id, next_version(expected)?))
        }
    }
}

/// Builds the persisted draft after the guarded write succeeds.
pub fn saved_draft(draft: &DocumentDraft, doc_id: DocumentId, version: u32) -> DocumentRecord {
    DocumentRecord {
        number: doc_id.as_str().to_owned(),
        id: doc_id,
        doc_kind: draft.doc_kind.clone(),
        economic_date: draft.economic_date,
        status: DocumentStatus::Draft,
        party_id: draft.party_id.clone(),
        currency: draft.currency,
        total: draft.total,
        required_capability: draft.required_capability.clone(),
        header: draft.header.clone(),
        lines: draft.lines.clone(),
        version,
    }
}

/// Uses the same missing-resource response for absent and wrong-kind records.
pub fn not_found() -> ProblemDetails {
    ProblemDetails::from_code("aifina.resource.not_found", "object not found").with_status(404)
}

/// Uses the same missing-document response for absent and wrong-kind documents.
pub fn document_not_found() -> ProblemDetails {
    ProblemDetails::from_code("aifina.document.not_found", "document not found").with_status(404)
}

/// Describes the persisted state when a draft or lifecycle precondition failed.
pub fn document_conflict(
    current: &DocumentRecord,
    expected: impl std::fmt::Display,
) -> ProblemDetails {
    version_conflict(format!(
        "expected {expected}, actual status {:?}, version {}, kind {}",
        current.status, current.version, current.doc_kind
    ))
}

/// Reads the result from the caller's transaction, including on a failed compare-and-swap.
pub fn transition_result(
    transition: &DocumentStatusTransition,
    changed: bool,
    current: Option<DocumentRecord>,
) -> Result<DocumentRecord, ProblemDetails> {
    transition_result_for_kind(
        transition,
        transition.expected_doc_kind.as_deref(),
        changed,
        current,
    )
}

/// Same as [`transition_result`], mapping wrong-kind documents to `404` without leaking existence.
pub fn transition_result_for_kind(
    transition: &DocumentStatusTransition,
    expected_doc_kind: Option<&str>,
    changed: bool,
    current: Option<DocumentRecord>,
) -> Result<DocumentRecord, ProblemDetails> {
    let doc = current.ok_or_else(document_not_found)?;
    if expected_doc_kind.is_some_and(|kind| doc.doc_kind != kind) {
        return Err(document_not_found());
    }
    if !changed {
        return Err(document_conflict(
            &doc,
            format_args!(
                "status {:?}, version {}",
                transition.expected_status, transition.expected_version
            ),
        ));
    }
    Ok(doc)
}

/// A metadata edit cannot modify a document once it has left draft status.
fn check_editable(is_document: bool, status: Option<&str>) -> Result<(), ProblemDetails> {
    if is_document && status != Some("draft") {
        return Err(conflict(
            "aifina.documents.immutable",
            "only draft documents can be edited or deleted",
        ));
    }
    Ok(())
}

/// Checks the metadata snapshot before merging fields. The write must still match in SQL.
pub fn patch_versions(
    is_document: bool,
    existing: &super::DynamicObjectRecord,
    expected: u64,
) -> Result<(i64, i64), ProblemDetails> {
    check_editable(is_document, existing.status.as_deref())?;
    if expected != existing.version {
        return Err(version_conflict(format!(
            "expected version {expected}, actual {}",
            existing.version
        )));
    }
    let overflow = || version_conflict("object version overflow");
    let current = i64::try_from(expected).map_err(|_| overflow())?;
    if is_document && expected >= u64::from(u32::MAX) {
        return Err(overflow());
    }
    Ok((current, current.checked_add(1).ok_or_else(overflow)?))
}

/// A missed metadata write can only report absence if the scoped row is gone.
pub fn check_absent(
    is_document: bool,
    current: Option<(Option<String>, Option<i64>)>,
) -> Result<(), ProblemDetails> {
    if let Some((status, version)) = current {
        check_editable(is_document, status.as_deref())?;
        let detail = version.map_or_else(
            || "object has no version".to_owned(),
            |v| format!("concurrent modification, current version {v}"),
        );
        return Err(version_conflict(detail));
    }
    Ok(())
}
