//! Manual resolution records for near-match or reversed-order scan/EDO document pairs.
//!
//! Stores a single immutable decision per canonical document pair in `sys_audit_record`,
//! verifies access to both originals and matching revisions, rejects conflicting later
//! decisions without overwriting a confirmed original, replays identical attempts
//! idempotently, and redirects already-posted documents to authorized correction.

use crate::adapters::tax::transaction::Transaction;
use crate::engines::archive::jcs;
use crate::engines::upd_503_ukd_502::invalid;
use aifina_core::{
    CurrencyCode, DocumentId, Money, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_docs::ocr::scan_edo_dedup::OriginalSource;
use aifina_ports::DualDbSqlTx;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;

const ACTION_RESOLVED: &str = "OCR_PAIR_RESOLVED";
const OBJECT_TYPE: &str = "doc_pair_resolution";

/// Input required to record an operator's manual resolution of a scan/EDO pair.
#[derive(Clone, Debug)]
pub struct PairResolutionInput<'a> {
    /// Stable client idempotency key for this decision attempt.
    pub attempt_key: &'a str,
    /// Existing recorded document identifier.
    pub existing_doc_id: &'a DocumentId,
    /// Revision of `existing_doc_id` observed during side-by-side comparison.
    pub expected_existing_revision: i64,
    /// Channel of `existing_doc_id`.
    pub existing_source: OriginalSource,
    /// Candidate arriving document identifier.
    pub candidate_doc_id: &'a DocumentId,
    /// Revision of `candidate_doc_id` observed during side-by-side comparison.
    pub expected_candidate_revision: i64,
    /// Channel of `candidate_doc_id`.
    pub candidate_source: OriginalSource,
    /// Document selected as the authoritative basis (must be one of the two sides).
    pub chosen_doc_id: &'a DocumentId,
    /// Non-empty operator rationale for selecting `chosen_doc_id`.
    pub justification: &'a str,
    /// Unix timestamp in seconds when recorded.
    pub now_secs: i64,
}

/// Persisted manual resolution record for a scan/EDO pair.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResolutionRecord {
    /// Audit record identifier (`aud_...`).
    pub audit_id: String,
    /// Canonical pair digest independent of arrival order.
    pub pair_key: String,
    /// Attempt idempotency key stored with the winning decision.
    pub attempt_key: String,
    /// Existing document identifier.
    pub existing_doc_id: DocumentId,
    /// Verified revision of the existing document at decision time.
    pub existing_revision: i64,
    /// Channel label (`"SCAN"` or `"EDO"`) of the existing document.
    pub existing_source: String,
    /// Existing document total.
    pub existing_total: Money,
    /// Existing document signed date (`YYYY-MM-DD`).
    pub existing_date: String,
    /// Candidate document identifier.
    pub candidate_doc_id: DocumentId,
    /// Verified revision of the candidate document at decision time.
    pub candidate_revision: i64,
    /// Channel label (`"SCAN"` or `"EDO"`) of the candidate document.
    pub candidate_source: String,
    /// Candidate document total.
    pub candidate_total: Money,
    /// Candidate document signed date (`YYYY-MM-DD`).
    pub candidate_date: String,
    /// Authoritative document selected by the operator.
    pub chosen_doc_id: DocumentId,
    /// Operator rationale recorded with the decision.
    pub justification: String,
    /// Actor identifier who confirmed the decision.
    pub actor_id: String,
    /// Authorization policy epoch active at decision time.
    pub policy_epoch: u64,
    /// Unix timestamp in seconds when recorded.
    pub resolved_at: i64,
    /// Whether this response replayed an already-committed identical attempt.
    #[serde(default)]
    pub replayed: bool,
}

struct DocSnapshot {
    id: DocumentId,
    status: String,
    revision: i64,
    direction_id: Option<String>,
    signed_on: String,
    total: Money,
}

fn forbidden(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_revoked", detail).with_status(403)
}

fn not_found(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.resource.not_found", detail).with_status(404)
}

fn source_label(src: OriginalSource) -> &'static str {
    match src {
        OriginalSource::Scan => "SCAN",
        OriginalSource::Edo => "EDO",
    }
}

/// Deterministic order-independent key for a pair of documents inside an organization.
pub fn canonical_pair_key(
    org_id: &str,
    first: &DocumentId,
    second: &DocumentId,
) -> Result<String, ProblemDetails> {
    let (a, b) = if first.as_str() <= second.as_str() {
        (first.as_str(), second.as_str())
    } else {
        (second.as_str(), first.as_str())
    };
    jcs_sha256_hex(&json!(["ocr_pair", org_id, a, b])).map_err(invalid)
}

fn direction_allowed(ctx: &TenantCtx, direction_id: Option<&str>) -> bool {
    ctx.visible_direction_ids == "*"
        || ctx
            .visible_direction_ids
            .split(',')
            .any(|d| direction_id.is_some_and(|id| id == d))
}

async fn load_doc_snapshot(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
) -> Result<DocSnapshot, ProblemDetails> {
    let row = db
        .rows(
            "SELECT h.status, CAST(h.draft_revision AS TEXT) AS revision, h.direction_id, \
             p.doc_signed_on AS signed_on, p.currency_code, CAST(p.gross_minor AS TEXT) AS gross \
             FROM doc_header h JOIN doc_primary_header p ON p.org_id=h.org_id AND p.id=h.id \
             WHERE h.org_id=$1 AND h.id=$2",
            vec![ctx.org_id.as_str().into(), doc_id.as_str().into()],
        )
        .await?
        .pop()
        .ok_or_else(|| not_found("primary document unavailable"))?;
    let direction_id = row.get("direction_id").cloned();
    if !direction_allowed(ctx, direction_id.as_deref()) {
        return Err(not_found("primary document unavailable"));
    }
    let currency = CurrencyCode::parse(&row["currency_code"]).map_err(invalid)?;
    let minor: i64 = row["gross"].parse().map_err(invalid)?;
    Ok(DocSnapshot {
        id: doc_id.clone(),
        status: row["status"].clone(),
        revision: row["revision"].parse().map_err(invalid)?,
        direction_id,
        signed_on: row["signed_on"].clone(),
        total: Money::new(minor, currency).map_err(invalid)?,
    })
}

fn parse_stored_record(raw: &str) -> Result<PairResolutionRecord, ProblemDetails> {
    serde_json::from_str(raw).map_err(invalid)
}

async fn find_pair_record(
    db: &mut impl TaxStorePort,
    org: &str,
    pair_key: &str,
) -> Result<Option<PairResolutionRecord>, ProblemDetails> {
    let row = db
        .rows(
            "SELECT CAST(new_json AS TEXT) AS payload FROM sys_audit_record \
             WHERE org_id=$1 AND action=$2 AND object_type=$3 AND object_id=$4 LIMIT 1",
            vec![
                org.into(),
                ACTION_RESOLVED.into(),
                OBJECT_TYPE.into(),
                pair_key.into(),
            ],
        )
        .await?
        .pop();
    row.and_then(|r| r.get("payload").cloned())
        .map(|s| parse_stored_record(&s))
        .transpose()
}

async fn ensure_no_second_active_binding(
    db: &mut impl TaxStorePort,
    org: &str,
    pair_key: &str,
    first: &DocumentId,
    second: &DocumentId,
) -> Result<(), ProblemDetails> {
    let rows = db
        .rows(
            "SELECT object_id, CAST(new_json AS TEXT) AS payload FROM sys_audit_record \
             WHERE org_id=$1 AND action=$2 AND object_type=$3 AND object_id<>$4",
            vec![
                org.into(),
                ACTION_RESOLVED.into(),
                OBJECT_TYPE.into(),
                pair_key.into(),
            ],
        )
        .await?;
    for row in rows {
        let Some(payload) = row.get("payload") else {
            continue;
        };
        let stored = parse_stored_record(payload)?;
        let e_id = stored.existing_doc_id.as_str();
        let c_id = stored.candidate_doc_id.as_str();
        let overlaps = [first.as_str(), second.as_str()]
            .into_iter()
            .any(|id| e_id == id || c_id == id);
        if overlaps {
            let instance = jcs(&json!({
                "reason": "PAIR_ALREADY_BOUND",
                "conflictingPairKey": row.get("object_id"),
                "requestedPairKey": pair_key,
                "existingDocumentId": first,
                "candidateDocumentId": second,
            }))?;
            return Err(ProblemDetails::from_code(
                "aifina.ocr.pair_already_bound",
                "document already has an active manual pair resolution",
            )
            .with_status(409)
            .with_instance(instance));
        }
    }
    Ok(())
}

/// Record a manual resolution for a conflicted scan/EDO pair inside an immediate SQLite transaction.
pub async fn resolve_pair_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    has_permission: bool,
    input: &PairResolutionInput<'_>,
) -> Result<PairResolutionRecord, ProblemDetails> {
    if !has_permission {
        return Err(forbidden("pair resolution permission revoked"));
    }
    let attempt_key = input.attempt_key.trim();
    let justification = input.justification.trim();
    if attempt_key.is_empty() || justification.is_empty() {
        return Err(invalid("attempt key and justification are required"));
    }
    if input.existing_doc_id == input.candidate_doc_id {
        return Err(invalid("pair resolution requires two distinct documents"));
    }
    if input.chosen_doc_id != input.existing_doc_id && input.chosen_doc_id != input.candidate_doc_id
    {
        return Err(invalid("chosen document must belong to the compared pair"));
    }

    let mut db = Transaction(conn);
    verify_org(&mut db, ctx).await?;
    let org = ctx.org_id.as_str();
    let pair_key = canonical_pair_key(org, input.existing_doc_id, input.candidate_doc_id)?;
    db.lock(org, &pair_key).await?;

    let existing = load_doc_snapshot(&mut db, ctx, input.existing_doc_id).await?;
    let candidate = load_doc_snapshot(&mut db, ctx, input.candidate_doc_id).await?;
    let _ = (&existing.direction_id, &candidate.direction_id);

    if let Some(mut stored) = find_pair_record(&mut db, org, &pair_key).await? {
        if stored.attempt_key == attempt_key
            && stored.chosen_doc_id == *input.chosen_doc_id
            && stored.justification == justification
            && stored.existing_revision == input.expected_existing_revision
            && stored.candidate_revision == input.expected_candidate_revision
        {
            stored.replayed = true;
            return Ok(stored);
        }
        let instance = jcs(&json!({
            "reason": "PAIR_RESOLUTION_CONFLICT",
            "pairKey": pair_key,
            "confirmedAttemptKey": stored.attempt_key,
            "requestedAttemptKey": attempt_key,
            "confirmedChosenDocumentId": stored.chosen_doc_id,
            "requestedChosenDocumentId": input.chosen_doc_id,
            "existingRevision": stored.existing_revision,
            "candidateRevision": stored.candidate_revision,
        }))?;
        return Err(ProblemDetails::from_code(
            "aifina.ocr.pair_resolution_conflict",
            "pair already resolved with a different decision",
        )
        .with_status(409)
        .with_instance(instance));
    }

    ensure_no_second_active_binding(
        &mut db,
        org,
        &pair_key,
        input.existing_doc_id,
        input.candidate_doc_id,
    )
    .await?;

    for doc in [&existing, &candidate] {
        if doc.status != "DRAFT" {
            let instance = jcs(&json!({
                "reason": "CORRECTION_REQUIRED",
                "pairKey": pair_key,
                "documentId": doc.id,
                "status": doc.status,
                "reviewPath": format!("/documents/corrections?document={}", doc.id),
            }))?;
            return Err(ProblemDetails::from_code(
                "aifina.ocr.correction_required",
                "posted document requires authorized correction",
            )
            .with_status(409)
            .with_instance(instance));
        }
    }

    if existing.revision != input.expected_existing_revision
        || candidate.revision != input.expected_candidate_revision
    {
        let instance = jcs(&json!({
            "reason": "PAIR_VERSION_STALE",
            "pairKey": pair_key,
            "expectedExistingRevision": input.expected_existing_revision,
            "currentExistingRevision": existing.revision,
            "expectedCandidateRevision": input.expected_candidate_revision,
            "currentCandidateRevision": candidate.revision,
        }))?;
        return Err(ProblemDetails::from_code(
            "aifina.ocr.pair_version_stale",
            "document revision changed since comparison",
        )
        .with_status(409)
        .with_instance(instance));
    }

    let audit_id = aifina_core::PrefixedUlid::generate("aud")
        .map_err(invalid)?
        .to_string();
    let record = PairResolutionRecord {
        audit_id: audit_id.clone(),
        pair_key: pair_key.clone(),
        attempt_key: attempt_key.to_owned(),
        existing_doc_id: existing.id,
        existing_revision: existing.revision,
        existing_source: source_label(input.existing_source).to_owned(),
        existing_total: existing.total,
        existing_date: existing.signed_on,
        candidate_doc_id: candidate.id,
        candidate_revision: candidate.revision,
        candidate_source: source_label(input.candidate_source).to_owned(),
        candidate_total: candidate.total,
        candidate_date: candidate.signed_on,
        chosen_doc_id: input.chosen_doc_id.clone(),
        justification: justification.to_owned(),
        actor_id: ctx.actor_id.as_str().to_owned(),
        policy_epoch: ctx.policy_epoch,
        resolved_at: input.now_secs,
        replayed: false,
    };
    let kind = canonicalize_jcs_string(&ctx.actor_kind).map_err(invalid)?;
    let new_json = canonicalize_jcs_string(&record).map_err(invalid)?;
    db.execute(
        "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,new_json,reason,correlation_id) \
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        vec![
            org.into(),
            audit_id.into(),
            input.now_secs.into(),
            kind.trim_matches('"').into(),
            ctx.actor_id.as_str().into(),
            ACTION_RESOLVED.into(),
            OBJECT_TYPE.into(),
            pair_key.into(),
            new_json.into(),
            justification.into(),
            attempt_key.into(),
        ],
    )
    .await?;
    Ok(record)
}

/// Read an existing manual pair resolution after re-checking permission and visibility of both sides.
pub async fn read_pair_resolution_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    has_permission: bool,
    existing_doc_id: &DocumentId,
    candidate_doc_id: &DocumentId,
) -> Result<PairResolutionRecord, ProblemDetails> {
    if !has_permission {
        return Err(forbidden("pair resolution permission revoked"));
    }
    let mut db = Transaction(conn);
    verify_org(&mut db, ctx).await?;
    let _ = load_doc_snapshot(&mut db, ctx, existing_doc_id).await?;
    let _ = load_doc_snapshot(&mut db, ctx, candidate_doc_id).await?;
    let pair_key = canonical_pair_key(ctx.org_id.as_str(), existing_doc_id, candidate_doc_id)?;
    find_pair_record(&mut db, ctx.org_id.as_str(), &pair_key)
        .await?
        .ok_or_else(|| not_found("pair resolution unavailable"))
}
