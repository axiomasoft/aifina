//! Manual resolution records for near-match or reversed-order scan/EDO document pairs.
//!
//! Stores a single immutable decision per canonical document pair in `sys_audit_record`,
//! enforces real RBAC (`authorize`) and `policy_epoch` checks on both write and read
//! (including `edo.envelope.read` whenever an EDO original is involved), guards confirmed
//! originals in `doc_primary_dedup_idx` / `doc_edo_envelope` / `doc_attachment`, enforces
//! org-scoped `attempt_key` uniqueness with order-independent idempotent replay, redirects
//! already-posted documents to authorized correction, and exposes `CommandBus` /
//! `SemanticQuery` handlers for `aifina-store-sqlite`.

use super::attempt_binding::check_policy_epoch;
use crate::adapters::tax::transaction::Transaction;
use crate::engines::archive::jcs;
use crate::engines::upd_503_ukd_502::invalid;
use aifina_docs::ocr::scan_edo_dedup::OriginalSource;
use aifina_core::{
    CurrencyCode, DocumentId, Money, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::QueryPage;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    ports::TaxStorePort,
};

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

impl PairResolutionRecord {
    fn matches_sides(
        &self,
        a_id: &DocumentId,
        a_rev: i64,
        a_src: &str,
        b_id: &DocumentId,
        b_rev: i64,
        b_src: &str,
    ) -> bool {
        let same_order = self.existing_doc_id == *a_id
            && self.existing_revision == a_rev
            && self.existing_source == a_src
            && self.candidate_doc_id == *b_id
            && self.candidate_revision == b_rev
            && self.candidate_source == b_src;
        let swapped_order = self.existing_doc_id == *b_id
            && self.existing_revision == b_rev
            && self.existing_source == b_src
            && self.candidate_doc_id == *a_id
            && self.candidate_revision == a_rev
            && self.candidate_source == a_src;
        same_order || swapped_order
    }

    fn matches_request(&self, input: &PairResolutionInput<'_>, justification: &str) -> bool {
        self.attempt_key == input.attempt_key.trim()
            && self.chosen_doc_id == *input.chosen_doc_id
            && self.justification == justification
            && self.matches_sides(
                input.existing_doc_id,
                input.expected_existing_revision,
                source_label(input.existing_source),
                input.candidate_doc_id,
                input.expected_candidate_revision,
                source_label(input.candidate_source),
            )
    }

    fn involves_edo(&self) -> bool {
        self.existing_source == "EDO" || self.candidate_source == "EDO"
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResolvePairCommand {
    attempt_key: String,
    existing_document_id: DocumentId,
    expected_existing_revision: i64,
    existing_source: String,
    candidate_document_id: DocumentId,
    expected_candidate_revision: i64,
    candidate_source: String,
    chosen_document_id: DocumentId,
    justification: String,
}

struct DocSnapshot {
    id: DocumentId,
    status: String,
    revision: i64,
    direction_id: Option<String>,
    signed_on: String,
    total: Money,
}

struct SourceBacking {
    dedup_source: Option<String>,
    dedup_fingerprint: Option<String>,
    active_edo_envelope_id: Option<String>,
    has_attachment: bool,
}

impl SourceBacking {
    fn is_confirmed_edo(&self) -> bool {
        self.dedup_source.as_deref() == Some("EDO") || self.active_edo_envelope_id.is_some()
    }
}

fn forbidden(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", detail).with_status(403)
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

fn parse_source(raw: &str) -> Result<OriginalSource, ProblemDetails> {
    match raw {
        "SCAN" => Ok(OriginalSource::Scan),
        "EDO" => Ok(OriginalSource::Edo),
        _ => Err(invalid("source must be SCAN or EDO")),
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

fn check_record_epoch(ctx: &TenantCtx, stored_epoch: u64) -> Result<(), ProblemDetails> {
    let epoch = i64::try_from(stored_epoch).unwrap_or(i64::MAX);
    check_policy_epoch(ctx, epoch)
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

async fn load_source_backing(
    db: &mut impl TaxStorePort,
    org: &str,
    doc_id: &DocumentId,
) -> Result<SourceBacking, ProblemDetails> {
    let dedup_row = db
        .rows(
            "SELECT original_source, deal_fingerprint_sha256 FROM doc_primary_dedup_idx \
             WHERE org_id=$1 AND id=$2 LIMIT 1",
            vec![org.into(), doc_id.as_str().into()],
        )
        .await?
        .pop();
    let env_row = db
        .rows(
            "SELECT e.id FROM doc_edo_envelope e \
             JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id \
             WHERE e.org_id=$1 AND e.document_id=$2 AND a.edo_state <> 'QUARANTINED_BY_OPERATOR' \
             LIMIT 1",
            vec![org.into(), doc_id.as_str().into()],
        )
        .await?
        .pop();
    let has_attachment = !db
        .rows(
            "SELECT id FROM doc_attachment WHERE org_id=$1 AND document_id=$2 LIMIT 1",
            vec![org.into(), doc_id.as_str().into()],
        )
        .await?
        .is_empty();
    Ok(SourceBacking {
        dedup_source: dedup_row
            .as_ref()
            .and_then(|r| r.get("original_source").cloned()),
        dedup_fingerprint: dedup_row
            .as_ref()
            .and_then(|r| r.get("deal_fingerprint_sha256").cloned()),
        active_edo_envelope_id: env_row.and_then(|r| r.get("id").cloned()),
        has_attachment,
    })
}

fn check_edo_access(
    ctx: &TenantCtx,
    involves_edo: bool,
    standalone: bool,
) -> Result<(), ProblemDetails> {
    if !involves_edo {
        return Ok(());
    }
    authorize(ctx, Some("edo.envelope.read"), standalone)?;
    if ctx.visible_direction_ids != "*" {
        return Err(forbidden(
            "EDO original access requires organization-wide visibility",
        ));
    }
    Ok(())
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

async fn find_attempt_record(
    db: &mut impl TaxStorePort,
    org: &str,
    attempt_key: &str,
) -> Result<Option<PairResolutionRecord>, ProblemDetails> {
    let row = db
        .rows(
            "SELECT CAST(new_json AS TEXT) AS payload FROM sys_audit_record \
             WHERE org_id=$1 AND action=$2 AND object_type=$3 AND correlation_id=$4 LIMIT 1",
            vec![
                org.into(),
                ACTION_RESOLVED.into(),
                OBJECT_TYPE.into(),
                attempt_key.into(),
            ],
        )
        .await?
        .pop();
    row.and_then(|r| r.get("payload").cloned())
        .map(|s| parse_stored_record(&s))
        .transpose()
}

async fn ensure_no_confirmed_original_override(
    db: &mut impl TaxStorePort,
    org: &str,
    pair_key: &str,
    existing: (&DocumentId, &SourceBacking),
    candidate: (&DocumentId, &SourceBacking),
    chosen_doc_id: &DocumentId,
) -> Result<(), ProblemDetails> {
    let (existing_doc_id, existing_backing) = existing;
    let (candidate_doc_id, candidate_backing) = candidate;
    let lock_err = |reason: &str, locked_doc: &DocumentId, envelope_id: Option<&str>| {
        let instance = jcs(&json!({
            "reason": reason,
            "pairKey": pair_key,
            "lockedDocumentId": locked_doc,
            "chosenDocumentId": chosen_doc_id,
            "existingEnvelopeId": envelope_id,
            "existingDocumentId": existing_doc_id,
            "candidateDocumentId": candidate_doc_id,
            "existingHasAttachment": existing_backing.has_attachment,
            "candidateHasAttachment": candidate_backing.has_attachment,
        }))?;
        Ok::<ProblemDetails, ProblemDetails>(
            ProblemDetails::from_code(
                "aifina.ocr.confirmed_original_locked",
                "confirmed EDO original cannot be overridden by a later manual resolution",
            )
            .with_status(409)
            .with_instance(instance),
        )
    };
    if existing_backing.is_confirmed_edo() && candidate_backing.is_confirmed_edo() {
        return Err(lock_err(
            "TWO_CONFIRMED_ORIGINALS",
            existing_doc_id,
            existing_backing
                .active_edo_envelope_id
                .as_deref()
                .or(candidate_backing.active_edo_envelope_id.as_deref()),
        )?);
    }
    if existing_backing.is_confirmed_edo() && chosen_doc_id != existing_doc_id {
        return Err(lock_err(
            "CONFIRMED_ORIGINAL_LOCKED",
            existing_doc_id,
            existing_backing.active_edo_envelope_id.as_deref(),
        )?);
    }
    if candidate_backing.is_confirmed_edo() && chosen_doc_id != candidate_doc_id {
        return Err(lock_err(
            "CONFIRMED_ORIGINAL_LOCKED",
            candidate_doc_id,
            candidate_backing.active_edo_envelope_id.as_deref(),
        )?);
    }
    // Reject creating a second active binding if either document's fingerprint already maps to a third confirmed EDO record.
    for (doc_id, backing) in [
        (existing_doc_id, existing_backing),
        (candidate_doc_id, candidate_backing),
    ] {
        if let Some(fp) = backing.dedup_fingerprint.as_deref() {
            let third = db
                .rows(
                    "SELECT id FROM doc_primary_dedup_idx \
                     WHERE org_id=$1 AND deal_fingerprint_sha256=$2 AND original_source='EDO' \
                       AND id<>$3 AND id<>$4 LIMIT 1",
                    vec![
                        org.into(),
                        fp.into(),
                        existing_doc_id.as_str().into(),
                        candidate_doc_id.as_str().into(),
                    ],
                )
                .await?
                .pop();
            if let Some(row) = third {
                let locked = DocumentId::parse(&row["id"]).unwrap_or_else(|_| doc_id.clone());
                return Err(lock_err("CONFIRMED_ORIGINAL_LOCKED", &locked, None)?);
            }
        }
    }
    Ok(())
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

/// Core dual-DB handler recording a manual resolution for a conflicted scan/EDO pair.
pub(crate) async fn resolve_pair(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &PairResolutionInput<'_>,
    standalone: bool,
) -> Result<PairResolutionRecord, ProblemDetails> {
    authorize(ctx, Some("doc.primary.draft"), standalone)?;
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

    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let pair_key = canonical_pair_key(org, input.existing_doc_id, input.candidate_doc_id)?;
    db.lock(org, &pair_key).await?;
    db.lock(org, attempt_key).await?;

    let existing = load_doc_snapshot(db, ctx, input.existing_doc_id).await?;
    let candidate = load_doc_snapshot(db, ctx, input.candidate_doc_id).await?;
    let _ = (&existing.direction_id, &candidate.direction_id);
    let existing_backing = load_source_backing(db, org, input.existing_doc_id).await?;
    let candidate_backing = load_source_backing(db, org, input.candidate_doc_id).await?;
    let involves_edo = input.existing_source == OriginalSource::Edo
        || input.candidate_source == OriginalSource::Edo
        || existing_backing.is_confirmed_edo()
        || candidate_backing.is_confirmed_edo();
    check_edo_access(ctx, involves_edo, standalone)?;

    if let Some(mut stored) = find_attempt_record(db, org, attempt_key).await? {
        check_record_epoch(ctx, stored.policy_epoch)?;
        if stored.pair_key == pair_key && stored.matches_request(input, justification) {
            stored.replayed = true;
            return Ok(stored);
        }
        let instance = jcs(&json!({
            "reason": "ATTEMPT_KEY_REUSED_WITH_DIFFERENT_BODY",
            "attemptKey": attempt_key,
            "confirmedPairKey": stored.pair_key,
            "requestedPairKey": pair_key,
            "confirmedChosenDocumentId": stored.chosen_doc_id,
            "requestedChosenDocumentId": input.chosen_doc_id,
        }))?;
        return Err(ProblemDetails::from_code(
            "aifina.ocr.pair_attempt_conflict",
            "attempt key already used for a different pair resolution",
        )
        .with_status(409)
        .with_instance(instance));
    }

    if let Some(mut stored) = find_pair_record(db, org, &pair_key).await? {
        check_record_epoch(ctx, stored.policy_epoch)?;
        if stored.matches_request(input, justification) {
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

    ensure_no_confirmed_original_override(
        db,
        org,
        &pair_key,
        (input.existing_doc_id, &existing_backing),
        (input.candidate_doc_id, &candidate_backing),
        input.chosen_doc_id,
    )
    .await?;
    ensure_no_second_active_binding(
        db,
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

/// Core dual-DB handler reading an existing manual pair resolution under current permissions.
pub(crate) async fn read_pair_resolution(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    existing_doc_id: &DocumentId,
    candidate_doc_id: &DocumentId,
    standalone: bool,
) -> Result<PairResolutionRecord, ProblemDetails> {
    authorize(ctx, Some("doc.primary.read"), standalone)?;
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let _ = load_doc_snapshot(db, ctx, existing_doc_id).await?;
    let _ = load_doc_snapshot(db, ctx, candidate_doc_id).await?;
    let existing_backing = load_source_backing(db, org, existing_doc_id).await?;
    let candidate_backing = load_source_backing(db, org, candidate_doc_id).await?;
    let pair_key = canonical_pair_key(org, existing_doc_id, candidate_doc_id)?;
    let record = find_pair_record(db, org, &pair_key)
        .await?
        .ok_or_else(|| not_found("pair resolution unavailable"))?;
    let involves_edo = record.involves_edo()
        || existing_backing.is_confirmed_edo()
        || candidate_backing.is_confirmed_edo();
    check_edo_access(ctx, involves_edo, standalone)?;
    check_record_epoch(ctx, record.policy_epoch)?;
    Ok(record)
}

/// Shared `CommandBus` handler for `docs.ocr_resolve_pair`.
pub(crate) async fn command_resolve_pair(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<String, ProblemDetails> {
    let cmd: ResolvePairCommand = serde_json::from_str(raw).map_err(invalid)?;
    let record = resolve_pair(
        db,
        ctx,
        &PairResolutionInput {
            attempt_key: &cmd.attempt_key,
            existing_doc_id: &cmd.existing_document_id,
            expected_existing_revision: cmd.expected_existing_revision,
            existing_source: parse_source(&cmd.existing_source)?,
            candidate_doc_id: &cmd.candidate_document_id,
            expected_candidate_revision: cmd.expected_candidate_revision,
            candidate_source: parse_source(&cmd.candidate_source)?,
            chosen_doc_id: &cmd.chosen_document_id,
            justification: &cmd.justification,
            now_secs,
        },
        standalone,
    )
    .await?;
    let mut out = serde_json::to_value(&record).map_err(invalid)?;
    out["aggregateId"] = json!(record.audit_id);
    jcs(&out)
}

/// Shared `SemanticQuery` handler for `docs.ocr_pair_resolution`.
pub(crate) async fn query_pair_resolution(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    standalone: bool,
) -> Result<QueryPage, ProblemDetails> {
    let existing = DocumentId::parse(filters["existingDocumentId"].as_str().unwrap_or_default())
        .map_err(invalid)?;
    let candidate = DocumentId::parse(filters["candidateDocumentId"].as_str().unwrap_or_default())
        .map_err(invalid)?;
    let record = read_pair_resolution(db, ctx, &existing, &candidate, standalone).await?;
    Ok(QueryPage {
        data: serde_json::to_value(&record).map_err(invalid)?,
        next_cursor: None,
    })
}

/// Record a manual resolution for a conflicted scan/EDO pair inside an immediate SQLite transaction.
pub async fn resolve_pair_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    input: &PairResolutionInput<'_>,
) -> Result<PairResolutionRecord, ProblemDetails> {
    resolve_pair(&mut Transaction(conn), ctx, input, true).await
}

/// Read an existing manual pair resolution after re-checking permission and visibility of both sides.
pub async fn read_pair_resolution_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    existing_doc_id: &DocumentId,
    candidate_doc_id: &DocumentId,
) -> Result<PairResolutionRecord, ProblemDetails> {
    read_pair_resolution(
        &mut Transaction(conn),
        ctx,
        existing_doc_id,
        candidate_doc_id,
        true,
    )
    .await
}
